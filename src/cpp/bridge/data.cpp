#include "bridge/data.h"
#include "bridge/clone.h"
#include "bridge/effects.h"
#include "bridge/observers.h"
#include "bridge/collections.h"
#include <cstring>
#include <stdexcept>

namespace pyv8c::bridge {
using namespace v8;
namespace {
Local<Value> Strings(Isolate* vm, const DataReply& out) {
  LocalVector<Value> values(vm);
  values.reserve(out.size);
  for (auto item : std::span(static_cast<const Slice*>(out.data), out.size)) {
    Local<String> str;
    if (!String::NewFromUtf8(vm, item.size ? item.data : "", NewStringType::kNormal,
                             static_cast<int>(item.size)).ToLocal(&str)) return {};
    values.push_back(str);
  }
  return Array::New(vm, values.data(), values.size());
}

Local<Object> WriteResult(State& state, const DataResult& out) {
  auto* vm = state.vm;
  auto target = out.destination;
  if (target.IsEmpty() || !out.fields) throw std::logic_error("Missing write-back target");
  if (out.size > target->ByteLength()) throw std::logic_error("Encoding exceeded destination");
  if (out.size) {
    auto* start = static_cast<std::uint8_t*>(target->Buffer()->Data()) + target->ByteOffset();
    std::memcpy(start, out.data, out.size);
  }
  Local<Name> keys[]{state.Text(out.fields[0].name), state.Text(out.fields[1].name)};
  Local<Value> values[]{Number::New(vm, out.number), Number::New(vm, static_cast<double>(out.size))};
  return Object::New(vm, Object::New(vm)->GetPrototype(), keys, values, 2);
}
}  // namespace

ObjectBatch::~ObjectBatch() {
  if (owned_) for (const auto& item : pending_) bindings_release(state_.session, item.handle);
}
Local<Array> ObjectBatch::Wrap(Local<Context> ctx) {
  LocalVector<Value> values(state_.vm);
  values.reserve(pending_.size());
  while (!pending_.empty()) {
    const auto item = pending_.front();
    auto wrapped = state_.Wrap(ctx, item.brand, item.handle);
    pending_ = pending_.subspan(1);  // State::Wrap also consumes the ID on failure.
    if (wrapped.IsEmpty() || (owned_ && !RetainRelated(state_, wrapped, item.handle))) return {};
    values.push_back(wrapped);
  }
  return Array::New(state_.vm, values.data(), values.size());
}

Local<Value> DataValue(Isolate* vm, const DataReply& out) {
  if (out.kind == DataReply::Text || out.kind == DataReply::Json) {
    if (!out.size) return String::Empty(vm);
    Local<String> text;
    if (out.size > String::kMaxLength ||
        !String::NewFromTwoByte(vm, static_cast<const std::uint16_t*>(out.data), NewStringType::kNormal,
                                static_cast<int>(out.size)).ToLocal(&text)) return {};
    return text;
  }
  auto buffer = ArrayBuffer::New(vm, out.size);
  if (out.size) std::memcpy(buffer->Data(), out.data, out.size);
  if (out.kind == DataReply::Buffer) return buffer;
  switch (out.brand) {
    case 1: return Uint8ClampedArray::New(buffer, 0, out.size);
    case 2: return out.size % 4 == 0 ? Local<Value>(Float32Array::New(buffer, 0, out.size / 4)) : Local<Value>();
    case 3: return out.size % 8 == 0 ? Local<Value>(Float64Array::New(buffer, 0, out.size / 8)) : Local<Value>();
    default: return Uint8Array::New(buffer, 0, out.size);
  }
}

static void InvokeData(State& state, Id index, const Info& info) {
  auto* vm = state.vm;
  auto ctx = vm->GetCurrentContext();
  const auto& slot = state.view.slots[index];
  const bool global = state.GlobalReceiver(slot, info.This(), ctx);
  if (!info.IsConstructCall() && !bindings_receiver(state.session, index, state.Unwrap(info.This()), global)) {
    vm->ThrowException(Exception::TypeError(String::NewFromUtf8Literal(vm, "Illegal invocation")));
    return;
  }
  if (static_cast<Id>(info.Length()) < slot.required) {
    vm->ThrowException(Exception::TypeError(String::NewFromUtf8Literal(vm, "Missing argument")));
    return;
  }
  DataResult out;
  if (!ReadData(state, index, state.RealmId(ctx), info, out)) return;
  ServiceReply links{};
  if (bindings_drain_links(state.session, &links) && links.link_count &&
      !state.LinkObjects(ctx, info.This(), links)) return;
  auto result = info.GetReturnValue();
  switch (out.kind) {
    case DataReply::Observable:
      return ReturnObservableArray(state, info, index, out);
    case DataReply::Undefined:
      if (out.related) RetainRelated(state, info.This(), out.related);
      return;
    case DataReply::Null: return result.SetNull();
    case DataReply::Boolean: return result.Set(out.handle != 0);
    case DataReply::Number: return result.Set(out.number);
    case DataReply::Date: {
      Local<Value> date;
      if (Date::New(ctx, out.number).ToLocal(&date)) result.Set(date);
      return;
    }
    case DataReply::Actions:
      ApplyActions(state, out, false);
      return;
    case DataReply::Deadline: throw std::logic_error("Unexpected timer result");
    case DataReply::EffectTask: throw std::logic_error("Unexpected effect task result");
    case DataReply::RejectionTask: throw std::logic_error("Unexpected rejection task result");
    case DataReply::ExternalBytes:
      state.AccountExternal(out.size);
      if (out.related) RetainRelated(state, info.This(), out.related);
      return;
    case DataReply::Retained:
      if (info.This()->InternalFieldCount() > 1)
        return result.Set(info.This()->GetInternalField(1).As<Value>());
      return;
    case DataReply::Record: {
      auto obj = Object::New(vm);
      for (const auto& field : std::span(static_cast<const DataField*>(out.data), out.size)) {
        Local<String> key;
        if (!String::NewFromUtf8(vm, field.size ? field.name : "", NewStringType::kInternalized,
                                 static_cast<int>(field.size)).ToLocal(&key)) return;
        Local<Value> value;
        switch (field.kind) {
          case 0: value = Number::New(vm, field.number); break;
          case 1: value = Boolean::New(vm, field.handle != 0); break;
          case 2:
            value = state.Wrap(ctx, field.brand, field.handle);
            if (value.IsEmpty()) return;
            break;
          case 3: {
            const auto* ptr = reinterpret_cast<const char*>(static_cast<std::uintptr_t>(field.handle));
            const auto len = static_cast<std::size_t>(field.brand);
            if (len && !ptr) return;
            Local<String> text;
            if (!String::NewFromUtf8(vm, len ? ptr : "", NewStringType::kNormal,
                                     static_cast<int>(len)).ToLocal(&text)) return;
            value = text;
            break;
          }
          case 4: {
            const auto* ptr = reinterpret_cast<const std::uint8_t*>(static_cast<std::uintptr_t>(field.handle));
            const auto len = static_cast<std::size_t>(field.brand);
            if (len && !ptr) return;
            auto buffer = ArrayBuffer::New(vm, len);
            if (len) std::memcpy(buffer->Data(), ptr, len);
            value = Uint8Array::New(buffer, 0, len);
            break;
          }
          case 5: {
            const auto* ptr = reinterpret_cast<const char*>(static_cast<std::uintptr_t>(field.handle));
            const auto len = static_cast<std::size_t>(field.brand);
            if (len && !ptr) return;
            Local<String> text;
            if (!String::NewFromUtf8(vm, len ? ptr : "", NewStringType::kNormal,
                                     static_cast<int>(len)).ToLocal(&text)) return;
            if (!JSON::Parse(ctx, text).ToLocal(&value)) return;
            break;
          }
          default: throw std::logic_error("Invalid data record field kind");
        }
        if (!obj->CreateDataProperty(ctx, key, value).FromMaybe(false)) return;
      }
      return result.Set(obj);
    }
    case DataReply::BindView:
    case DataReply::ObjectView: {
      Local<Value> view;
      if (out.storage) {
        auto buffer = ArrayBuffer::New(vm, out.size);
        if (out.size) std::memcpy(buffer->Data(), out.data, out.size);
        view = out.related == 1 ? Local<Value>(Uint8ClampedArray::New(buffer, 0, out.size))
                                : Local<Value>(Uint8Array::New(buffer, 0, out.size));
      } else if (!out.view.IsEmpty()) {
        view = out.view;
      }
      if (out.kind == DataReply::BindView) {
        state.Bind(info.This(), out.handle, slot.owner);
        if (!view.IsEmpty() && info.This()->InternalFieldCount() > 1)
          info.This()->SetInternalField(1, view);
        return;
      }
      auto obj = state.Wrap(ctx, out.brand, out.handle);
      if (obj.IsEmpty()) return;
      if (!view.IsEmpty() && obj->InternalFieldCount() > 1) obj->SetInternalField(1, view);
      return result.Set(obj);
    }
    case DataReply::RejectReason: {
      auto reason = RetainedValue(state, out.handle);
      if (!reason.IsEmpty()) state.ReturnPromise(info, reason, true);
      return;
    }
    case DataReply::Encoded: return result.Set(WriteResult(state, out));
    case DataReply::WriteView: {
      auto target = out.view;
      if (target.IsEmpty() || out.size > target->ByteLength())
        throw std::logic_error("WriteView exceeded destination");
      if (out.size) {
        auto* start = static_cast<std::uint8_t*>(target->Buffer()->Data()) + target->ByteOffset();
        std::memcpy(start, out.data, out.size);
      }
      return result.Set(target);
    }
    case DataReply::Objects: {
      auto arr = ObjectBatch(state, out).Wrap(ctx);
      if (!arr.IsEmpty()) result.Set(arr);
      return;
    }
    case DataReply::FrozenNumbers: {
      LocalVector<Value> values(vm);
      values.reserve(out.size);
      for (double n : std::span(static_cast<const double*>(out.data), out.size)) {
        values.push_back(Number::New(vm, n));
      }
      auto arr = Array::New(vm, values.data(), values.size());
      if (!arr->SetIntegrityLevel(ctx, IntegrityLevel::kFrozen).FromMaybe(false)) return;
      return result.Set(arr);
    }
    case DataReply::FrozenObjects: {
      auto cache = Private::ForApi(vm, state.Text(slot.member));
      Local<Value> existing;
      if (!info.This()->GetPrivate(ctx, cache).ToLocal(&existing)) return;
      if (existing->IsArray()) {
        result.Set(existing);
        return;
      }
      auto arr = ObjectBatch(state, out).Wrap(ctx);
      if (arr.IsEmpty()) return;
      if (!arr->SetIntegrityLevel(ctx, IntegrityLevel::kFrozen).FromMaybe(false)) return;
      if (!info.This()->SetPrivate(ctx, cache, arr).FromMaybe(false)) return;
      return result.Set(arr);
    }
    case DataReply::ScheduleCallback: {
      auto key = state.FrameKey();
      auto existing = ctx->GetEmbedderData(key);
      auto table = existing->IsMap() ? existing.As<Map>() : Map::New(vm);
      auto id = Integer::NewFromUnsigned(vm, static_cast<Id>(out.handle));
      if (!existing->IsMap()) ctx->SetEmbedderData(key, table);
      if (table->Set(ctx, id, out.callback).IsEmpty()) {
        bindings_discard_frame_callback(state.session, state.RealmId(ctx), static_cast<Id>(out.handle));
        return;
      }
      return result.Set(static_cast<int32_t>(out.handle));
    }
    case DataReply::CancelCallback: {
      if (out.handle != 0) {
        auto existing = ctx->GetEmbedderData(state.FrameKey());
        if (existing->IsMap()) {
          auto id = Integer::NewFromUnsigned(vm, static_cast<Id>(out.handle));
          existing.As<Map>()->Delete(ctx, id).FromMaybe(false);
        }
      }
      return;
    }
    case DataReply::Items: {
      LocalVector<Value> values(vm);
      values.reserve(out.size);
      for (auto item : std::span(static_cast<const DataItem*>(out.data), out.size)) {
        if (item.object.handle) {
          auto wrapped = state.Wrap(ctx, item.object.brand, item.object.handle);
          if (wrapped.IsEmpty()) return;
          values.push_back(wrapped);
        } else {
          Local<String> str;
          if (!String::NewFromUtf8(vm, item.text.size ? item.text.data : "", NewStringType::kNormal,
                                   static_cast<int>(item.text.size)).ToLocal(&str)) return;
          values.push_back(str);
        }
      }
      return result.Set(Array::New(vm, values.data(), values.size()));
    }
    case DataReply::Serialized:
    case DataReply::Json:
    case DataReply::Text:
    case DataReply::Buffer:
    case DataReply::Bytes:
    case DataReply::Strings: {
      // Tokens are allocated by the Rust object owner. Keep only the most
      // recent JS representation on this wrapper; do not root it globally.
      Local<Private> cache;
      if (out.related) {
        cache = Private::ForApi(vm, state.Text(slot.member));
        Local<Value> entry;
        if (!info.This()->GetPrivate(ctx, cache).ToLocal(&entry)) return;
        if (entry->IsArray()) {
          auto pair = entry.As<Array>();
          Local<Value> tag, previous;
          if (!pair->Get(ctx, 0).ToLocal(&tag)) return;
          if (tag.As<BigInt>()->Uint64Value() == out.related) {
            if (pair->Get(ctx, 1).ToLocal(&previous)) result.Set(previous);
            return;
          }
        }
      }
      Local<Value> value;
      if (out.kind == DataReply::Serialized) {
        if (!CloneDecode(state, ctx, {static_cast<const std::uint8_t*>(out.data), out.size}).ToLocal(&value))
          return;
      } else {
        value = out.kind == DataReply::Strings ? Strings(vm, out) : DataValue(vm, out);
      }
      if (value.IsEmpty()) {
        if (!vm->IsExecutionTerminating())
          vm->ThrowException(Exception::RangeError(String::NewFromUtf8Literal(vm, "Result is too large")));
        return;
      }
      if (out.kind == DataReply::Json) {
        Local<Value> parsed;
        if (!JSON::Parse(ctx, value.As<String>()).ToLocal(&parsed)) return;
        value = parsed;
      }
      if (out.related) {
        Local<Value> pair[]{BigInt::NewFromUnsigned(vm, out.related), value};
        if (!info.This()->SetPrivate(ctx, cache, Array::New(vm, pair, 2)).FromMaybe(false)) return;
      }
      result.Set(value);
      return;
    }
    case DataReply::Bind:
      state.Bind(info.This(), out.handle, slot.owner);
      if (!out.callback.IsEmpty() &&
          !info.This()->SetPrivate(ctx, ObserverCallbackKey(vm), out.callback).FromMaybe(false))
        return;
      if (out.related) RetainRelated(state, info.This(), out.handle);
      return;
    case DataReply::Object:
    case DataReply::SameObject:
    case DataReply::Throw: {
      auto realm = ctx;
      if (out.kind == DataReply::SameObject && !info.This()->GetCreationContext().ToLocal(&realm)) return;
      auto value = state.Wrap(realm, out.brand, out.handle);
      if (value.IsEmpty()) return;
      if (out.related && !RetainRelated(state, value, out.handle)) return;
      if (out.kind == DataReply::Throw) {
        vm->ThrowException(value);
        return;
      }
      if (out.kind == DataReply::SameObject) {
        auto key = Private::ForApi(vm, state.Text(slot.member));
        if (slot.returns_promise) {
          // SameObject applies to the JS result. Publish the resolver's promise
          // before resolution, which may re-enter via a user-defined then getter.
          Context::Scope scope(realm);
          Local<Value> existing;
          if (!info.This()->GetPrivate(realm, key).ToLocal(&existing)) return;
          if (existing->IsPromise()) return result.Set(existing);
          Local<Promise::Resolver> resolver;
          if (!Promise::Resolver::New(realm).ToLocal(&resolver)) return;
          auto promise = resolver->GetPromise();
          if (!info.This()->SetPrivate(realm, key, promise).FromMaybe(false)) return;
          if (resolver->Resolve(realm, value).FromMaybe(false)) result.Set(promise);
          return;
        }
        if (!info.This()->SetPrivate(ctx, key, value).FromMaybe(false)) return;
      }
      return result.Set(value);
    }
    case DataReply::TypeError:
    case DataReply::RangeError: {
      Local<String> message;
      if (String::NewFromUtf8(vm, static_cast<const char*>(out.data), NewStringType::kNormal,
                              static_cast<int>(out.size)).ToLocal(&message))
        vm->ThrowException(out.kind == DataReply::TypeError ? Exception::TypeError(message)
                                                           : Exception::RangeError(message));
      return;
    }
    case DataReply::Iterator: return ReturnIterator(state, info, out);
    case DataReply::ForEach: return ForEach(state, info, out.handle);
    case DataReply::Callback: return StoreCallback(state, ctx, info, out);
    case DataReply::Deferred: return ReturnPromise(state, ctx, info, out.handle, out.related);
    case DataReply::RunScripts: {
      struct CursorGuard {
        Session* session;
        std::uint64_t id;
        ~CursorGuard() { bindings_release(session, id); }
      } guard{state.session, out.handle};
      while (!vm->IsExecutionTerminating()) {
        HandleScope scope(vm);
        DataResult step;
        if (!bindings_next_script(state.session, out.handle, &step))
          throw std::logic_error("Invalid script cursor");
        if (step.kind == DataReply::Undefined) return;
        if (step.kind == DataReply::Throw) {
          auto err = state.Wrap(ctx, step.brand, step.handle);
          if (!err.IsEmpty()) vm->ThrowException(err);
          return;
        }
        if (step.kind == DataReply::TypeError) {
          Local<String> msg;
          if (String::NewFromUtf8(vm, static_cast<const char*>(step.data), NewStringType::kNormal,
                                  static_cast<int>(step.size)).ToLocal(&msg))
            vm->ThrowException(Exception::TypeError(msg));
          return;
        }
        if (step.kind != DataReply::Strings || step.size != 2)
          throw std::logic_error("Invalid script payload");
        auto slices = std::span(static_cast<const Slice*>(step.data), 2);
        Local<String> url, source;
        if (!String::NewFromUtf8(vm, slices[0].size ? slices[0].data : "", NewStringType::kNormal,
                                 static_cast<int>(slices[0].size)).ToLocal(&url) ||
            !String::NewFromUtf8(vm, slices[1].size ? slices[1].data : "", NewStringType::kNormal,
                                 static_cast<int>(slices[1].size)).ToLocal(&source)) {
          return;
        }
        ScriptOrigin origin(url);
        Local<Script> compiled;
        Local<Value> ignored;
        if (!Script::Compile(ctx, source, &origin).ToLocal(&compiled) ||
            !compiled->Run(ctx).ToLocal(&ignored)) {
          return;
        }
      }
      return;
    }
  }
}

void ExecuteData(State& state, Id index, const Info& info) {
  if (!state.view.slots[index].returns_promise) return InvokeData(state, index, info);
  // Web IDL Promise operations reject conversion exceptions as well as
  // domain errors. A deferred result already owns its resolver.
  Local<Value> error;
  {
    TryCatch caught(state.vm);
    InvokeData(state, index, info);
    if (caught.HasTerminated() || state.vm->IsExecutionTerminating()) return;
    if (caught.HasCaught()) error = caught.Exception();
  }
  if (!error.IsEmpty()) return state.ReturnPromise(info, error, true);
  auto value = info.GetReturnValue().Get();
  if (!value->IsPromise()) state.ReturnPromise(info, value, false);
}
}  // namespace pyv8c::bridge
