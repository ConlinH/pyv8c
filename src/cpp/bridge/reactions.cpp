// Generic constructor registry and reaction queue runner.
// Rust owns all registration rules, validation, order, and lifecycle state.
// This file only stores JS callables in private V8 Maps on the registry wrapper
// and invokes constructors/callbacks with stack-scoped construction frames.
#include "bridge/data.h"
#include "bridge/effects.h"
#include "bridge/state.h"
#include <effects.h>
#include <stdexcept>
#include <vector>

namespace pyv8c::bridge {
namespace {
using namespace v8;

Local<String> Lit(Isolate* vm, const char* s) {
  return String::NewFromUtf8(vm, s, NewStringType::kInternalized).ToLocalChecked();
}
Local<Private> EntriesKey(Isolate* vm) { return Private::ForApi(vm, Lit(vm, "pyv8c.regEntries")); }
Local<Private> ReverseKey(Isolate* vm) { return Private::ForApi(vm, Lit(vm, "pyv8c.regReverse")); }

void TypeError(Isolate* vm, const char* msg) {
  vm->ThrowException(Exception::TypeError(Lit(vm, msg)));
}

Local<Map> EnsureMap(Local<Context> ctx, Local<Object> holder, Local<Private> key) {
  Local<Value> val;
  if (!holder->GetPrivate(ctx, key).ToLocal(&val)) return {};
  if (val->IsMap()) return val.As<Map>();
  auto map = Map::New(Isolate::GetCurrent());
  if (!holder->SetPrivate(ctx, key, map).FromMaybe(false)) return {};
  return map;
}

Local<Map> PendingResolvers(Local<Context> ctx, Local<Object> registry, Isolate* vm) {
  return EnsureMap(ctx, registry, Private::ForApi(vm, Lit(vm, "pyv8c.pendingDefinitions")));
}

Local<Promise::Resolver> TakeResolver(State& state, Local<Context> ctx, Local<Object> registry,
                                      std::uint64_t ticket) {
  auto table = PendingResolvers(ctx, registry, state.vm);
  if (table.IsEmpty()) return {};
  auto key = BigInt::NewFromUnsigned(state.vm, ticket);
  Local<Value> entry;
  if (!table->Get(ctx, key).ToLocal(&entry) || !entry->IsObject() ||
      !table->Delete(ctx, key).FromMaybe(false)) return {};
  return entry.As<Promise::Resolver>();
}

void ThrowEffectError(State& state, Local<Context> ctx, const Effect& err) {
  auto* vm = state.vm;
  if (err.kind == Effect::Throw) {
    auto obj = state.Wrap(ctx, static_cast<Id>(err.length), err.value);
    if (!obj.IsEmpty()) vm->ThrowException(obj);
    return;
  }
  if (err.kind == Effect::Text) {
    Local<String> msg;
    if (String::NewFromTwoByte(vm, static_cast<const std::uint16_t*>(err.data),
                               NewStringType::kNormal, static_cast<int>(err.length))
            .ToLocal(&msg))
      vm->ThrowException(Exception::TypeError(msg));
    return;
  }
  TypeError(vm, "Operation failed");
}

bool AppendU16(Isolate* vm, Local<Context> ctx, Local<Value> val, std::vector<std::uint16_t>& buf) {
  Local<String> str;
  if (!val->ToString(ctx).ToLocal(&str)) return false;
  auto len = static_cast<Id>(str->Length());
  buf.push_back(static_cast<std::uint16_t>(len));
  buf.push_back(static_cast<std::uint16_t>(len >> 16));
  auto off = buf.size();
  buf.resize(off + len);
  if (len) str->Write(vm, 0, len, buf.data() + off);
  return true;
}

struct DefineGuard {
  Session* session;
  Id realm;
  std::uint64_t registry;
  const std::uint16_t* name;
  std::size_t name_len;
  bool active = true;
  ~DefineGuard() {
    if (active) {
      std::uint64_t ignored_id = 0;
      Effect ignored{};
      bindings_define_commit(session, realm, registry, name, name_len, nullptr, 0, 0, false,
                             &ignored_id, &ignored);
    }
  }
};

struct FrameGuard {
  State* state;
  State::ConstructFrame frame;
  FrameGuard(State* s, Local<Object> target, Local<Object> proto, Local<Object> ctor)
      : state(s), frame{target, proto, ctor, false, s->construct_stack} {
    state->construct_stack = &frame;
  }
  ~FrameGuard() { state->construct_stack = frame.prev; }
};

void HandleDefine(State& state, Local<Context> ctx, Local<Object> reg_obj,
                  std::uint64_t reg_id, const Slot& spec, const Info& info) {
  auto* vm = state.vm;
  if (info.Length() < 2) return TypeError(vm, "Missing required argument");
  Local<String> name_str;
  if (!info[0]->ToString(ctx).ToLocal(&name_str)) return;
  std::vector<std::uint16_t> name_u16(name_str->Length());
  if (!name_u16.empty()) name_str->Write(vm, 0, static_cast<int>(name_u16.size()), name_u16.data());
  if (!info[1]->IsObject() || !info[1]->IsFunction())
    return TypeError(vm, "Expected a constructor function");
  auto ctor = info[1].As<Function>();
  bool is_ctor = ctor->IsConstructor();
  bool has_extends = false;
  if (info.Length() >= 3 && !info[2]->IsNullOrUndefined()) {
    if (!info[2]->IsObject()) return TypeError(vm, "Expected an options object");
    if (spec.count > 0) {
      Local<Value> ext;
      if (!info[2].As<Object>()->Get(ctx, state.Text(state.view.parameters[spec.first].name)).ToLocal(&ext))
        return;
      if (!ext->IsNullOrUndefined()) {
        Local<String> ext_str;
        if (!ext->ToString(ctx).ToLocal(&ext_str)) return;
        has_extends = true;
      }
    }
  }
  auto rev = EnsureMap(ctx, reg_obj, ReverseKey(vm));
  auto entries = EnsureMap(ctx, reg_obj, EntriesKey(vm));
  if (rev.IsEmpty() || entries.IsEmpty()) return;
  std::uint64_t existing = 0;
  Local<Value> found;
  if (rev->Get(ctx, ctor).ToLocal(&found) && found->IsBigInt())
    existing = found.As<BigInt>()->Uint64Value();
  const char* const* proto_props = nullptr;
  std::size_t proto_count = 0;
  const ConstructorProperty* ctor_props = nullptr;
  std::size_t ctor_count = 0;
  Effect err{};
  if (!bindings_define_begin(state.session, state.RealmId(ctx), reg_id, name_u16.data(),
                             name_u16.size(), existing, is_ctor, has_extends, &proto_props,
                             &proto_count, &ctor_props, &ctor_count, &err)) {
    return ThrowEffectError(state, ctx, err);
  }
  DefineGuard guard{state.session, state.RealmId(ctx), reg_id, name_u16.data(), name_u16.size()};
  // 1. Read constructor prototype (must be an object).
  Local<Value> proto_val;
  if (!ctor->Get(ctx, Lit(vm, "prototype")).ToLocal(&proto_val)) return;
  if (!proto_val->IsObject()) return TypeError(vm, "Constructor prototype must be an object");
  auto proto = proto_val.As<Object>();

  // 2. Read lifecycle callbacks from prototype in Rust-supplied order.
  Id cb_mask = 0;
  LocalVector<Value> stored(vm);
  stored.push_back(ctor);
  stored.push_back(proto);
  for (std::size_t i = 0; i < proto_count; ++i) {
    Local<Value> cb;
    if (!proto->Get(ctx, Lit(vm, proto_props[i])).ToLocal(&cb)) return;
    if (!cb->IsUndefined()) {
      if (!cb->IsFunction()) return TypeError(vm, "Lifecycle callback must be a function");
      cb_mask |= 1u << static_cast<Id>(i);
    }
    stored.push_back(cb);
  }

  // 3. Read constructor properties in Rust-supplied order.
  std::vector<std::uint16_t> attrs;
  for (std::size_t i = 0; i < ctor_count; ++i) {
    auto& property = ctor_props[i];
    if (property.callback_mask && !(cb_mask & property.callback_mask)) continue;
    Local<Value> value;
    if (!ctor->Get(ctx, Lit(vm, property.name)).ToLocal(&value)) return;
    if (value->IsUndefined() || property.conversion == ConstructorProperty::Read) continue;
    if (!Each(ctx, value, [&](Local<Value> item) {
          if (property.conversion == ConstructorProperty::CollectStrings)
            return AppendU16(vm, ctx, item, attrs);
          return !item->ToString(ctx).IsEmpty();
        })) return;
  }

  // Commit in Rust.
  guard.active = false;
  std::uint64_t entry_id = 0;
  Effect commit_err{};
  if (!bindings_define_commit(state.session, state.RealmId(ctx), reg_id, name_u16.data(),
                              name_u16.size(), attrs.data(), attrs.size(), cb_mask, true,
                              &entry_id, &commit_err)) {
    return ThrowEffectError(state, ctx, commit_err);
  }
  auto tuple = Array::New(vm, stored.data(), stored.size());
  auto id_val = BigInt::NewFromUnsigned(vm, entry_id);
  if (entries->Set(ctx, id_val, tuple).IsEmpty() || rev->Set(ctx, ctor, id_val).IsEmpty()) return;
  state.DrainReactions();
}

void HandleSuperConstruct(State& state, Local<Context> ctx, const Info& info) {
  auto* vm = state.vm;
  if (!info.IsConstructCall()) return TypeError(vm, "Illegal constructor");
  auto new_target = info.NewTarget();
  if (!new_target->IsObject()) return TypeError(vm, "Illegal constructor");
  if (state.construct_stack && state.construct_stack->ctor == new_target) {
    auto* frame = state.construct_stack;
    if (frame->constructed) return TypeError(vm, "Already constructed");
    frame->constructed = true;
    if (!frame->proto.IsEmpty()) frame->target->SetPrototype(ctx, frame->proto).FromMaybe(false);
    info.GetReturnValue().Set(frame->target);
    return;
  }
  auto reg_id = bindings_default_registry(state.session, state.RealmId(ctx));
  auto reg_obj = reg_id ? state.Lookup(reg_id) : Local<Object>();
  if (reg_obj.IsEmpty()) return TypeError(vm, "Illegal constructor");
  auto rev_val = Local<Value>();
  if (!reg_obj->GetPrivate(ctx, ReverseKey(vm)).ToLocal(&rev_val) || !rev_val->IsMap())
    return TypeError(vm, "Illegal constructor");
  Local<Value> entry_val;
  if (!rev_val.As<Map>()->Get(ctx, new_target).ToLocal(&entry_val) || !entry_val->IsBigInt())
    return TypeError(vm, "Illegal constructor");
  auto entry_id = entry_val.As<BigInt>()->Uint64Value();
  ServiceReply out{};
  if (!bindings_super_construct(state.session, state.RealmId(ctx), reg_id, entry_id, &out))
    return TypeError(vm, "Failed to construct element");
  if (out.kind == ServiceReply::Throw) {
    auto err = state.Wrap(ctx, out.brand, out.handle);
    if (!err.IsEmpty()) vm->ThrowException(err);
    return;
  }
  auto self = info.This();
  state.Bind(self, out.handle, out.brand);
  if (!state.LinkObjects(ctx, self, out)) return;
  info.GetReturnValue().Set(self);
}
}  // namespace

void ExecuteRegister(State& state, Id slot, const Info& info) {
  auto* vm = state.vm;
  auto ctx = vm->GetCurrentContext();
  const auto& spec = state.view.slots[slot];
  if (spec.input == ShapeIn::SuperConstruct) return HandleSuperConstruct(state, ctx, info);
  const auto receiver = info.This();
  auto reg_id = state.Unwrap(receiver);
  if (!info.IsConstructCall() && !bindings_receiver(state.session, slot, reg_id, false))
    return TypeError(vm, "Illegal invocation");
  if (info.IsConstructCall()) {
    EffectArgs args{};
    args.argument = state.RealmId(ctx);
    Effect out{};
    if (!bindings_effect(state.session, slot, &args, &out) || out.kind != Effect::Bind)
      return TypeError(vm, "Construction failed");
    state.Bind(receiver, out.value, spec.owner);
    return;
  }
  if (spec.input == ShapeIn::RegisterClass)
    return HandleDefine(state, ctx, receiver, reg_id, spec, info);
  if (info.Length() < static_cast<int>(spec.required))
    return TypeError(vm, "Missing required argument");

  EffectArgs args{};
  args.receiver = reg_id;
  args.argument = state.RealmId(ctx);
  std::vector<std::uint16_t> text;
  switch (spec.input) {
    case ShapeIn::RegistryText: {
      Local<String> name;
      if (!info[0]->ToString(ctx).ToLocal(&name)) return;
      text.resize(name->Length());
      if (!text.empty()) name->Write(vm, 0, static_cast<int>(text.size()), text.data());
      args.text = text.data();
      args.length = text.size();
      break;
    }
    case ShapeIn::RegistryLookup: {
      if (!info[0]->IsFunction()) return TypeError(vm, "Expected a constructor function");
      auto rev_val = Local<Value>();
      if (receiver->GetPrivate(ctx, ReverseKey(vm)).ToLocal(&rev_val) && rev_val->IsMap()) {
        Local<Value> id_val;
        if (rev_val.As<Map>()->Get(ctx, info[0]).ToLocal(&id_val) && id_val->IsBigInt())
          args.callback = id_val.As<BigInt>()->Uint64Value();
      }
      break;
    }
    case ShapeIn::RegistryNode: {
      if (!info[0]->IsObject()) return TypeError(vm, "Expected a Node");
      args.callback = state.Unwrap(info[0].As<Object>());
      if (!args.callback || !bindings_is_node(state.session, args.callback))
        return TypeError(vm, "Expected a Node");
      break;
    }
    default:
      return TypeError(vm, "Unsupported registry operation");
  }
  Effect out{};
  if (!bindings_effect(state.session, slot, &args, &out)) return TypeError(vm, "Invalid argument");
  switch (out.kind) {
    case Effect::RegistryGet: {
      if (!out.value) return info.GetReturnValue().SetUndefined();
      auto entries = EnsureMap(ctx, receiver, EntriesKey(vm));
      Local<Value> tuple;
      if (!entries.IsEmpty() && entries->Get(ctx, BigInt::NewFromUnsigned(vm, out.value)).ToLocal(&tuple) &&
          tuple->IsArray()) {
        Local<Value> ctor;
        if (tuple.As<Array>()->Get(ctx, 0).ToLocal(&ctor)) info.GetReturnValue().Set(ctor);
      }
      return;
    }
    case Effect::RegistryGetName: {
      if (!out.length) return info.GetReturnValue().SetNull();
      Local<String> s;
      if (String::NewFromTwoByte(vm, static_cast<const std::uint16_t*>(out.data),
                                 NewStringType::kNormal, static_cast<int>(out.length))
              .ToLocal(&s))
        info.GetReturnValue().Set(s);
      return;
    }
    case Effect::RegistryWhenDefined: {
      if (out.related) {
        auto entries = EnsureMap(ctx, receiver, EntriesKey(vm));
        Local<Value> tuple, ctor;
        if (!entries.IsEmpty() && entries->Get(ctx, BigInt::NewFromUnsigned(vm, out.value)).ToLocal(&tuple) &&
            tuple->IsArray() && tuple.As<Array>()->Get(ctx, 0).ToLocal(&ctor))
          return state.ReturnPromise(info, ctor, false);
      }
      if (out.value) {
        auto table = PendingResolvers(ctx, receiver, vm);
        auto key = BigInt::NewFromUnsigned(vm, out.value);
        Local<Value> existing;
        if (table.IsEmpty() || !table->Get(ctx, key).ToLocal(&existing)) return;
        if (existing->IsObject())
          return info.GetReturnValue().Set(existing.As<Promise::Resolver>()->GetPromise());
        Local<Promise::Resolver> resolver;
        if (!Promise::Resolver::New(ctx).ToLocal(&resolver) ||
            table->Set(ctx, key, resolver).IsEmpty()) return;
        return info.GetReturnValue().Set(resolver->GetPromise());
      }
      return;
    }
    case Effect::Throw: {
      if (spec.returns_promise) {
        auto obj = state.Wrap(ctx, static_cast<Id>(out.length), out.value);
        if (!obj.IsEmpty()) state.ReturnPromise(info, obj, true);
        return;
      }
      return ThrowEffectError(state, ctx, out);
    }
    case Effect::Undefined:
      if (!vm->IsExecutionTerminating())
        state.DrainReactions();
      return;
    default:
      throw std::logic_error("Unexpected registry effect reply");
  }
}

Local<Object> State::ConstructRegistered(Local<Context> ctx, std::uint64_t registry,
                                         std::uint64_t entry_id) {
  auto reg_obj = Lookup(registry);
  auto fallback = [&]() -> Local<Object> {
    ServiceReply fb{};
    if (!bindings_construct_fallback(session, RealmId(ctx), registry, entry_id, &fb)) return {};
    return WrapService(ctx, ctx->Global(), fb);
  };
  if (reg_obj.IsEmpty()) return fallback();
  auto entries = EnsureMap(ctx, reg_obj, EntriesKey(vm));
  Local<Value> tuple, ctor_val;
  if (entries.IsEmpty() || !entries->Get(ctx, BigInt::NewFromUnsigned(vm, entry_id)).ToLocal(&tuple) ||
      !tuple->IsArray() || !tuple.As<Array>()->Get(ctx, 0).ToLocal(&ctor_val) ||
      !ctor_val->IsFunction())
    return fallback();
  TryCatch caught(vm);
  Local<Object> created;
  const bool ok = ctor_val.As<Function>()->NewInstance(ctx, 0, nullptr).ToLocal(&created);
  if (caught.HasTerminated() || vm->IsExecutionTerminating()) return {};
  if (!ok || caught.HasCaught()) {
    if (caught.HasCaught()) ReportUncaughtError(*this, ctx, caught, {}, false);
    return fallback();
  }
  auto id = Unwrap(created);
  if (!id || !bindings_is_node(session, id)) {
    TryCatch report(vm);
    vm->ThrowException(Exception::TypeError(Lit(vm, "Constructed value is not an element")));
    if (report.HasCaught()) ReportUncaughtError(*this, ctx, report, {}, false);
    return fallback();
  }
  DrainReactions();
  return created;
}

void State::DrainReactions() {
  if (vm->IsExecutionTerminating() || !bindings_begin_reactions(session)) return;
  struct BatchGuard {
    Session* session;
    ~BatchGuard() { bindings_end_reactions(session); }
  } batch{session};
  while (!vm->IsExecutionTerminating()) {
    HandleScope scope(vm);
    ReactionStep step{};
    if (!bindings_drain_reaction(session, &step) || step.kind == ReactionStep::Done)
      return;
    auto target_ctx = FindContext(step.realm);
    if (target_ctx.IsEmpty()) continue;
    Context::Scope ctx_scope(target_ctx);
    if (step.links.link_count) {
      auto doc = target_ctx->GetEmbedderData(kBrands + view.count).As<Object>();
      if (!LinkObjects(target_ctx, doc, step.links)) return;
    }
    switch (step.kind) {
      case ReactionStep::ResolvePromise: {
        auto reg = Lookup(step.registry);
        if (reg.IsEmpty()) break;
        auto resolver = TakeResolver(*this, target_ctx, reg, step.ticket);
        if (resolver.IsEmpty()) break;
        auto entries = EnsureMap(target_ctx, reg, EntriesKey(vm));
        Local<Value> tuple, ctor;
        if (!entries.IsEmpty() &&
            entries->Get(target_ctx, BigInt::NewFromUnsigned(vm, step.entry_id)).ToLocal(&tuple) &&
            tuple->IsArray() && tuple.As<Array>()->Get(target_ctx, 0).ToLocal(&ctor))
          resolver->Resolve(target_ctx, ctor).FromMaybe(false);
        break;
      }
      case ReactionStep::Upgrade: {
        auto reg = Lookup(step.registry);
        auto target = Lookup(step.target);
        if (reg.IsEmpty() || target.IsEmpty()) {
          bindings_reaction_result(session, step.realm, step.target, step.entry_id, false);
          break;
        }
        auto entries = EnsureMap(target_ctx, reg, EntriesKey(vm));
        Local<Value> tuple, ctor_val, proto_val;
        if (entries.IsEmpty() ||
            !entries->Get(target_ctx, BigInt::NewFromUnsigned(vm, step.entry_id)).ToLocal(&tuple) ||
            !tuple->IsArray() || !tuple.As<Array>()->Get(target_ctx, 0).ToLocal(&ctor_val) ||
            !tuple.As<Array>()->Get(target_ctx, 1).ToLocal(&proto_val) ||
            !ctor_val->IsFunction() || !proto_val->IsObject()) {
          bindings_reaction_result(session, step.realm, step.target, step.entry_id, false);
          break;
        }
        TryCatch caught(vm);
        Local<Object> result;
        bool ok = false;
        {
          FrameGuard guard(this, target, proto_val.As<Object>(), ctor_val.As<Object>());
          ok = ctor_val.As<Function>()->NewInstance(target_ctx, 0, nullptr).ToLocal(&result) &&
               !caught.HasCaught() && result == target;
        }
        if (caught.HasTerminated() || vm->IsExecutionTerminating()) return;
        if (!ok && caught.HasCaught()) ReportUncaughtError(*this, target_ctx, caught, {}, false);
        bindings_reaction_result(session, step.realm, step.target, step.entry_id, ok);
        break;
      }
      case ReactionStep::Callback: {
        auto reg = Lookup(step.registry);
        auto target = Lookup(step.target);
        if (reg.IsEmpty() || target.IsEmpty()) break;
        auto entries = EnsureMap(target_ctx, reg, EntriesKey(vm));
        Local<Value> tuple, cb_val;
        if (entries.IsEmpty() ||
            !entries->Get(target_ctx, BigInt::NewFromUnsigned(vm, step.entry_id)).ToLocal(&tuple) ||
            !tuple->IsArray() ||
            !tuple.As<Array>()->Get(target_ctx, 2 + step.callback_index).ToLocal(&cb_val) ||
            !cb_val->IsFunction())
          break;
        TryCatch caught(vm);
        Local<Value> ignored;
        if (step.arguments == ReactionStep::Handles) {
          auto old_doc = Lookup(step.args[0]);
          auto new_doc = Lookup(step.args[1]);
          Local<Value> argv[]{old_doc.IsEmpty() ? Local<Value>(Null(vm)) : Local<Value>(old_doc),
                              new_doc.IsEmpty() ? Local<Value>(Null(vm)) : Local<Value>(new_doc)};
          (void)cb_val.As<Function>()->Call(target_ctx, target, 2, argv).ToLocal(&ignored);
        } else if (step.arguments == ReactionStep::NullableStrings) {
          Local<String> attr_name;
          if (!String::NewFromUtf8(vm, step.attr_len ? step.attr_name : "", NewStringType::kNormal,
                                   static_cast<int>(step.attr_len)).ToLocal(&attr_name))
            break;
          Local<Value> old_v = Null(vm);
          if (step.has_old) {
            Local<String> s;
            if (String::NewFromUtf8(vm, step.old_len ? step.old_val : "", NewStringType::kNormal,
                                    static_cast<int>(step.old_len)).ToLocal(&s))
              old_v = s;
          }
          Local<Value> new_v = Null(vm);
          if (step.has_new) {
            Local<String> s;
            if (String::NewFromUtf8(vm, step.new_len ? step.new_val : "", NewStringType::kNormal,
                                    static_cast<int>(step.new_len)).ToLocal(&s))
              new_v = s;
          }
          Local<Value> argv[]{attr_name, old_v, new_v, Null(vm)};
          (void)cb_val.As<Function>()->Call(target_ctx, target, 4, argv).ToLocal(&ignored);
        } else {
          (void)cb_val.As<Function>()->Call(target_ctx, target, 0, nullptr).ToLocal(&ignored);
        }
        if (caught.HasTerminated() || vm->IsExecutionTerminating()) return;
        if (caught.HasCaught()) ReportUncaughtError(*this, target_ctx, caught, {}, false);
        break;
      }
      case ReactionStep::DispatchEvent: {
        auto ev = Wrap(target_ctx, step.fallback_brand, step.args[0]);
        if (!ev.IsEmpty()) DispatchNativeEvent(*this, step.target, ev, false);
        break;
      }
      default:
        return;
    }
  }
}

}  // namespace pyv8c::bridge
