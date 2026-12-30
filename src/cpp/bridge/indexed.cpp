#include "bridge/state.h"
#include <type_traits>

namespace pyv8c::bridge {
namespace {
using namespace v8;
using Probe = TraceProperty;
using Policy = PropertyPolicy;
static_assert(static_cast<int>(ReadOnly) == Policy::ReadOnly && static_cast<int>(DontEnum) == Policy::DontEnum &&
              static_cast<int>(DontDelete) == Policy::DontDelete);

}  // namespace
State* Owner(Local<Object> holder, Local<Context>& ctx) {
  if (!holder->GetCreationContext().ToLocal(&ctx) ||
      ctx->GetNumberOfEmbedderDataFields() <= State::kState)
    return nullptr;
  auto data = ctx->GetEmbedderData(State::kState);
  if (!data->IsExternal()) return nullptr;  // installation not yet complete
  return static_cast<State*>(data.As<External>()->Value(kExternalPointerTypeTagDefault));
}

Local<Object> Descriptor(Isolate* vm, Local<Value> value, Id flags) {
  Local<Name> names[] = {String::NewFromUtf8Literal(vm, "value"), String::NewFromUtf8Literal(vm, "writable"),
                         String::NewFromUtf8Literal(vm, "enumerable"), String::NewFromUtf8Literal(vm, "configurable")};
  Local<Value> values[] = {value, Boolean::New(vm, !(flags & Policy::ReadOnly)),
                           Boolean::New(vm, !(flags & Policy::DontEnum)), Boolean::New(vm, !(flags & Policy::DontDelete))};
  return Object::New(vm, Null(vm), names, values, std::size(names));
}

namespace {
bool Thrown(State& state, Local<Context> ctx, const ServiceReply& reply) {
  if (reply.kind != ServiceReply::Throw) return false;
  auto error = state.Wrap(ctx, reply.brand, reply.handle);
  if (!error.IsEmpty()) state.vm->ThrowException(error);
  return true;
}

bool WriteNamed(State& state, Local<Context> ctx, Local<Object> holder, Local<Name> key,
                Local<Value> value) {
  // The supported-name probe has returned. Conversion can now reenter the
  // engine without keeping a Rust borrow, a borrowed result or a graph edge.
  auto* vm = state.vm;
  const bool remove = value.IsEmpty();
  const bool null = !remove && value->IsNull();
  Local<String> text = String::Empty(vm);
  if (!remove && !null && !value->ToString(vm->GetCurrentContext()).ToLocal(&text)) return false;
  String::Value name(vm, key), converted(vm, text);
  ServiceInput input{remove ? ServiceInput::Missing : null ? ServiceInput::Null : ServiceInput::Text,
                     static_cast<Id>(converted.length()), 0, *converted};
  ServiceReply reply{};
  if (!*name || (!*converted && text->Length()) ||
      !bindings_set_named(state.session, state.Unwrap(holder), *name, name.length(), &input, &reply)) {
    if (!vm->IsExecutionTerminating())
      vm->ThrowException(Exception::Error(String::NewFromUtf8Literal(vm, "Native property write failed")));
    return false;
  }
  return !Thrown(state, ctx, reply) && state.LinkObjects(ctx, holder, reply);
}

// V8 only accepts one handler per key type. Resolve the virtual property once,
// then let the optional observer preview the same result. Ordinary properties
// always fall through to the engine, including when a trace is active.
template <class Key>
struct Handlers {
  static constexpr bool named = std::is_same_v<Key, Local<Name>>;

  static Local<String> AsString(Local<Context> ctx, Key key) {
    if constexpr (named) {
      return key.template As<String>();  // kOnlyInterceptStrings
    } else {
      Local<String> result;
      if (!Integer::NewFromUnsigned(Isolate::GetCurrent(), key)->ToString(ctx).ToLocal(&result)) return {};
      return result;
    }
  }

  static bool Lookup(State& state, Local<Context> ctx, Local<Object> holder, Id brand, Id flags, Key key,
                     bool read, ServiceReply& reply) {
    if (!flags) return false;
    if constexpr (!named) {
      if (brand == state.view.global && std::string_view(state.view.strings + state.view.interfaces[brand].name) == "Window") {
        Id target = bindings_child(state.session, state.RealmId(ctx), key);
        if (!target) return false;
        if (read) {
          reply.kind = ServiceReply::Window;
          reply.handle = target;
        }
        return true;
      }
    }
    // A named-properties prototype has no instance fields. Use the owning
    // context's mounted document, never the caller's global or JS accessors.
    Local<Object> owner = holder;
    if (state.view.interfaces[brand].shape == Shape::Prototype) {
      if (ctx->GetSecurityToken() != state.vm->GetCurrentContext()->GetSecurityToken()) return false;
      auto doc = ctx->GetEmbedderData(State::kBrands + state.view.count);
      if (!doc->IsObject()) return false;
      owner = doc.As<Object>();
    }
    const auto id = state.Unwrap(owner);
    if (!id) return false;
    if constexpr (named) {
      if ((flags & Policy::CheckOwn) && holder->HasRealNamedProperty(ctx, key).FromMaybe(true)) return false;
      if ((flags & Policy::CheckPrototype) &&
          holder->GetRealNamedPropertyAttributesInPrototypeChain(ctx, key).IsJust())
        return false;
      if (flags & Policy::AllKeys) return true;
      String::Value name(state.vm, key);
      return *name && bindings_named(state.session, id, *name, name.length(), read, &reply);
    } else {
      return (flags & Policy::AllKeys) || bindings_index(state.session, id, key, read, &reply);
    }
  }

  template <Probe::Kind kind, typename T>
  static Intercepted Dispatch(Key key, const PropertyCallbackInfo<T>& info, Local<Value> preview = {},
                              bool accessor = false) try {
    auto* vm = info.GetIsolate();
    if (vm->IsExecutionTerminating()) return Intercepted::kNo;
    Local<Context> ctx;
    const auto holder = info.Holder();
    auto* state = Owner(holder, ctx);
    if (!state) return Intercepted::kNo;
    const auto brand = info.Data().template As<Uint32>()->Value();
    const auto& row = state->view.interfaces[brand];
    const Id flags = (named ? row.named : row.indexed).actions[kind];
    constexpr bool read = kind == Probe::Get || kind == Probe::Descriptor;
    ServiceReply reply{};
    bool handled = Lookup(*state, ctx, holder, brand, flags, key, read, reply);
    if (handled && Thrown(*state, ctx, reply)) return Intercepted::kYes;
    if constexpr (read) {
      if (handled) {
        Local<Value> value;
        if (reply.kind == ServiceReply::Window) {
          auto realm = state->FindContext(static_cast<Id>(reply.handle));
          if (realm.IsEmpty()) return Intercepted::kNo;
          value = realm->Global();
        } else if (reply.kind == ServiceReply::Object) {
          value = state->WrapService(ctx, holder, reply);
        } else if (reply.kind == ServiceReply::String) {
          Local<String> text;
          if (!String::NewFromTwoByte(vm, reply.data, NewStringType::kNormal, static_cast<int>(reply.size))
                   .ToLocal(&text) || !state->LinkObjects(ctx, holder, reply))
            return Intercepted::kYes;
          value = text;
        } else {
          return Intercepted::kNo;
        }
        if (value.IsEmpty()) return Intercepted::kYes;
        if constexpr (kind == Probe::Descriptor) {
          info.GetReturnValue().Set(Descriptor(vm, value, flags));
          preview = True(vm);
        } else {
          info.GetReturnValue().Set(value);
          preview = value;
        }
      }
    } else if constexpr (kind == Probe::Has) {
      if (handled) {
        info.GetReturnValue().Set(flags & (Policy::ReadOnly | Policy::DontEnum | Policy::DontDelete));
        preview = True(vm);
      }
    } else if constexpr (kind == Probe::Set || kind == Probe::Define || kind == Probe::Delete) {
      // A mutable property bag can define a new data property. An accessor
      // descriptor is intercepted without invoking its getter or setter.
      if constexpr (kind == Probe::Define) {
        if (handled && (flags & Policy::AllKeys) && !(flags & Policy::ReadOnly)) {
          if (accessor && info.ShouldThrowOnError()) {
            vm->ThrowException(Exception::TypeError(String::NewFromUtf8Literal(vm, "Accessor not supported")));
            return Intercepted::kYes;
          }
          if (!accessor && preview.IsEmpty()) preview = Undefined(vm);
        }
      }
      const bool mutate = kind == Probe::Delete ? (flags & Policy::AllKeys) : !preview.IsEmpty();
      if (handled && mutate && !(flags & Policy::ReadOnly)) {
        auto name = AsString(ctx, key);
        if (name.IsEmpty() || !WriteNamed(*state, ctx, holder, name, preview))
          return Intercepted::kYes;
      }
    }
    if (state->trace_limit && !state->probing && state->trace_probes &&
        (state->trace_probes[brand] & (1u << kind)))
      state->ProbeProperty(ctx, holder, brand, kind, AsString(ctx, key), preview, handled);
    if (!handled) return Intercepted::kNo;
    if constexpr (kind == Probe::Set || kind == Probe::Define || kind == Probe::Delete) {
      if ((flags & Policy::ThrowStrict) && info.ShouldThrowOnError()) {
        vm->ThrowException(Exception::TypeError(String::NewFromUtf8Literal(vm, "Read-only collection property")));
      } else {
        info.GetReturnValue().Set((flags & Policy::SilentSuccess) != 0);
      }
    }
    return Intercepted::kYes;
  } catch (...) {
    auto* vm = info.GetIsolate();
    if (!vm->IsExecutionTerminating())
      vm->ThrowException(Exception::Error(String::NewFromUtf8Literal(vm, "Native property lookup failed")));
    return Intercepted::kYes;
  }

  static Intercepted Get(Key k, const PropertyCallbackInfo<Value>& info) {
    return Dispatch<Probe::Get>(k, info);
  }
  static Intercepted Set(Key k, Local<Value> value, const PropertyCallbackInfo<Boolean>& info) {
    return Dispatch<Probe::Set>(k, info, value);
  }
  static Intercepted Has(Key k, const PropertyCallbackInfo<Integer>& info) {
    return Dispatch<Probe::Has>(k, info);
  }
  static Intercepted Describe(Key k, const PropertyCallbackInfo<Value>& info) {
    return Dispatch<Probe::Descriptor>(k, info);
  }
  static Intercepted Delete(Key k, const PropertyCallbackInfo<Boolean>& info) {
    return Dispatch<Probe::Delete>(k, info);
  }
  static Intercepted Define(Key k, const PropertyDescriptor& desc, const PropertyCallbackInfo<Boolean>& info) {
    return Dispatch<Probe::Define>(k, info, desc.has_value() ? desc.value() : Local<Value>{},
                                   desc.has_get() || desc.has_set());
  }

  static void Keys(const PropertyCallbackInfo<Array>& info) {
    Local<Context> ctx;
    auto* state = Owner(info.Holder(), ctx);
    if (!state) return;
    ServiceReply reply{};
    if (!named && info.Data().template As<Uint32>()->Value() == state->view.global &&
        std::string_view(state->view.strings + state->view.interfaces[state->view.global].name) == "Window") {
      reply.kind = ServiceReply::Number;
      reply.number = bindings_child(state->session, state->RealmId(ctx), absent);
    } else {
      const auto id = state->Unwrap(info.Holder());
      if (!id || !bindings_keys(state->session, id, named, &reply) || Thrown(*state, ctx, reply)) return;
    }
    if constexpr (named) {
      // OwnKeys includes the raw supported names even when descriptor lookup
      // hides names present on the prototype. V8 handles expando deduplication.
      Local<Array> names;
      if (state->StringList(ctx, reply).ToLocal(&names)) info.GetReturnValue().Set(names);
    } else if (reply.kind == ServiceReply::Number) {
      Local<Array> indices;
      uint32_t next = 0;
      if (Array::New(ctx, static_cast<size_t>(reply.number), [&]() -> MaybeLocal<Value> {
            return Integer::NewFromUnsigned(state->vm, next++);
          }).ToLocal(&indices))
        info.GetReturnValue().Set(indices);
    }
  }
};
}  // namespace

// Borrowed global accessors and methods use the receiver's Realm. A global
// proxy must belong to this session and have the caller's Rust-issued token.
bool State::GlobalReceiver(const Slot& slot, v8::Local<v8::Object> receiver,
                           v8::Local<v8::Context>& ctx) const {
  if (receiver == ctx->Global()) return true;
  if (slot.owner != view.global) return false;
  v8::Local<v8::Context> target;
  if (Owner(receiver, target) != this || receiver != target->Global() ||
      (slot.access != Slot::CrossOrigin && ctx->GetSecurityToken() != target->GetSecurityToken())) return false;
  ctx = target;
  return true;
}

void State::AttachProperties(v8::Local<v8::ObjectTemplate> target, Id brand) {
  using N = Handlers<v8::Local<v8::Name>>;
  using I = Handlers<uint32_t>;
  const auto& row = view.interfaces[brand];
  const bool enumerate = row.shape != Shape::Prototype;
  const bool trace = trace_probes && trace_probes[brand];
  auto data = v8::Integer::NewFromUnsigned(vm, brand);
  if (row.named || trace) {
    using Flags = v8::PropertyHandlerFlags;
    auto flags = static_cast<int>(Flags::kOnlyInterceptStrings);
    if (row.named_non_masking) flags |= static_cast<int>(Flags::kNonMasking);
    // With no query hook V8 uses the getter for existence checks. Keep
    // observing queries on trace-only templates with no property policy.
    auto query = row.named && !row.named.actions[Probe::Has] ? nullptr : N::Has;
    target->SetHandler(v8::NamedPropertyHandlerConfiguration(
        N::Get, N::Set, query, N::Delete, enumerate && row.named ? N::Keys : nullptr, N::Define, N::Describe, data,
        static_cast<Flags>(flags)));
  }
  target->SetHandler(v8::IndexedPropertyHandlerConfiguration(
      I::Get, I::Set, I::Has, I::Delete, enumerate && row.indexed ? I::Keys : nullptr, I::Define, I::Describe, data));
}
}  // namespace pyv8c::bridge
