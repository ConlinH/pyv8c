#include "bridge/service_inputs.h"
#include "bridge/effects.h"
#include <stdexcept>

namespace pyv8c::bridge {
namespace {
void TypeError(v8::Isolate* vm, const char* message) {
  vm->ThrowException(v8::Exception::TypeError(v8::String::NewFromUtf8(vm, message).ToLocalChecked()));
}
}  // namespace

bool ServiceInputs::Read(State& state, const Info& info) {
  auto* vm = state.vm;
  const auto ctx = vm->GetCurrentContext();
  // No Rust borrow may span a ToString or dictionary getter.
  for (Id i = 0; i < count_; ++i) {
    const auto& param = params_[std::min<size_t>(i, params_.size() - 1)];
    auto& arg = inputs_[i];
    auto value = info[i];
    if ((param.flags & Parameter::Optional) && value->IsUndefined()) continue;
    if ((param.flags & Parameter::Nullable) && value->IsNullOrUndefined()) {
      arg.tag = ServiceInput::Null;
      continue;
    }
    auto set_string = [&] {
      v8::Local<v8::String> text;
      if (!value->ToString(ctx).ToLocal(&text)) return false;
      auto& str = strings_[i].emplace(vm, text);
      if (!*str && text->Length()) return false;
      arg.tag = ServiceInput::Text;
      arg.data = *str;
      arg.size = static_cast<Id>(str.length());
      return true;
    };
    auto* conversion = &param;
    if (param.kind == Parameter::Union) {
      // Service unions contain a primitive and a dictionary, in that order.
      const auto* choices = state.view.parameters + param.reserved_field;
      conversion = value->IsObject() || value->IsNull() ? choices + 1 : choices;
    }
    switch (conversion->kind) {
      case Parameter::Node:
      case Parameter::NodeOrText: {
        const auto handle = value->IsObject() ? state.Unwrap(value.As<v8::Object>()) : 0;
        if (handle && bindings_is_node(state.session, handle) &&
            (conversion->reserved_field == absent ||
             bindings_is_native(state.session, handle, conversion->reserved_field))) {
          arg.tag = ServiceInput::Node;
          arg.payload = handle;
          break;
        }
        if (param.kind == Parameter::Node) {
          TypeError(vm, "Invalid node argument");
          return false;
        }
        if (!set_string()) return false;
        break;
      }
      case Parameter::ArrayIndexOrText: {
        // The index probe and fallback string conversion are separately observable.
        v8::Local<v8::Uint32> index;
        if (value->ToArrayIndex(ctx).ToLocal(&index)) {
          arg.tag = ServiceInput::Index;
          arg.payload = index->Value();
        } else if (vm->IsExecutionTerminating() || !set_string()) {
          return false;
        }
        break;
      }
      case Parameter::Index: {
        auto index = value->Uint32Value(ctx);
        if (index.IsNothing()) return false;
        arg.tag = ServiceInput::Index;
        arg.payload = index.FromJust();
        break;
      }
      case Parameter::Dictionary: {
        if (!value->IsObject() && !value->IsNullOrUndefined()) {
          if (conversion->flags & Parameter::Permissive) break;
          TypeError(vm, "Expected a dictionary");
          return false;
        }
        const auto options = value;
        const auto* fields = state.view.parameters + conversion->reserved_field;
        for (Id j = 0; j < (conversion->flags >> 16); ++j) {
          const auto& field = fields[j];
          value = v8::Undefined(vm);
          if (options->IsObject() && !options.As<v8::Object>()->Get(ctx, state.Text(field.name)).ToLocal(&value))
            return false;
          if (value->IsNull() && (field.flags & (Parameter::Nullable | Parameter::SkipNull))) continue;
          if (field.kind == Parameter::Boolean) {
            if (value->IsUndefined() && (field.flags & Parameter::Missing)) continue;
            arg.tag = ServiceInput::BooleanField;
            arg.payload = value->BooleanValue(vm);
          } else if (value->IsUndefined() && (field.flags & Parameter::Optional)) {
            continue;
          } else if (field.kind == Parameter::Text) {
            if (!set_string()) return false;
            arg.tag = ServiceInput::TextField;
          } else if (field.kind == Parameter::Native) {
            const auto handle = value->IsObject() ? state.Unwrap(value.As<v8::Object>()) : 0;
            if (!handle || !bindings_is_native(state.session, handle, field.reserved_field)) {
              TypeError(vm, "Invalid dictionary member type");
              return false;
            }
          } else {
            throw std::logic_error("Invalid service dictionary conversion");
          }
        }
        break;
      }
      case Parameter::NullToEmpty:
        if (value->IsNull()) value = v8::String::Empty(vm);
        [[fallthrough]];
      case Parameter::Text:
        if (!set_string()) return false;
        break;
      case Parameter::Boolean:
        arg.tag = ServiceInput::Boolean;
        arg.payload = value->BooleanValue(vm);
        break;
      default:
        throw std::logic_error("Invalid service conversion");
    }
  }
  return true;
}

v8::MaybeLocal<v8::Array> State::StringList(v8::Local<v8::Context> ctx, const ServiceReply& out) {
  if (out.kind != ServiceReply::Strings || !out.data || out.size < 2) return {};
  std::span units(out.data, out.size);
  auto read = [&] {
    const auto n = units[0] | (static_cast<Id>(units[1]) << 16);
    units = units.subspan(2);
    return n;
  };
  const auto count = read();
  if (count > units.size() / 2) return {};
  return v8::Array::New(ctx, count, [&]() -> v8::MaybeLocal<v8::Value> {
    if (units.size() < 2) {
      TypeError(vm, "Invalid string table");
      return {};
    }
    const auto n = read();
    if (n > units.size() || n > v8::String::kMaxLength) {
      TypeError(vm, "Invalid string length");
      return {};
    }
    auto key = v8::String::NewFromTwoByte(vm, units.data(), v8::NewStringType::kNormal, static_cast<int>(n));
    units = units.subspan(n);
    return key;
  });
}

void State::Service(Id index, const Info& info) {
  auto ctx = vm->GetCurrentContext();
  const auto& slot = view.slots[index];
  const auto base = kBrands + view.count;
  const bool global = GlobalReceiver(slot, info.This(), ctx);
  auto id = Unwrap(info.This());
  if (!info.IsConstructCall() && !bindings_receiver(session, index, id, global))
    return TypeError(vm, "Illegal invocation");
  const auto supplied = static_cast<Id>(info.Length());
  if (supplied < slot.required) return TypeError(vm, "Missing required argument");

  // Rust marks only immutable getters. Check the receiver before probing
  // its own Realm-local value, even for a borrowed accessor.
  v8::Local<v8::Private> key;
  if (slot.cache == absent) {
    key = v8::Private::ForApi(vm, Text(slot.member));
    v8::Local<v8::Value> cached;
    if (!info.This()->GetPrivate(ctx, key).ToLocal(&cached)) return;
    if (!cached->IsUndefined()) return info.GetReturnValue().Set(cached);
  }
  ServiceInputs input({view.parameters + slot.first, slot.count}, supplied);
  if (!input.Read(*this, info)) return;
  auto args = input.values();
  if (info.IsConstructCall() && slot.cache) {
    auto doc = ctx->GetEmbedderData(base);
    if (!doc->IsObject()) return TypeError(vm, "Missing document");
    id = Unwrap(doc.As<v8::Object>());
  } else if (global && slot.cache && slot.cache != absent) {
    id = ctx->GetEmbedderData(base + slot.cache)->IsObject();
  }
  ServiceReply out{};
  Id caller = 0;
  if (slot.access != Slot::Ordinary && supplied) {
    auto incumbent = vm->GetIncumbentContext();
    caller = RealmId(incumbent.IsEmpty() ? vm->GetCurrentContext() : incumbent);
  }
  if (!bindings_service(session, index, id, global ? RealmId(ctx) : 0, caller, args.data(), args.size(), &out))
    throw std::runtime_error("Service failed");
  // Consume all borrowed output, including links, before a nested script
  // can mutate the backing storage or detach the current Realm.
  ReturnService(info, out, ctx);
  if (out.external_changed) AccountExternal(bindings_external_bytes(session));
  if (out.reactions && !vm->IsExecutionTerminating()) DrainReactions(ctx);
  if (!key.IsEmpty() && !vm->IsExecutionTerminating()) {
    auto value = info.GetReturnValue().Get();
    if (!value->IsUndefined() && !info.This()->SetPrivate(ctx, key, value).FromMaybe(false)) return;
  }
  if (out.pending && !vm->IsExecutionTerminating()) {
    auto result = RunLoad(RealmId(ctx), true);
    if (result.status == Result::Exception) throw std::runtime_error(result.text);
  }
}

void State::ReturnService(const Info& info, const ServiceReply& out, v8::Local<v8::Context> ctx) {
  const auto base = kBrands + view.count;
  if (out.kind == ServiceReply::Bind) Bind(info.This(), out.handle, out.brand);
  if (out.kind != ServiceReply::Object && !LinkObjects(ctx, info.This(), out)) return;
  auto result = info.GetReturnValue();
  switch (out.kind) {
    case ServiceReply::Undefined:
      return;
    case ServiceReply::Null:
      return result.SetNull();
    case ServiceReply::Boolean:
      return result.Set(out.number != 0);
    case ServiceReply::Number:
      return result.Set(out.number);
    case ServiceReply::String: {
      v8::Local<v8::String> text;
      if (!v8::String::NewFromTwoByte(vm, out.data, v8::NewStringType::kNormal, static_cast<int>(out.size))
               .ToLocal(&text))
        return;
      return result.Set(text);
    }
    case ServiceReply::Strings: {
      v8::Local<v8::Array> value;
      v8::Local<v8::Context> realm;
      if (!info.This()->GetCreationContext().ToLocal(&realm)) return;
      if (StringList(realm, out).ToLocal(&value) &&
          value->SetIntegrityLevel(realm, v8::IntegrityLevel::kFrozen).FromMaybe(false))
        result.Set(value);
      return;
    }
    case ServiceReply::Window:
    case ServiceReply::Document: {
      auto realm = FindContext(static_cast<Id>(out.handle));
      if (realm.IsEmpty()) return result.SetNull();
      if (out.kind == ServiceReply::Window) return result.Set(realm->Global());
      return result.Set(realm->GetEmbedderData(base));
    }
    case ServiceReply::Singleton: {
      const int key = base + static_cast<int>(out.number);
      if (out.handle) {
        auto obj = Wrap(ctx, out.brand, out.handle);
        if (obj.IsEmpty()) return;
        ctx->SetEmbedderData(key, obj);
      }
      auto value = ctx->GetEmbedderData(key);
      if (!value->IsObject()) {
        vm->ThrowException(
            v8::Exception::Error(v8::String::NewFromUtf8Literal(vm, "Service is not mounted")));
        return;
      }
      return result.Set(value);
    }
    case ServiceReply::Bind:
      return;
    case ServiceReply::Throw: {
      auto exception = Wrap(vm->GetCurrentContext(), out.brand, out.handle);
      if (!exception.IsEmpty()) vm->ThrowException(exception);
      return;
    }
    case ServiceReply::Object: {
      auto obj = WrapService(ctx, info.This(), out);
      if (!obj.IsEmpty()) result.Set(obj);
      return;
    }
    case ServiceReply::Construct: {
      auto obj = ConstructRegistered(ctx, out.handle, out.brand);
      if (!obj.IsEmpty()) result.Set(obj);
      return;
    }
  }
}
}  // namespace pyv8c::bridge

namespace pyv8c {
void Bindings::Environment(std::string_view json, const void* profile) {
  if (!bridge::bindings_environment(state_->session, json.data(), json.size(), profile))
    throw std::invalid_argument("Invalid environment");
}
void Bindings::Mount(v8::Local<v8::Context> ctx, std::string_view snapshot) {
  state_->Mount(ctx, snapshot);
}
}  // namespace pyv8c

namespace pyv8c::bridge {
void State::Mount(v8::Local<v8::Context> ctx, std::string_view snapshot) {
  ServiceReply out{};
  const auto global = GlobalId(*this, ctx);
  const auto id = RealmId(ctx);
  if (!bindings_mount(session, id, global, snapshot.data(), snapshot.size(), &out))
    throw std::invalid_argument("Invalid document snapshot");
  if (auto token = bindings_origin_token(session, id))
    ctx->SetSecurityToken(v8::Integer::NewFromUnsigned(vm, token));
  auto doc = Wrap(ctx, out.brand, out.handle);
  if (doc.IsEmpty() || !LinkObjects(ctx, doc, out)) throw std::runtime_error("Document creation failed");
  ctx->SetEmbedderData(kBrands + view.count, doc);
}
}  // namespace pyv8c::bridge
