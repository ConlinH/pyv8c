#include "bridge/effects.h"
#include "bridge/state.h"
#include <algorithm>
#include <stdexcept>
#include <string_view>

namespace pyv8c::bridge {
namespace {
using namespace v8;
using Attr = PropertyAttribute;
using TemplateFn = Local<FunctionTemplate>;

struct Installation {
  State& state;
  Isolate* vm;
  const View& view;
  Local<Context> ctx;

  int ConstructorKey(Id i) const { return State::kBrands + view.count + State::kSingletonCount + i; }

  Local<String> Text(Id offset) { return state.Text(offset); }
  Local<Name> Key(Id offset) {
    const std::string_view name(view.strings + offset);
    if (name == "Symbol(Symbol.iterator)") return Symbol::GetIterator(vm);
    if (name == "Symbol(Symbol.asyncIterator)") return Symbol::GetAsyncIterator(vm);
    if (name == "Symbol(Symbol.toStringTag)") return Symbol::GetToStringTag(vm);
    if (name == "Symbol(Symbol.unscopables)") return Symbol::GetUnscopables(vm);
    if (name == "Symbol(Symbol.toPrimitive)") return Symbol::GetToPrimitive(vm);
    return Text(offset);
  }
  TemplateFn FunctionFor(const Member& m, bool setter = false) {
    const Id slot = setter ? m.setter : m.slot;
    auto fn = FunctionTemplate::New(vm, state.Callback(slot), Integer::NewFromUnsigned(vm, slot),
                                    {}, setter ? 1 : m.length, ConstructorBehavior::kThrow);
    auto name = Text(m.name);
    if (m.kind == Kind::Accessor) {
      auto prefix = setter ? String::NewFromUtf8Literal(vm, "set ") : String::NewFromUtf8Literal(vm, "get ");
      name = String::Concat(vm, prefix, name);
    }
    fn->SetClassName(name);
    return fn;
  }
  Local<Integer> Constant(const Member& m) {
    return m.length ? Integer::New(vm, static_cast<int32_t>(m.value)) : Integer::NewFromUnsigned(vm, m.value);
  }
  TemplateFn MakeTemplate(Id i) {
    const auto& row = view.interfaces[i];
    auto fn = row.slot == absent
                  ? FunctionTemplate::New(vm)
                  : FunctionTemplate::New(vm, state.Callback(row.slot), Integer::NewFromUnsigned(vm, row.slot));
    if (row.shape == Shape::Callback)
      fn->RemovePrototype();
    else if (row.prototype_flags == 7)
      fn->ReadOnlyPrototype();
    fn->SetClassName(Text(row.name));
    fn->SetLength(row.length);
    if (row.parent != absent) fn->Inherit(state.templates[row.parent].Get(vm));
    auto instance = fn->InstanceTemplate();
    // Wrapper identity and V8-visible reachability edges respectively.
    instance->SetInternalFieldCount(2);
    if (row.call_slot != absent) {
      // The instance and a prototype method can share an underlying native slot.
      auto call = state.instance_calls.contains(row.call_slot) ? State::CallInstance : State::Call;
      instance->SetCallAsFunctionHandler(call, Integer::NewFromUnsigned(vm, row.call_slot));
    }
    if (row.instance_flags & Interface::Undetectable) instance->MarkAsUndetectable();
    if (row.instance_flags & Interface::CheckAccess) state.Protect(instance, i);
    if (row.shape == Shape::Prototype && row.named) {
      auto prototype = fn->PrototypeTemplate();
      prototype->SetImmutableProto();
      state.AttachProperties(prototype, i);
    } else if (row.indexed || row.named || (state.trace_probes && state.trace_probes[i])) {
      state.AttachProperties(instance, i);
    }
    for (const auto& m : state.Members(row)) {
      if (m.site != Site::Instance) continue;
      auto key = Key(m.name);
      auto flags = static_cast<Attr>(m.flags);
      switch (m.kind) {
        case Kind::Accessor:
          instance->SetAccessorProperty(key, FunctionFor(m),
                                        m.setter == absent ? TemplateFn{} : FunctionFor(m, true), flags);
          break;
        case Kind::Method:
          instance->Set(key, FunctionFor(m), flags);
          break;
        case Kind::Constant:
          instance->Set(key, Constant(m), flags);
          break;
        case Kind::ObjectIntrinsic:
          instance->SetIntrinsicDataProperty(key, kObjProto_valueOf, flags);
          break;
        case Kind::Undefined:
          instance->Set(key, Undefined(vm), flags);
          break;
        default:
          throw std::logic_error("unknown instance installation");
      }
    }
    return fn;
  }
  bool InstallSite(Id i, Site site, Local<Object> object) {
    const auto& row = view.interfaces[i];
    const auto rows = state.Members(row);
    if (site == Site::Prototype &&
        !object->Delete(ctx, String::NewFromUtf8Literal(vm, "constructor")).FromMaybe(false))
      return false;
    for (const auto& m : rows) {
      if (m.site != site) continue;
      auto key = Key(m.name);
      auto flags = static_cast<Attr>(m.flags);
      Local<Value> value;
      switch (m.kind) {
        case Kind::Accessor: {
          Local<Function> get, set;
          if (!FunctionFor(m)->GetFunction(ctx).ToLocal(&get) ||
              (m.setter != absent && !FunctionFor(m, true)->GetFunction(ctx).ToLocal(&set)))
            return false;
          PropertyDescriptor desc(get, set);
          desc.set_enumerable(!(flags & DontEnum));
          desc.set_configurable(!(flags & DontDelete));
          if (!object->DefineProperty(ctx, key, desc).FromMaybe(false)) return false;
          continue;
        }
        case Kind::Constant:
          value = Constant(m);
          break;
        case Kind::Constructor:
          value = ctx->GetEmbedderData(ConstructorKey(i));
          break;
        case Kind::ToStringTag:
          value = Text(row.name);
          break;
        case Kind::Method: {
          Local<Function> method;
          if (!FunctionFor(m)->GetFunction(ctx).ToLocal(&method)) return false;
          value = method;
          break;
        }
        case Kind::Unscopables: {
          auto record = Object::New(vm, Null(vm), nullptr, nullptr, 0);
          std::vector<Id> keys;
          for (auto& arg : rows)
            if (arg.unscopable) keys.push_back(arg.name);
          std::ranges::sort(keys, {}, [&](Id n) { return std::string_view(view.strings + n); });
          for (auto n : keys)
            if (!record->CreateDataProperty(ctx, Text(n), True(vm)).FromMaybe(false)) return false;
          value = record;
          break;
        }
        case Kind::ArrayIntrinsic:
        case Kind::ObjectIntrinsic:
        case Kind::Alias: {
          auto source = object;
          if (m.kind == Kind::ArrayIntrinsic) source = Array::New(vm)->GetPrototype().As<Object>();
          if (m.kind == Kind::ObjectIntrinsic) source = Object::New(vm)->GetPrototype().As<Object>();
          if (!source->Get(ctx, Text(m.value)).ToLocal(&value) || !value->IsFunction()) return false;
          break;
        }
        case Kind::Undefined:
          value = Undefined(vm);
          break;
      }
      if (value.IsEmpty() || !object->DefineOwnProperty(ctx, key, value, flags).FromMaybe(false))
        return false;
    }
    return true;
  }
  // Keep the canonical constructor in the Realm. A script may delete or
  // shadow its global property before accessing a derived type or wrapper.
  Local<Function> Materialize(Id i) {
    auto cached = ctx->GetEmbedderData(ConstructorKey(i));
    if (cached->IsFunction()) return cached.As<Function>();
    const auto& row = view.interfaces[i];
    if (row.parent != absent && Materialize(row.parent).IsEmpty()) return {};
    auto templ = ctx->GetEmbedderDataV2(State::kBrands + i).As<FunctionTemplate>();
    Local<Function> fn;
    if (!templ->GetFunction(ctx).ToLocal(&fn)) return {};
    auto parent = row.parent;
    while (parent != absent && view.interfaces[parent].shape == Shape::Prototype)
      parent = view.interfaces[parent].parent;
    if (parent != absent &&
        !fn->SetPrototype(ctx, ctx->GetEmbedderData(ConstructorKey(parent))).FromMaybe(false)) return {};
    ctx->SetEmbedderData(ConstructorKey(i), fn);
    if (row.shape != Shape::Callback) {
      Local<Value> prototype;
      if (!fn->Get(ctx, String::NewFromUtf8Literal(vm, "prototype")).ToLocal(&prototype) ||
          !prototype->IsObject()) return {};
      if (row.error_prototype) {
        auto intrinsic = Exception::Error(String::Empty(vm)).As<Object>()->GetPrototype();
        if (!prototype.As<Object>()->SetPrototype(ctx, intrinsic).FromMaybe(false)) return {};
      }
      if (!InstallSite(i, Site::Prototype, prototype.As<Object>())) return {};
    }
    if (!InstallSite(i, Site::Interface, fn)) return {};
    ctx->SetEmbedderDataV2(State::kBrands + i, templ->InstanceTemplate());
    return fn;
  }

  static void Resolve(Local<Name>, const PropertyCallbackInfo<Value>& info) {
    auto* vm = info.GetIsolate();
    try {
      auto ctx = info.Holder()->GetCreationContextChecked(vm);
      Context::Scope scope(ctx);
      auto data = ctx->GetEmbedderData(State::kState).As<External>();
      auto* state = static_cast<State*>(data->Value(kExternalPointerTypeTagDefault));
      Installation install{*state, vm, state->view, ctx};
      auto fn = install.Materialize(info.Data().As<Uint32>()->Value());
      if (!fn.IsEmpty()) info.GetReturnValue().Set(fn);
    } catch (...) {
      if (!vm->IsExecutionTerminating())
        vm->ThrowException(Exception::Error(String::NewFromUtf8Literal(vm, "constructor installation failed")));
    }
  }

  Local<Context> Create(MicrotaskQueue* queue, Id realm, Local<Object> proxy) {
    auto& templates = state.templates;
    if (templates.size() != view.count) {
      templates.clear();
      templates.reserve(view.count);
      for (Id i = 0; i < view.count; ++i) {
        templates.emplace_back();
        if (view.interfaces[i].shape != Shape::Namespace)
          templates.back().Reset(vm, MakeTemplate(i));
      }
    }
    ctx = Context::New(vm, nullptr, templates[view.global].Get(vm)->InstanceTemplate(), proxy, {}, queue);
    if (ctx.IsEmpty()) return {};
    Context::Scope scope(ctx);
    // State and templates survive navigation. These identifiers belong to the Context.
    // Set the highest slot first to grow the embedder array only once.
    ctx->SetEmbedderData(state.ValueKey(), Undefined(vm));
    ctx->SetEmbedderData(state.RejectionKey(), Undefined(vm));
    ctx->SetEmbedderData(state.FrameKey(), Undefined(vm));
    if (!state.microtask_queue && queue) {
      queue->AddMicrotasksCompletedCallback(OnMicrotasksCompleted, &state);
      state.microtask_queue = queue;
    }
    ctx->SetEmbedderData(state.LoadKey(), Undefined(vm));
    ctx->SetEmbedderData(state.ResolverKey(), Undefined(vm));
    ctx->SetEmbedderData(state.ObserverKey(), Undefined(vm));
    ctx->SetEmbedderData(state.TimerKey(), Undefined(vm));
    ctx->SetEmbedderData(state.RealmKey() + 1, Integer::NewFromUnsigned(vm, state.generation + 1));
    ctx->SetEmbedderData(state.RealmKey(), Integer::NewFromUnsigned(vm, realm));
    for (Id i = 0; i < view.count; ++i) {
      const auto& row = view.interfaces[i];
      if (!templates[i].IsEmpty())
        ctx->SetEmbedderDataV2(State::kBrands + i, templates[i].Get(vm));
      auto flags = static_cast<Attr>(row.flags);
      auto name = Text(row.name);
      if (row.deferred) {
        if (!ctx->Global()->SetLazyDataProperty(ctx, name, Resolve,
                Integer::NewFromUnsigned(vm, i), flags).FromMaybe(false)) return {};
        continue;
      }
      Local<Object> object;
      if (row.shape == Shape::Namespace) {
        object = Object::New(vm);
        if (!InstallSite(i, Site::Interface, object)) return {};
      } else {
        object = Materialize(i);
        if (object.IsEmpty()) return {};
        if (row.shape == Shape::Prototype) continue;
      }
      if (!ctx->Global()->DefineOwnProperty(ctx, name, object, flags).FromMaybe(false)) return {};
    }
    // Publish only after bootstrap. Deep handlers must ignore installation itself.
    ctx->SetEmbedderData(State::kState, External::New(vm, &state, kExternalPointerTypeTagDefault));
    state.contexts.try_emplace(realm, vm, ctx);
    ++state.generation;
    return ctx;
  }
};
}  // namespace
bool State::EnsureBrand(v8::Local<v8::Context> ctx, Id type) {
  if (!ctx->GetEmbedderDataV2(kBrands + type)->IsFunctionTemplate()) return true;
  Installation installer{*this, vm, view, ctx};
  return !installer.Materialize(type).IsEmpty();
}

v8::Local<v8::Context> State::Install(v8::MicrotaskQueue* queue, Id realm, v8::Local<v8::Object> proxy) {
  v8::TryCatch catcher(vm);
  Installation installer{*this, vm, view};
  auto result = installer.Create(queue, realm, proxy);
  if (result.IsEmpty() && catcher.HasCaught()) {
    v8::String::Utf8Value message(vm, catcher.Exception());
    throw std::runtime_error(*message ? *message : "V8 template installation failed");
  }
  return result;
}
}  // namespace pyv8c::bridge
