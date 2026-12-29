#include "bridge/data.h"
#include "bridge/clone.h"
#include "bridge/effects.h"
#include "bridge/observers.h"
#include "bridge/state.h"
#include <effects.h>
#include <bit>
#include <stdexcept>
#include <vector>

namespace pyv8c::bridge {
namespace {
using v8::Context;
using v8::Local;
using v8::Map;
using v8::Object;
using v8::String;
using v8::Value;

Local<String> StringKey(v8::Isolate* vm, const char* name) {
  return String::NewFromUtf8(vm, name, v8::NewStringType::kInternalized).ToLocalChecked();
}
Local<v8::Private> Key(v8::Isolate* vm, const char* name) {
  return v8::Private::ForApi(vm, StringKey(vm, name));
}
void TypeError(v8::Isolate* vm, const char* reason) {
  vm->ThrowException(v8::Exception::TypeError(StringKey(vm, reason)));
}

}  // namespace

// An ordinary WindowProxy has no spare embedder field. Its private wrapper
// shares the normal weak lifetime protocol; no process-global callback roots.
std::uint64_t GlobalId(State& state, Local<Context> ctx) {
  auto* vm = state.vm;
  auto key = Key(vm, "pyv8c.global-owner");
  Local<Value> value;
  if (!ctx->Global()->GetPrivate(ctx, key).ToLocal(&value)) return 0;
  if (value->IsObject()) return state.Unwrap(value.As<Object>());
  auto type = v8::ObjectTemplate::New(vm);
  type->SetInternalFieldCount(2);
  Local<Object> wrapper;
  if (!type->NewInstance(ctx).ToLocal(&wrapper)) return 0;
  auto id = bindings_global(state.session, state.RealmId(ctx));
  state.Bind(wrapper, id);
  wrapper->SetInternalField(1, ctx->Global());
  return ctx->Global()->SetPrivate(ctx, key, wrapper).FromMaybe(false) ? id : 0;
}

namespace {
Local<Object> Target(State& state, std::uint64_t id) {
  auto obj = state.Lookup(id);
  if (obj.IsEmpty()) return {};
  if (state.wrappers.at(id)->brand == absent && obj->InternalFieldCount() == 2)
    return obj->GetInternalField(1).As<Value>().As<Object>();
  return obj;
}

// A cycle through a listener closure is visible to V8 and may be collected.
Local<Map> Callbacks(Local<Context> ctx, Local<Object> receiver) {
  auto* vm = v8::Isolate::GetCurrent();
  auto key = Key(vm, "pyv8c.callbacks");
  Local<Value> value;
  if (!receiver->GetPrivate(ctx, key).ToLocal(&value)) return {};
  if (value->IsMap()) return value.As<Map>();
  auto map = Map::New(vm);
  if (!receiver->SetPrivate(ctx, key, map).FromMaybe(false)) return {};
  return map;
}

bool Release(Local<Context> ctx, Local<Map> map, Local<Value> callback, Local<Value> id) {
  return map->Delete(ctx, id).FromMaybe(false) && map->Delete(ctx, callback).FromMaybe(false);
}

// Only V8 owns the edges. Rooting via public properties or an isolate-wide
// Global table would make detached graphs observable or uncollectable.
bool Edge(State& state, Local<Object> owner, std::uint64_t id, bool remove, bool subscription = false) {
  auto ctx = state.vm->GetCurrentContext();
  auto key = Key(state.vm, subscription ? "pyv8c.subscribers" : "pyv8c.references");
  Local<Value> value;
  if (!owner->GetPrivate(ctx, key).ToLocal(&value)) return false;
  auto related = state.Lookup(id);
  if (related.IsEmpty()) return remove;
  auto set = value->IsSet() ? value.As<v8::Set>() : v8::Set::New(state.vm);
  if (remove) return !set->Delete(ctx, related).IsNothing();
  if (!value->IsSet() && !owner->SetPrivate(ctx, key, set).FromMaybe(false)) return false;
  return !set->Add(ctx, related).IsEmpty();
}

// Consume an IDL sequence once, including non-array iterables. Length-prefix
// each DOMString so neither an empty filter nor embedded NULs lose information.
bool ReadStrings(Local<Context> ctx, Local<Value> value, std::vector<std::uint16_t>& text) {
  auto* vm = v8::Isolate::GetCurrent();
  return Each(ctx, value, [&](Local<Value> element) {
    Local<String> name;
    if (!element->ToString(ctx).ToLocal(&name)) return false;
    auto length = static_cast<Id>(name->Length());
    text.push_back(static_cast<std::uint16_t>(length));
    text.push_back(static_cast<std::uint16_t>(length >> 16));
    auto start = text.size();
    text.resize(start + length);
    if (length) name->Write(vm, 0, length, text.data() + start);
    return true;
  });
}

bool ResolveNullableNative(State& state, Local<Value> item, Id required_brand, std::uint64_t& out) {
  auto* vm = state.vm;
  if (item->IsNullOrUndefined()) {
    out = 0;
    return true;
  }
  if (!item->IsObject()) {
    TypeError(vm, "Invalid dictionary member type");
    return false;
  }
  auto obj = item.As<Object>();
  std::uint64_t handle = state.Unwrap(obj);
  if (!handle) {
    Local<Context> target;
    if (obj->GetCreationContext().ToLocal(&target) &&
        target->GetNumberOfEmbedderDataFields() > State::kState &&
        target->GetEmbedderData(State::kState)->IsExternal() &&
        target->GetEmbedderData(State::kState).As<v8::External>()->Value(
            v8::kExternalPointerTypeTagDefault) == &state &&
        obj == target->Global()) {
      handle = GlobalId(state, target);
    }
  }
  if (!handle || !bindings_is_native(state.session, handle, required_brand)) {
    TypeError(vm, "Invalid dictionary member type");
    return false;
  }
  out = handle;
  return true;
}

bool ReadNativeArray(State& state, Local<Context> ctx, Local<Value> item, Id required_brand,
                     Local<Value>& out) {
  auto* vm = state.vm;
  // Each opens a HandleScope per element; store wrappers directly in a V8 array.
  auto arr = v8::Array::New(vm);
  if (!item->IsUndefined()) {
    if (!Each(ctx, item, [&](Local<Value> elem) {
          auto id = elem->IsObject() ? state.Unwrap(elem.As<Object>()) : 0;
          if (!id || !bindings_is_native(state.session, id, required_brand)) {
            TypeError(vm, "Invalid sequence element type");
            return false;
          }
          return arr->CreateDataProperty(ctx, arr->Length(), elem).FromMaybe(false);
        }))
      return false;
  }
  if (!arr->SetIntegrityLevel(ctx, v8::IntegrityLevel::kFrozen).FromMaybe(false)) return false;
  out = arr;
  return true;
}

bool Options(State& state, Local<Value> value, const Slot& spec, EffectArgs& args,
             std::vector<std::uint16_t>& text, std::vector<std::uint64_t>& values, Local<Value>& retained) {
  auto* vm = state.vm;
  const auto ctx = vm->GetCurrentContext();
  if (!value->IsNullOrUndefined() && !value->IsObject()) {
    if (spec.input == ShapeIn::CallbackOptions) {
      args.bits = value->BooleanValue(vm);
      return true;
    }
    TypeError(vm, "Expected a dictionary");
    return false;
  }
  Local<Value> any_val;
  Local<Value> seq_val;
  Local<Value> promise_val;
  Id mask = 1;
  for (const auto& field : std::span(state.view.parameters + spec.first, spec.count)) {
    Local<Value> item = v8::Undefined(vm);
    if (value->IsObject() && !value.As<Object>()->Get(ctx, state.Text(field.name)).ToLocal(&item)) return false;
    if (field.kind == Parameter::Number) {
      double number = 0;
      if (item->IsUndefined() && field.reserved_field != absent) item = state.Text(field.reserved_field);
      if (!item->NumberValue(ctx).To(&number)) return false;
      values.push_back(std::bit_cast<std::uint64_t>(number));
    } else if (field.kind == Parameter::AnyNull) {
      any_val = (field.flags & Parameter::Missing) ? item
                : (item->IsUndefined() ? Local<Value>(v8::Null(vm)) : item);
    } else if (field.kind == Parameter::Promise) {
      if (item->IsUndefined() && !(field.flags & Parameter::Optional)) {
        TypeError(vm, "Missing required dictionary member");
        return false;
      }
      if (item->IsPromise()) {
        promise_val = item;
      } else {
        Local<v8::Promise::Resolver> resolver;
        if (!v8::Promise::Resolver::New(ctx).ToLocal(&resolver)) return false;
        if (!resolver->Resolve(ctx, item).FromMaybe(false)) return false;
        promise_val = resolver->GetPromise();
      }
    } else if (field.kind == Parameter::Text) {
      if ((field.flags & Parameter::Nullable) && item->IsNullOrUndefined()) {
        values.push_back(UINT64_MAX);
        if (mask) mask <<= 1;
        continue;
      }
      if (item->IsUndefined()) {
        if (field.reserved_field != absent) item = state.Text(field.reserved_field);
        else if (field.flags & Parameter::Optional) item = String::Empty(vm);
      }
      Local<String> str;
      if (!item->ToString(ctx).ToLocal(&str)) return false;
      const auto offset = text.size();
      const auto len = str->Length();
      text.resize(offset + len);
      if (len) str->Write(vm, 0, len, text.data() + offset);
      values.push_back((static_cast<std::uint64_t>(offset) << 32) | static_cast<std::uint32_t>(len));
    } else if (field.kind == Parameter::Native && (field.flags & Parameter::Nullable)) {
      std::uint64_t handle = 0;
      if (!ResolveNullableNative(state, item, field.reserved_field, handle)) return false;
      if (handle) args.present |= mask;
      values.push_back(handle);
    } else if (field.kind == Parameter::Sequence && (field.flags & Parameter::Optional) &&
               state.view.parameters[field.reserved_field].kind == Parameter::Native) {
      const auto type = state.view.parameters[field.reserved_field].reserved_field;
      if (!ReadNativeArray(state, ctx, item, type, seq_val)) return false;
    } else if (!item->IsUndefined()) {
      args.present |= mask;
      switch (field.kind) {
        case Parameter::Boolean:
          if (item->BooleanValue(vm)) args.bits |= mask;
          break;
        case Parameter::Sequence:
          if (!ReadStrings(ctx, item, text)) return false;
          break;
        case Parameter::Native:
          if (!item->IsObject() || !bindings_is_native(state.session, state.Unwrap(item.As<Object>()), field.reserved_field)) {
            TypeError(vm, "Invalid dictionary member type");
            return false;
          }
          if (spec.input == ShapeIn::CallbackOptions) {
            args.argument = state.Unwrap(item.As<Object>());
          } else {
            values.push_back(state.Unwrap(item.As<Object>()));
          }
          break;
        default: throw std::logic_error("Invalid callback option");
      }
    } else if (field.kind == Parameter::Native && !(field.flags & Parameter::Optional)) {
      TypeError(vm, "Missing required dictionary member");
      return false;
    }
    if (field.kind == Parameter::Native && !(field.flags & Parameter::Optional)) {
      retained = item;
    }
    if (mask) mask <<= 1;
  }
  if (!promise_val.IsEmpty()) {
    Local<Value> slots[]{promise_val, any_val.IsEmpty() ? Local<Value>(v8::Undefined(vm)) : any_val};
    retained = v8::Array::New(vm, slots, 2);
  } else if (!seq_val.IsEmpty()) {
    Local<Value> slots[]{any_val.IsEmpty() ? Local<Value>(v8::Null(vm)) : any_val, seq_val};
    retained = v8::Array::New(vm, slots, 2);
  } else if (!any_val.IsEmpty()) {
    retained = any_val;
  }
  return true;
}

// Complete the Rust dispatch even if lookup, callback execution or JS
// termination unwinds the current invocation. This path never enters V8.
struct ActiveCall {
  Session* session;
  const EffectArgs& args;
  ~ActiveCall() {
    Effect ignored{};
    if (session) bindings_resume(session, args.receiver, args.argument, true, &ignored);
  }
};

void CallListener(State& state, Local<Context> ctx, Local<Value> callback, Local<Object> current,
                  Local<Object> argument, std::uint8_t handler) {
  auto* vm = state.vm;
  Local<Value> self = current;
  if (!callback->IsFunction()) {
    self = callback;
    if (!self.As<Object>()->Get(ctx, StringKey(vm, "handleEvent")).ToLocal(&callback)) return;
  }
  if (!callback->IsFunction()) return TypeError(vm, "Expected a callable callback member");
  if (handler == 2) {
    const std::uint16_t* msg = nullptr;
    const std::uint16_t* file = nullptr;
    std::size_t msg_len = 0, file_len = 0;
    Id lineno = 0, colno = 0;
    const auto id = state.Unwrap(argument);
    if (!bindings_error_details(state.session, id, &msg, &msg_len, &file, &file_len, &lineno, &colno))
      return;
    const std::uint16_t empty = 0;
    Local<String> msg_str, file_str;
    if (!String::NewFromTwoByte(vm, msg_len ? msg : &empty, v8::NewStringType::kNormal,
                                static_cast<int>(msg_len)).ToLocal(&msg_str) ||
        !String::NewFromTwoByte(vm, file_len ? file : &empty, v8::NewStringType::kNormal,
                                static_cast<int>(file_len)).ToLocal(&file_str))
      return;
    Local<Value> err = argument->InternalFieldCount() > 1
                           ? argument->GetInternalField(1).As<Value>()
                           : Local<Value>(v8::Undefined(vm));
    Local<Value> argv[]{msg_str, file_str, v8::Integer::NewFromUnsigned(vm, lineno),
                        v8::Integer::NewFromUnsigned(vm, colno), err};
    Local<Value> result;
    if (!callback.As<v8::Function>()->Call(ctx, self, 5, argv).ToLocal(&result)) return;
    bindings_handler_result(state.session, id, result->IsTrue());
    return;
  }
  Local<Value> argv[]{argument};
  Local<Value> result;
  if (!callback.As<v8::Function>()->Call(ctx, self, 1, argv).ToLocal(&result)) return;
  if (handler == 1) bindings_handler_result(state.session, state.Unwrap(argument), result->IsFalse());
}

void Dispatch(State& state, Local<Object> receiver, Local<Object> argument, const EffectArgs& args,
              bool& accepted, bool top_level = false) {
  ActiveCall guard{state.session, args};
  auto* vm = state.vm;
  const auto ctx = vm->GetCurrentContext();
  ServiceReply links{};
  const std::uint64_t* ids = nullptr;
  std::size_t count = 0;
  if (!bindings_event_path(state.session, args.argument, &ids, &count, &links) ||
      !state.LinkObjects(ctx, receiver, links)) return;
  // Stay rooted across reentrant moves and GC. Only the target remains
  // reachable through the event after dispatch, never the whole old path.
  v8::LocalVector<Object> path(vm);
  for (auto id : std::span(ids, count)) {
    auto object = Target(state, id);
    if (object.IsEmpty()) throw std::logic_error("Missing event target");
    path.push_back(object);
  }
  if (!argument->SetPrivate(ctx, Key(vm, "pyv8c.association"), receiver).FromMaybe(false)) return;
  while (!vm->IsExecutionTerminating()) {
    v8::HandleScope handles(vm);
    Effect step{};
    if (!bindings_resume(state.session, args.receiver, args.argument, false, &step))
      throw std::logic_error("invalid callback state");
    if (step.kind == Effect::Boolean) {
      guard.session = nullptr;
      accepted = step.value != 0;
      return;
    }
    if (step.kind != Effect::Invoke) throw std::logic_error("unexpected callback action");
    if (step.length >= path.size()) throw std::logic_error("Invalid event path index");
    auto current = path[step.length];
    const auto map = Callbacks(ctx, current);
    const auto key = v8::BigInt::NewFromUnsigned(vm, step.value);
    Local<Value> callback;
    if (map.IsEmpty() || !map->Get(ctx, key).ToLocal(&callback)) return;
    if (!callback->IsObject()) throw std::logic_error("missing callback handle");
    if (step.release && !Release(ctx, map, callback, key)) return;
    if (step.related && !Edge(state, current, step.related, true)) return;
    if (step.refresh && !RetainRelated(state, current, state.Unwrap(current))) return;
    v8::TryCatch errors(vm);
    errors.SetVerbose(true);
    CallListener(state, ctx, callback, current, argument, step.handler);
    // Rust selects callback boundaries. No new JS may run on a nested
    // entry or during termination, even if an earlier listener threw.
    if (step.checkpoint && top_level && !errors.HasTerminated() && !vm->IsExecutionTerminating()) {
      if (errors.HasCaught()) errors.Reset();
      if (auto* queue = ctx->GetMicrotaskQueue()) queue->PerformCheckpoint(vm);
    }
    if (errors.HasTerminated()) {
      errors.ReThrow();
      return;
    }
  }
}

bool Trusted(State& state, Local<Object> target, std::uint64_t id, const char* name, bool bubbles,
             bool top_level) {
  if (target.IsEmpty() || state.vm->IsExecutionTerminating()) return false;
  EffectArgs args{};
  args.receiver = id;
  Effect output{};
  if (!bindings_lifecycle(state.session, args.receiver, name, bubbles, &output)) return false;
  args.argument = output.value;
  auto event = state.Wrap(state.vm->GetCurrentContext(), static_cast<Id>(output.length), args.argument);
  if (event.IsEmpty()) {
    Effect ignored{};
    bindings_resume(state.session, args.receiver, args.argument, true, &ignored);
    return false;
  }
  bool accepted = false;
  Dispatch(state, target, event, args, accepted, top_level);
  return accepted && !state.vm->IsExecutionTerminating();
}

bool Commands(State& state, const Effect& out, Local<Value> argument, bool top_level) {
  if (!out.length) return true;
  auto* vm = state.vm;
  auto ctx = vm->GetCurrentContext();
  ServiceReply links{};
  if (bindings_drain_links(state.session, &links) && links.link_count) {
    auto doc = ctx->GetEmbedderData(State::kBrands + state.view.count);
    auto anchor = doc->IsObject() ? doc.As<Object>() : ctx->Global();
    if (!state.LinkObjects(ctx, anchor, links)) return false;
  }
  const auto* begin = static_cast<const EffectCommand*>(out.data);
  // Copy before reentry; keep all existing wrappers alive across callbacks
  // and weak collection, including objects referenced by later steps.
  const std::vector<EffectCommand> work(begin, begin + out.length);
  v8::LocalVector<Object> keep(vm);
  for (const auto& step : work) {
    if (step.op == EffectCommand::Create || step.op == EffectCommand::DispatchEvent) {
      if (auto obj = state.Lookup(step.value); !obj.IsEmpty()) keep.push_back(obj);
    }
    if (auto obj = state.Lookup(step.object); !obj.IsEmpty()) keep.push_back(obj);
    if (step.op == EffectCommand::CopyValue || step.op == EffectCommand::Link ||
        step.op == EffectCommand::StoreSerialized) {
      if (auto obj = state.Lookup(step.value); !obj.IsEmpty()) keep.push_back(obj);
    }
  }
  bool last_accepted = true;
  for (const auto& step : work) {
    if (vm->IsExecutionTerminating()) return false;
    if (step.op == EffectCommand::Create) {
      auto created = state.Wrap(ctx, step.destination, step.object);
      if (created.IsEmpty()) return false;
      keep.push_back(created);
      continue;
    }
    if (step.op == EffectCommand::Continue) {
      Effect next{};
      if (bindings_effect_continue(state.session, step.value, last_accepted, &next) &&
          next.kind == Effect::Commands) {
        if (!Commands(state, next, {}, top_level)) return false;
      }
      continue;
    }
    auto object = Target(state, step.object);
    if (object.IsEmpty()) return false;
    switch (step.op) {
      case EffectCommand::DispatchEvent: {
        auto ev = state.Lookup(step.value);
        if (ev.IsEmpty()) return false;
        bool accepted = false;
        if (!DispatchNativeEvent(state, step.object, ev, top_level, &accepted)) return false;
        last_accepted = accepted;
        break;
      }
      case EffectCommand::Link:
      case EffectCommand::Unlink:
        if (!Edge(state, object, step.value, step.op == EffectCommand::Unlink)) return false;
        break;
      case EffectCommand::Subscribe:
      case EffectCommand::Unsubscribe:
        if (!Edge(state, object, step.value, step.op == EffectCommand::Unsubscribe, true)) return false;
        break;
      case EffectCommand::StoreArgument:
        if (argument.IsEmpty()) return false;
        object->SetInternalField(1, argument);
        break;
      case EffectCommand::StoreObject: {
        auto value = state.Wrap(ctx, step.destination, step.value);
        if (value.IsEmpty()) return false;
        object->SetInternalField(1, value);
        break;
      }
      case EffectCommand::CopyValue: {
        auto payload = RetainedValue(state, step.value);
        if (payload.IsEmpty()) return false;
        object->SetInternalField(1, payload);
        break;
      }
      case EffectCommand::StoreSerialized: {
        const std::uint8_t* bytes = nullptr;
        std::size_t len = 0;
        std::uint64_t token = 0;
        if (!bindings_serialized_payload(state.session, step.object, &bytes, &len, &token))
          return false;
        Local<Value> payload;
        if (!len) {
          payload = v8::Null(vm);
        } else if (!CloneDecode(state, ctx, {bytes, len}).ToLocal(&payload)) {
          return false;
        }
        if (object->InternalFieldCount() < 2) return false;
        object->SetInternalField(1, payload);
        if (step.value && token && step.name) {
          auto holder = Target(state, step.value);
          if (!holder.IsEmpty()) {
            Local<Value> pair[]{v8::BigInt::NewFromUnsigned(vm, token), payload};
            auto key = v8::Private::ForApi(vm, StringKey(vm, step.name));
            if (!holder->SetPrivate(ctx, key, v8::Array::New(vm, pair, 2)).FromMaybe(false))
              return false;
          }
        }
        break;
      }
      case EffectCommand::Release: {
        auto map = Callbacks(ctx, object);
        auto id = v8::BigInt::NewFromUnsigned(vm, step.value);
        Local<Value> callback;
        if (map.IsEmpty() || !map->Get(ctx, id).ToLocal(&callback) || !Release(ctx, map, callback, id)) return false;
        break;
      }
      case EffectCommand::Reject: {
        auto payload = RetainedValue(state, step.object);
        if (payload.IsEmpty() || !RejectPending(state, step.destination, step.value, payload)) return false;
        break;
      }
      case EffectCommand::Dispatch:
        if (!DispatchTrusted(state, step.object, step.name, top_level)) return false;
        break;
      case EffectCommand::Hold: {
        const auto key = state.TimerKey();
        auto value = ctx->GetEmbedderData(key);
        auto table = value->IsMap() ? value.As<Map>() : Map::New(vm);
        if (!value->IsMap()) ctx->SetEmbedderData(key, table);
        if (table->Set(ctx, v8::BigInt::NewFromUnsigned(vm, step.object), object).IsEmpty()) return false;
        break;
      }
      default: throw std::logic_error("Unexpected engine action");
    }
  }
  return true;
}
}  // namespace

Local<Value> RetainedValue(State& state, std::uint64_t id) {
  auto object = state.Lookup(id);
  if (object.IsEmpty() || object->InternalFieldCount() < 2) return {};
  return object->GetInternalField(1).As<Value>();
}

bool RetainRelated(State& state, Local<Object> owner, std::uint64_t id) {
  Effect out{};
  return state.Unwrap(owner) == id && bindings_related(state.session, id, &out) && Commands(state, out, {}, false);
}

bool RunCommands(State& state, const Effect& out, bool top_level) {
  return Commands(state, out, {}, top_level);
}

bool DeliverDeadline(State& state, std::uint64_t id) {
  auto ctx = state.vm->GetCurrentContext();
  auto table = ctx->GetEmbedderData(state.TimerKey()).As<Map>();
  auto key = v8::BigInt::NewFromUnsigned(state.vm, id);
  Local<Value> held;
  Effect out{};
  return table->Get(ctx, key).ToLocal(&held) && held->IsObject() && table->Delete(ctx, key).FromMaybe(false) &&
         bindings_deadline(state.session, id, &out) && Commands(state, out, {}, true);
}

bool DeliverEffect(State& state, std::uint64_t id) {
  Effect out{};
  return bindings_effect_task(state.session, id, &out) &&
         (out.kind != Effect::Commands || Commands(state, out, {}, true));
}

namespace {
Local<Map> RejectionMap(State& state, Local<Context> ctx, bool create) {
  auto value = ctx->GetEmbedderData(state.RejectionKey());
  if (value->IsMap()) return value.As<Map>();
  if (!create) return {};
  auto map = Map::New(state.vm);
  ctx->SetEmbedderData(state.RejectionKey(), map);
  return map;
}
}  // namespace

void OnPromiseReject(v8::PromiseRejectMessage message) {
  auto* vm = v8::Isolate::GetCurrent();
  if (!vm || vm->IsExecutionTerminating()) return;
  auto promise = message.GetPromise();
  if (promise.IsEmpty()) return;
  Local<Context> ctx;
  if (!promise->GetCreationContext().ToLocal(&ctx)) ctx = vm->GetCurrentContext();
  if (ctx.IsEmpty() || ctx->GetNumberOfEmbedderDataFields() <= State::kState ||
      !ctx->GetEmbedderData(State::kState)->IsExternal())
    return;
  auto* state = static_cast<State*>(
      ctx->GetEmbedderData(State::kState).As<v8::External>()->Value(v8::kExternalPointerTypeTagDefault));
  if (!state || ctx->GetNumberOfEmbedderDataFields() <= state->RejectionKey()) return;
  auto realm_val = ctx->GetEmbedderData(state->RealmKey());
  if (!realm_val->IsUint32()) return;
  const Id realm = realm_val.As<v8::Uint32>()->Value();
  if (state->FindContext(realm) != ctx) return;
  v8::Context::Scope scope(ctx);
  auto priv_key = Key(vm, "pyv8c.rejection");
  const auto event = message.GetEvent();
  if (event == v8::kPromiseRejectWithNoHandler) {
    Local<Value> existing;
    if (promise->GetPrivate(ctx, priv_key).ToLocal(&existing) && existing->IsArray()) return;
    const auto id = bindings_promise_rejected(state->session, realm);
    if (!id) return;
    Local<Value> reason = message.GetValue();
    if (reason.IsEmpty()) reason = v8::Undefined(vm);
    Local<Value> pair[]{v8::BigInt::NewFromUnsigned(vm, id), reason};
    if (!promise->SetPrivate(ctx, priv_key, v8::Array::New(vm, pair, 2)).FromMaybe(false)) return;
    auto map = RejectionMap(*state, ctx, true);
    (void)map->Set(ctx, v8::BigInt::NewFromUnsigned(vm, id), promise);
  } else if (event == v8::kPromiseHandlerAddedAfterReject) {
    Local<Value> existing;
    if (!promise->GetPrivate(ctx, priv_key).ToLocal(&existing) || !existing->IsArray()) return;
    auto pair = existing.As<v8::Array>();
    if (pair->Length() < 2) return;
    Local<Value> id_val;
    if (!pair->Get(ctx, 0).ToLocal(&id_val) || !id_val->IsBigInt()) return;
    const auto id = id_val.As<v8::BigInt>()->Uint64Value();
    const bool keep_pinned = bindings_promise_handled(state->session, realm, id);
    if (keep_pinned) {
      auto map = RejectionMap(*state, ctx, true);
      (void)map->Set(ctx, v8::BigInt::NewFromUnsigned(vm, id), promise);
    } else {
      (void)promise->DeletePrivate(ctx, priv_key);
      if (auto map = RejectionMap(*state, ctx, false); !map.IsEmpty())
        (void)map->Delete(ctx, v8::BigInt::NewFromUnsigned(vm, id));
    }
  }
}

void OnMicrotasksCompleted(v8::Isolate* vm, void* data) {
  if (!vm || vm->IsExecutionTerminating() || !data) return;
  bindings_microtasks_completed(static_cast<State*>(data)->session);
}

bool DeliverRejection(State& state, Local<Context> ctx, std::uint64_t id, bool handled) {
  auto* vm = state.vm;
  auto map = RejectionMap(state, ctx, false);
  if (map.IsEmpty()) return true;
  auto key = v8::BigInt::NewFromUnsigned(vm, id);
  Local<Value> val;
  if (!map->Get(ctx, key).ToLocal(&val)) return true;
  (void)map->Delete(ctx, key);
  if (!val->IsPromise()) return true;
  auto promise = val.As<v8::Promise>();
  auto priv_key = Key(vm, "pyv8c.rejection");
  Local<Value> meta;
  Local<Value> reason = v8::Undefined(vm);
  if (promise->GetPrivate(ctx, priv_key).ToLocal(&meta) && meta->IsArray()) {
    Local<Value> r;
    if (meta.As<v8::Array>()->Get(ctx, 1).ToLocal(&r)) reason = r;
  }
  const Id realm = state.RealmId(ctx);
  if (!handled) {
    if (promise->HasHandler()) {
      (void)promise->DeletePrivate(ctx, priv_key);
      bindings_finish_rejection(state.session, realm, id, true);
      return true;
    }
    Id brand = 0;
    std::uint64_t ev_handle = 0;
    if (!bindings_begin_rejection_event(state.session, realm, false, &brand, &ev_handle))
      return true;
    auto ev = state.Wrap(ctx, brand, ev_handle);
    if (ev.IsEmpty() || ev->InternalFieldCount() < 2) {
      bindings_finish_rejection(state.session, realm, id, true);
      return !vm->IsExecutionTerminating();
    }
    Local<Value> slots[]{promise, reason};
    ev->SetInternalField(1, v8::Array::New(vm, slots, 2));
    DispatchNativeEvent(state, GlobalId(state, ctx), ev, true);
    if (vm->IsExecutionTerminating()) return false;
    const bool now_handled = promise->HasHandler();
    if (now_handled) (void)promise->DeletePrivate(ctx, priv_key);
    bindings_finish_rejection(state.session, realm, id, now_handled);
    return true;
  }
  (void)promise->DeletePrivate(ctx, priv_key);
  Id brand = 0;
  std::uint64_t ev_handle = 0;
  if (!bindings_begin_rejection_event(state.session, realm, true, &brand, &ev_handle))
    return true;
  auto ev = state.Wrap(ctx, brand, ev_handle);
  if (ev.IsEmpty() || ev->InternalFieldCount() < 2) return !vm->IsExecutionTerminating();
  Local<Value> slots[]{promise, reason};
  ev->SetInternalField(1, v8::Array::New(vm, slots, 2));
  DispatchNativeEvent(state, GlobalId(state, ctx), ev, true);
  return !vm->IsExecutionTerminating();
}

bool DispatchTrusted(State& state, std::uint64_t id, const char* name, bool top_level) {
  return Trusted(state, Target(state, id), id, name, false, top_level);
}

bool DispatchTrustedBubbles(State& state, std::uint64_t id, const char* name, bool bubbles, bool top_level) {
  return Trusted(state, Target(state, id), id, name, bubbles, top_level);
}

bool DispatchNativeEvent(State& state, std::uint64_t target, Local<Object> event,
                         bool top_level, bool* accepted_out) {
  if (event.IsEmpty() || state.vm->IsExecutionTerminating()) return false;
  const auto id = state.Unwrap(event);
  Effect output{};
  if (!id || !bindings_begin_external_event(state.session, target, id, &output) ||
      output.kind != Effect::Associate || output.value != id) return false;
  EffectArgs args{};
  args.receiver = target;
  args.argument = id;
  bool accepted = false;
  Dispatch(state, Target(state, target), event, args, accepted, top_level);
  if (accepted_out) *accepted_out = accepted;
  return !state.vm->IsExecutionTerminating();
}

void ReportRawError(State& state, Local<Context> ctx, Local<Value> thrown,
                    const std::uint16_t* message, std::size_t message_len,
                    const std::uint16_t* filename, std::size_t filename_len,
                    Id lineno, Id colno, bool top_level) {
  Id brand = 0;
  std::uint64_t handle = 0;
  if (bindings_script_error(state.session, state.RealmId(ctx),
                            message, message_len,
                            filename, filename_len,
                            lineno, colno, &brand, &handle)) {
    auto event = state.Wrap(ctx, brand, handle);
    if (!event.IsEmpty()) {
      if (event->InternalFieldCount() > 1) event->SetInternalField(1, thrown);
      DispatchNativeEvent(state, GlobalId(state, ctx), event, top_level);
      bindings_finish_error_event(state.session, state.RealmId(ctx), handle);
    }
  }
}

void ReportUncaughtValue(State& state, Local<Context> ctx, Local<Value> thrown,
                         Local<v8::Message> msg, std::string_view fallback_url, bool top_level) {
  auto* vm = state.vm;
  Local<String> msg_text = msg.IsEmpty()
                               ? String::NewFromUtf8Literal(vm, "JavaScript exception")
                               : msg->Get();
  Local<String> file_text = String::Empty(vm);
  if (!msg.IsEmpty()) {
    auto res_name = msg->GetScriptOrigin().ResourceName();
    if (!res_name.IsEmpty() && res_name->IsString()) file_text = res_name.As<String>();
  }
  if (!file_text->Length() && !fallback_url.empty()) {
    Local<String> url_text;
    if (String::NewFromUtf8(vm, fallback_url.data(), v8::NewStringType::kNormal,
                            static_cast<int>(fallback_url.size())).ToLocal(&url_text)) {
      file_text = url_text;
    }
  }
  const Id lineno = msg.IsEmpty() ? 0 : static_cast<Id>(msg->GetLineNumber(ctx).FromMaybe(0));
  const int col = msg.IsEmpty() ? -1 : msg->GetStartColumn(ctx).FromMaybe(-1);
  const Id colno = col >= 0 ? static_cast<Id>(col + 1) : 0;
  std::vector<std::uint16_t> msg_u16(msg_text->Length()), file_u16(file_text->Length());
  if (!msg_u16.empty()) msg_text->Write(vm, 0, static_cast<int>(msg_u16.size()), msg_u16.data());
  if (!file_u16.empty()) file_text->Write(vm, 0, static_cast<int>(file_u16.size()), file_u16.data());
  ReportRawError(state, ctx, thrown,
                 msg_u16.data(), msg_u16.size(),
                 file_u16.data(), file_u16.size(),
                 lineno, colno, top_level);
}

void ReportUncaughtError(State& state, Local<Context> ctx, v8::TryCatch& caught,
                         std::string_view fallback_url, bool top_level) {
  Local<Value> thrown = caught.Exception();
  Local<v8::Message> msg = caught.Message();
  caught.Reset();
  ReportUncaughtValue(state, ctx, thrown, msg, fallback_url, top_level);
}

bool DispatchLifecycle(Local<Context> ctx, bool window, const char* name, bool bubbles, bool top_level) {
  auto data = ctx->GetEmbedderData(State::kState);
  auto& state = *static_cast<State*>(data.As<v8::External>()->Value(v8::kExternalPointerTypeTagDefault));
  auto target = window ? ctx->Global() : ctx->GetEmbedderData(State::kBrands + state.view.count).As<Object>();
  return Trusted(state, target, window ? GlobalId(state, ctx) : state.Unwrap(target), name, bubbles, top_level);
}

void ExecuteEffect(State& state, Id slot, const Info& info) {
  auto* vm = state.vm;
  auto ctx = vm->GetCurrentContext();
  const auto receiver = info.This();
  const bool global = receiver == ctx->Global();
  EffectArgs args{};
  args.receiver = global ? GlobalId(state, ctx) : state.Unwrap(receiver);
  const auto& spec = state.view.slots[slot];
  if (spec.input == ShapeIn::RegisterClass || spec.input == ShapeIn::SuperConstruct ||
      spec.input == ShapeIn::RegistryText || spec.input == ShapeIn::RegistryLookup ||
      spec.input == ShapeIn::RegistryNode)
    return ExecuteRegister(state, slot, info);
  if (!info.IsConstructCall() && !bindings_receiver(state.session, slot, args.receiver, global))
    return TypeError(vm, "Illegal invocation");
  if (static_cast<Id>(info.Length()) < spec.required) return TypeError(vm, "Missing argument");
  std::vector<std::uint16_t> text;
  std::vector<std::uint64_t> inputs;
  auto append = [&](Local<Value> input) {
    Local<String> value;
    if (!input->ToString(ctx).ToLocal(&value)) return false;
    const auto offset = text.size();
    text.resize(offset + value->Length());
    if (value->Length()) value->Write(vm, 0, value->Length(), text.data() + offset);
    return true;
  };
  Local<Map> callbacks;
  Local<Value> timer;
  Local<Value> retained;
  switch (spec.input) {
    case ShapeIn::Handler:
      args.present = info[0]->IsFunction();
      break;
    case ShapeIn::Value:
      args.present = !info[0]->IsUndefined();
      break;
    case ShapeIn::Scalar: {
      double value;
      if (!info[0]->NumberValue(ctx).To(&value)) return;
      args.argument = state.RealmId(ctx);
      inputs.push_back(std::bit_cast<std::uint64_t>(value));
      break;
    }
    case ShapeIn::NativeSequence: {
      const auto type = state.view.parameters[spec.first].reserved_field;
      // Each opens a HandleScope per element. A V8 array keeps even temporary
      // wrappers alive until every iterator getter has completed.
      const auto roots = v8::Array::New(vm);
      if (!Each(ctx, info[0], [&](Local<Value> value) {
        auto id = value->IsObject() ? state.Unwrap(value.As<Object>()) : 0;
        if (!id || !bindings_is_native(state.session, id, type)) {
          TypeError(vm, "Invalid sequence element type");
          return false;
        }
        if (!roots->CreateDataProperty(ctx, roots->Length(), value).FromMaybe(false)) return false;
        inputs.push_back(id);
        return true;
      })) return;
      break;
    }
    case ShapeIn::Flag:
      args.bits = info[0]->BooleanValue(vm);
      break;
    case ShapeIn::RealmFunction:
      args.argument = state.RealmId(ctx);
      if (!info[0]->IsFunction()) return TypeError(vm, "Expected a function");
      break;
    case ShapeIn::NodeOptions:
      if (info[0]->IsObject()) args.argument = state.Unwrap(info[0].As<Object>());
      if (!args.argument || !bindings_is_node(state.session, args.argument))
        return TypeError(vm, "Expected a Node");
      if (!Options(state, info[1], spec, args, text, inputs, retained)) return;
      break;
    case ShapeIn::Timer:
    case ShapeIn::TimerId: {
      const bool creating = spec.input == ShapeIn::Timer;
      if (creating) {
        if (info[0]->IsFunction()) {
          v8::LocalVector<Value> values(vm);
          values.push_back(info[0]);
          for (int i = 2; i < info.Length(); ++i) values.push_back(info[i]);
          timer = v8::Array::New(vm, values.data(), values.size());
          args.present = 1;
        } else {
          Local<String> source;
          if (!info[0]->ToString(ctx).ToLocal(&source)) return;
          args.present = source->Length() != 0;
          timer = source;
        }
      }
      const auto delay_or_id = info[creating ? 1 : 0]->Int32Value(ctx);
      if (delay_or_id.IsNothing()) return;
      args.bits = static_cast<Id>(delay_or_id.FromJust());
      args.argument = state.RealmId(ctx);
      break;
    }
    case ShapeIn::TextOptions:
    case ShapeIn::CallbackOptions: {
      if (!append(info[0])) return;
      const bool listener = spec.input == ShapeIn::CallbackOptions;
      if (!listener) args.argument = state.RealmId(ctx);
      if (listener && !info[1]->IsNullOrUndefined() && !info[1]->IsObject())
        return TypeError(vm, "Expected a listener object");
      if (!Options(state, info[listener ? 2 : 1], spec, args, text, inputs, retained)) return;
      if (listener) args.present = 0;  // Callback presence is independent of option flags.
      // Option getters can reenter registration. Resolve identity last.
      if (listener && info[1]->IsObject()) {
        callbacks = Callbacks(ctx, receiver);
        Local<Value> id;
        if (callbacks.IsEmpty() || !callbacks->Get(ctx, info[1]).ToLocal(&id)) return;
        args.present = 1;
        if (id->IsBigInt()) args.callback = id.As<v8::BigInt>()->Uint64Value();
      }
      break;
    }
    case ShapeIn::Positional: {
      const auto params = std::span(state.view.parameters + spec.first, spec.count);
      Local<Value> any_val;
      Local<Value> seq_val;
      for (Id i = 0; i < params.size(); ++i) {
        const auto& field = params[i];
        Local<Value> item = info[i];
        if (field.kind == Parameter::Text) {
          if (item->IsUndefined() && (field.flags & Parameter::Optional)) {
            item = field.reserved_field != absent ? Local<Value>(state.Text(field.reserved_field))
                                                  : Local<Value>(String::Empty(vm));
          }
          const auto offset = text.size();
          if (!append(item)) return;
          const auto len = text.size() - offset;
          inputs.push_back((static_cast<std::uint64_t>(offset) << 32) | static_cast<std::uint32_t>(len));
        } else if (field.kind == Parameter::Boolean) {
          const Id mask = 1u << i;
          if (!item->IsUndefined()) {
            args.present |= mask;
            if (item->BooleanValue(vm)) args.bits |= mask;
          }
        } else if (field.kind == Parameter::Number) {
          double number = 0;
          if (item->IsUndefined()) {
            if (field.reserved_field != absent) {
              item = state.Text(field.reserved_field);
            } else if (field.flags & Parameter::Optional) {
              inputs.push_back(std::bit_cast<std::uint64_t>(0.0));
              continue;
            }
          }
          if (!item->NumberValue(ctx).To(&number)) return;
          inputs.push_back(std::bit_cast<std::uint64_t>(number));
        } else if (field.kind == Parameter::AnyNull) {
          any_val = (field.flags & Parameter::Missing) ? item
                    : (item->IsUndefined() ? Local<Value>(v8::Null(vm)) : item);
        } else if (field.kind == Parameter::Native && (field.flags & Parameter::Nullable)) {
          std::uint64_t handle = 0;
          if (!ResolveNullableNative(state, item, field.reserved_field, handle)) return;
          if (handle) args.present |= 1u << i;
          inputs.push_back(handle);
        } else if (field.kind == Parameter::Sequence &&
                   state.view.parameters[field.reserved_field].kind == Parameter::Native) {
          const auto type = state.view.parameters[field.reserved_field].reserved_field;
          if (!ReadNativeArray(state, ctx, item, type, seq_val)) return;
        } else {
          throw std::logic_error("Invalid positional effect conversion");
        }
      }
      if (!seq_val.IsEmpty()) {
        Local<Value> slots[]{any_val.IsEmpty() ? Local<Value>(v8::Null(vm)) : any_val, seq_val};
        retained = v8::Array::New(vm, slots, 2);
      } else if (!any_val.IsEmpty()) {
        retained = any_val;
      }
      break;
    }
    case ShapeIn::Wrapped:
      if (info[0]->IsObject()) args.argument = state.Unwrap(info[0].As<Object>());
      if (!args.argument) return TypeError(vm, "Expected a native object");
      break;
    case ShapeIn::Function:
      if (!info[0]->IsFunction()) return TypeError(vm, "Expected a function");
      break;
    case ShapeIn::Empty:
      if (spec.count && !Options(state, info[0], spec, args, text, inputs, retained)) return;
      break;
    default:
      return TypeError(vm, "Unsupported input");
  }
  args.values = inputs.data();
  args.count = inputs.size();
  args.text = text.data();
  args.length = text.size();
  Effect output{};
  if (!bindings_effect(state.session, slot, &args, &output)) return TypeError(vm, "Invalid argument");
  if (output.refresh && !RetainRelated(state, receiver, args.receiver)) return;
  if (output.related && output.kind != Effect::Bind && output.kind != Effect::Handler &&
      output.kind != Effect::SetHandler && !Edge(state, receiver, output.related, output.release))
    return;
  switch (output.kind) {
    case Effect::Commands:
      if (!Commands(state, output, info[0], false)) {
        if (!vm->IsExecutionTerminating()) TypeError(vm, "Failed to apply engine actions");
        return;
      }
      if (output.handler == 1) return info.GetReturnValue().Set(output.value != 0);
      if (output.value) info.GetReturnValue().Set(state.Lookup(output.value));
      return;
    case Effect::ThrowValue: {
      auto value = RetainedValue(state, output.value);
      if (!value.IsEmpty()) vm->ThrowException(value);
      return;
    }
    case Effect::Handler:
    case Effect::SetHandler: {
      if (!output.value) return info.GetReturnValue().SetNull();
      auto holder = output.related ? Target(state, output.related) : receiver;
      if (holder.IsEmpty()) return info.GetReturnValue().SetNull();
      auto map = Callbacks(ctx, holder);
      if (map.IsEmpty()) return;
      auto key = v8::BigInt::NewFromUnsigned(vm, output.value);
      if (output.kind == Effect::Handler) {
        Local<Value> value;
        if (map->Get(ctx, key).ToLocal(&value)) info.GetReturnValue().Set(value);
      } else if (args.present) {
        if (map->Set(ctx, key, info[0]).IsEmpty()) return;
      } else if (map->Delete(ctx, key).IsNothing()) return;
      return;
    }
    case Effect::Number:
      return info.GetReturnValue().Set(std::bit_cast<double>(output.value));
    case Effect::Undefined:
      return;
    case Effect::Integer:
      return info.GetReturnValue().Set(static_cast<Id>(output.value));
    case Effect::Boolean:
      return info.GetReturnValue().Set(output.value != 0);
    case Effect::Text: {
      Local<String> result;
      if (output.length == 0) return info.GetReturnValue().SetEmptyString();
      if (String::NewFromTwoByte(vm, static_cast<const std::uint16_t*>(output.data),
                                v8::NewStringType::kNormal, static_cast<int>(output.length))
              .ToLocal(&result))
        info.GetReturnValue().Set(result);
      return;
    }
    case Effect::Observer:
    case Effect::Watch:
    case Effect::Disconnect:
    case Effect::Take:
      return ApplyObserver(state, info, output);
    case Effect::Bind:
      state.Bind(receiver, output.value, state.view.slots[slot].owner);
      if (output.related && !RetainRelated(state, receiver, output.value)) return;
      if (!retained.IsEmpty()) receiver->SetInternalField(1, retained);
      return;
    case Effect::StoreDetail:
      if (!retained.IsEmpty()) receiver->SetInternalField(1, retained);
      return;
    case Effect::Detail:
      return info.GetReturnValue().Set(receiver->GetInternalField(1).As<Value>());
    case Effect::DetailSlot: {
      auto slots = receiver->GetInternalField(1).As<Value>();
      if (!slots->IsArray() || output.value >= slots.As<v8::Array>()->Length())
        return TypeError(vm, "Invalid retained value slot");
      Local<Value> value;
      if (slots.As<v8::Array>()->Get(ctx, static_cast<Id>(output.value)).ToLocal(&value))
        info.GetReturnValue().Set(value);
      return;
    }
    case Effect::Release:
      Release(ctx, callbacks, info[1], v8::BigInt::NewFromUnsigned(vm, output.value));
      return;
    case Effect::Retain: {
      auto id = v8::BigInt::NewFromUnsigned(vm, output.value);
      if (callbacks->Set(ctx, id, info[1]).IsEmpty()) return;
      if (callbacks->Set(ctx, info[1], id).IsEmpty()) return;
      return;
    }
    case Effect::Associate: {
      bool accepted = false;
      Dispatch(state, receiver, info[0].As<Object>(), args, accepted);
      if (!vm->IsExecutionTerminating()) info.GetReturnValue().Set(accepted);
      return;
    }
    case Effect::Reference: {
      auto obj = Target(state, output.value);
      if (obj.IsEmpty()) return info.GetReturnValue().SetNull();
      return info.GetReturnValue().Set(obj);
    }
    case Effect::Sequence: {
      const std::uint64_t* ids = nullptr;
      std::size_t count = 0;
      if (!bindings_event_path(state.session, output.value, &ids, &count, nullptr)) return;
      v8::LocalVector<Value> path(vm);
      for (auto id : std::span(ids, count)) {
        auto obj = Target(state, id);
        if (obj.IsEmpty()) throw std::logic_error("Missing event path entry");
        path.push_back(obj);
      }
      return info.GetReturnValue().Set(v8::Array::New(vm, path.data(), path.size()));
    }
    case Effect::Throw: {
      auto exception = state.Wrap(ctx, static_cast<Id>(output.length), output.value);
      if (!exception.IsEmpty()) vm->ThrowException(exception);
      return;
    }
    case Effect::Schedule:
    case Effect::Cancel: {
      const auto key = state.TimerKey();
      const auto value = ctx->GetEmbedderData(key);
      auto table = value->IsMap() ? value.As<Map>() : Map::New(vm);
      const auto id = v8::Integer::NewFromUnsigned(vm, static_cast<Id>(output.value));
      if (output.kind == Effect::Cancel) {
        // The current callback is already held by RunTask's local scope.
        if (table->Delete(ctx, id).IsNothing()) return;
        return;
      }
      if (!value->IsMap()) ctx->SetEmbedderData(key, table);
      if (table->Set(ctx, id, timer).IsEmpty()) {
        bindings_discard_timer(state.session, state.RealmId(ctx), static_cast<Id>(output.value));
        return;
      }
      return info.GetReturnValue().Set(id);
    }
    case Effect::Enqueue:
      if (auto* queue = ctx->GetMicrotaskQueue()) queue->EnqueueMicrotask(vm, info[0].As<v8::Function>());
      return;
    default:
      throw std::logic_error("unexpected effect response");
  }
}
}  // namespace pyv8c::bridge
