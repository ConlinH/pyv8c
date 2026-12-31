#include "bridge/script_ops.h"
#include "bridge/effects.h"
#include <effects.h>
#include <script_ops.h>
#include <cstring>
#include <stdexcept>
#include <vector>

namespace pyv8c::bridge {
namespace {
using namespace v8;

constexpr Id kFbOk = 1u << 0;
constexpr Id kFbDetached = 1u << 1;
constexpr Id kFbShared = 1u << 2;
constexpr Id kFbResizable = 1u << 3;
constexpr Id kFbArray = 1u << 4;
constexpr Id kFbPromiseShift = 5u;
constexpr Id kFbHasHandler = 1u << 7;
constexpr Id kFbCtor = 1u << 8;

Local<String> Lit(Isolate* vm, const char* s) {
  return String::NewFromUtf8(vm, s, NewStringType::kInternalized).ToLocalChecked();
}

State& CurrentState(Local<Context> ctx) {
  return *static_cast<State*>(
      ctx->GetEmbedderData(State::kState).As<External>()->Value(kExternalPointerTypeTagDefault));
}

Local<Map> ValueMap(State& state, Local<Context> ctx, bool create) {
  auto existing = ctx->GetEmbedderData(state.ValueKey());
  if (existing->IsMap()) return existing.As<Map>();
  if (!create) return {};
  auto map = Map::New(state.vm);
  ctx->SetEmbedderData(state.ValueKey(), map);
  return map;
}

void StoreValue(State& state, Local<Context> ctx, std::uint64_t id, Local<Value> val) {
  if (!id) return;
  auto map = ValueMap(state, ctx, true);
  if (val.IsEmpty()) val = Undefined(state.vm);
  (void)map->Set(ctx, BigInt::NewFromUnsigned(state.vm, id), val);
}

Local<Value> LoadValue(State& state, Local<Context> ctx, std::uint64_t id) {
  if (!id) return Undefined(state.vm);
  auto map = ValueMap(state, ctx, false);
  if (map.IsEmpty()) return Undefined(state.vm);
  Local<Value> val;
  if (!map->Get(ctx, BigInt::NewFromUnsigned(state.vm, id)).ToLocal(&val)) return Undefined(state.vm);
  return val;
}

void DeleteValue(State& state, Local<Context> ctx, std::uint64_t id) {
  if (!id) return;
  auto map = ValueMap(state, ctx, false);
  if (!map.IsEmpty()) (void)map->Delete(ctx, BigInt::NewFromUnsigned(state.vm, id));
}

JsType Classify(Local<Value> val, State& state) {
  if (val.IsEmpty() || val->IsUndefined()) return JsType::Undefined;
  if (val->IsNull()) return JsType::Null;
  if (val->IsBoolean()) return JsType::Boolean;
  if (val->IsNumber()) return JsType::Number;
  if (val->IsString()) return JsType::String;
  if (val->IsSymbol()) return JsType::Symbol;
  if (val->IsPromise()) return JsType::Promise;
  if (val->IsFunction()) return JsType::Function;
  if (val->IsArrayBuffer()) return JsType::ArrayBuffer;
  if (val->IsArrayBufferView()) return JsType::View;
  if (val->IsNativeError()) return JsType::Error;
  if (val->IsObject() && state.Unwrap(val.As<Object>())) return JsType::Native;
  return JsType::Object;
}

ViewKind ClassifyView(Local<Value> val) {
  if (val->IsDataView()) return ViewKind::DataView;
  if (val->IsInt8Array()) return ViewKind::Int8;
  if (val->IsUint8Array()) return ViewKind::Uint8;
  if (val->IsUint8ClampedArray()) return ViewKind::Uint8Clamped;
  if (val->IsInt16Array()) return ViewKind::Int16;
  if (val->IsUint16Array()) return ViewKind::Uint16;
  if (val->IsInt32Array()) return ViewKind::Int32;
  if (val->IsUint32Array()) return ViewKind::Uint32;
  if (val->IsFloat32Array()) return ViewKind::Float32;
  if (val->IsFloat64Array()) return ViewKind::Float64;
  if (val->IsBigInt64Array()) return ViewKind::BigInt64;
  if (val->IsBigUint64Array()) return ViewKind::BigUint64;
  return ViewKind::Uint8;
}

Local<Value> WrapView(Isolate* vm, Local<ArrayBuffer> buf, ViewKind kind, std::size_t byte_len) {
  switch (kind) {
    case ViewKind::DataView: return DataView::New(buf, 0, byte_len);
    case ViewKind::Int8: return byte_len == 0 ? Int8Array::New(buf, 0, 0) : Int8Array::New(buf, 0, byte_len);
    case ViewKind::Uint8: return Uint8Array::New(buf, 0, byte_len);
    case ViewKind::Uint8Clamped: return Uint8ClampedArray::New(buf, 0, byte_len);
    case ViewKind::Int16: return Int16Array::New(buf, 0, byte_len / 2);
    case ViewKind::Uint16: return Uint16Array::New(buf, 0, byte_len / 2);
    case ViewKind::Int32: return Int32Array::New(buf, 0, byte_len / 4);
    case ViewKind::Uint32: return Uint32Array::New(buf, 0, byte_len / 4);
    case ViewKind::Float32: return Float32Array::New(buf, 0, byte_len / 4);
    case ViewKind::Float64: return Float64Array::New(buf, 0, byte_len / 8);
    case ViewKind::BigInt64: return BigInt64Array::New(buf, 0, byte_len / 8);
    case ViewKind::BigUint64: return BigUint64Array::New(buf, 0, byte_len / 8);
  }
  return Uint8Array::New(buf, 0, byte_len);
}

void RunScriptLoop(State& state, Local<Context> ctx, std::uint64_t run_id,
                   Local<Object> construct_this,
                   Local<Value>& out_value, bool& threw, Local<Value>& thrown_value);

void OnScriptReaction(const Info& info) {
  auto* vm = info.GetIsolate();
  auto ctx = vm->GetCurrentContext();
  if (vm->IsExecutionTerminating()) return;
  auto& state = CurrentState(ctx);
  const Id realm = state.RealmId(ctx);
  auto meta = info.Data().As<Array>();
  Local<Value> id_val, rej_val;
  if (!meta->Get(ctx, 0).ToLocal(&id_val) || !meta->Get(ctx, 1).ToLocal(&rej_val)) return;
  const std::uint64_t reaction_id = id_val.As<BigInt>()->Uint64Value();
  const bool is_reject = rej_val->BooleanValue(vm);
  std::uint64_t val_id = 0;
  if (!bindings_script_alloc(state.session, 1, &val_id)) return;
  StoreValue(state, ctx, val_id, info.Length() > 0 ? info[0] : Local<Value>(Undefined(vm)));
  std::uint64_t run_id = 0;
  if (!bindings_script_reaction(state.session, realm, reaction_id, is_reject, val_id, &run_id) ||
      !run_id) {
    DeleteValue(state, ctx, val_id);
    return;
  }
  Local<Value> out_value, thrown;
  bool threw = false;
  RunScriptLoop(state, ctx, run_id, {}, out_value, threw, thrown);
  if (vm->IsExecutionTerminating()) return;
  if (threw) {
    vm->ThrowException(thrown);
  } else if (!out_value.IsEmpty()) {
    info.GetReturnValue().Set(out_value);
  }
}

void RunCallback(State& state, Local<Context> ctx, std::uint64_t callback_id,
                 bool returns_promise, const Info& info) {
  auto* vm = state.vm;
  if (vm->IsExecutionTerminating()) return;
  const Id realm = state.RealmId(ctx);
  const Id argc = static_cast<Id>(info.Length());
  std::vector<std::uint64_t> ids(argc + 1, 0);
  if (!bindings_script_alloc(state.session, argc + 1, ids.data())) return;
  StoreValue(state, ctx, ids[0], info.This());
  for (Id i = 0; i < argc; ++i) StoreValue(state, ctx, ids[i + 1], info[i]);
  std::uint64_t run_id = 0;
  if (!bindings_script_callback(state.session, realm, callback_id, ids[0],
                                argc ? ids.data() + 1 : nullptr, argc, &run_id) ||
      !run_id) {
    for (auto id : ids) DeleteValue(state, ctx, id);
    return;
  }
  Local<Value> out_value, thrown;
  bool threw = false;
  if (returns_promise) {
    TryCatch caught(vm);
    RunScriptLoop(state, ctx, run_id, {}, out_value, threw, thrown);
    if (caught.HasTerminated() || vm->IsExecutionTerminating()) return;
    if (threw) {
      state.ReturnPromise(info, thrown, true);
    } else if (caught.HasCaught()) {
      state.ReturnPromise(info, caught.Exception(), true);
    } else if (!out_value.IsEmpty() && out_value->IsPromise()) {
      info.GetReturnValue().Set(out_value);
    } else {
      state.ReturnPromise(info, out_value.IsEmpty() ? Local<Value>(Undefined(vm)) : out_value, false);
    }
    return;
  }
  RunScriptLoop(state, ctx, run_id, {}, out_value, threw, thrown);
  if (vm->IsExecutionTerminating()) return;
  if (threw) {
    vm->ThrowException(thrown);
  } else if (!out_value.IsEmpty()) {
    info.GetReturnValue().Set(out_value);
  }
}

void OnScriptCallback(const Info& info) {
  auto* vm = info.GetIsolate();
  auto ctx = vm->GetCurrentContext();
  auto& state = CurrentState(ctx);
  auto meta = info.Data().As<Array>();
  Local<Value> id_val, prom_val;
  if (!meta->Get(ctx, 0).ToLocal(&id_val) || !meta->Get(ctx, 1).ToLocal(&prom_val)) return;
  RunCallback(state, ctx, id_val.As<BigInt>()->Uint64Value(), prom_val->BooleanValue(vm), info);
}

void OnAsyncIterNext(const Info& info) {
  auto* vm = info.GetIsolate();
  auto ctx = vm->GetCurrentContext();
  auto& state = CurrentState(ctx);
  auto key = Private::ForApi(vm, Lit(vm, "pyv8c.asyncIterNext"));
  Local<Value> id_val;
  if (!info.This()->GetPrivate(ctx, key).ToLocal(&id_val) || !id_val->IsBigInt()) {
    state.ReturnPromise(info, Exception::TypeError(Lit(vm, "Illegal invocation")), true);
    return;
  }
  RunCallback(state, ctx, id_val.As<BigInt>()->Uint64Value(), true, info);
}

void OnAsyncIterReturn(const Info& info) {
  auto* vm = info.GetIsolate();
  auto ctx = vm->GetCurrentContext();
  auto& state = CurrentState(ctx);
  auto key = Private::ForApi(vm, Lit(vm, "pyv8c.asyncIterReturn"));
  Local<Value> id_val;
  if (!info.This()->GetPrivate(ctx, key).ToLocal(&id_val) || !id_val->IsBigInt()) {
    state.ReturnPromise(info, Exception::TypeError(Lit(vm, "Illegal invocation")), true);
    return;
  }
  RunCallback(state, ctx, id_val.As<BigInt>()->Uint64Value(), true, info);
}

Local<Object> AsyncIterPrototype(Local<Context> ctx, Isolate* vm, Local<String> tag) {
  auto cache_key = Private::ForApi(vm, String::Concat(vm, Lit(vm, "pyv8c.aiProto:"), tag));
  Local<Value> existing;
  if (!ctx->Global()->GetPrivate(ctx, cache_key).ToLocal(&existing)) return {};
  if (existing->IsObject()) return existing.As<Object>();
  auto intrinsic = ObjectTemplate::New(vm);
  auto p_key = Lit(vm, "p");
  intrinsic->SetIntrinsicDataProperty(p_key, kAsyncIteratorPrototype);
  Local<Object> holder;
  if (!intrinsic->NewInstance(ctx).ToLocal(&holder) || !holder->Get(ctx, p_key).ToLocal(&existing))
    return {};
  auto proto = Object::New(vm);
  Local<Function> next_fn, return_fn;
  if (!Function::New(ctx, OnAsyncIterNext, {}, 0, ConstructorBehavior::kThrow).ToLocal(&next_fn) ||
      !Function::New(ctx, OnAsyncIterReturn, {}, 0, ConstructorBehavior::kThrow).ToLocal(&return_fn))
    return {};
  auto next_name = Lit(vm, "next");
  auto return_name = Lit(vm, "return");
  next_fn->SetName(next_name);
  return_fn->SetName(return_name);
  if (!proto->SetPrototype(ctx, existing).FromMaybe(false) ||
      !proto->DefineOwnProperty(ctx, next_name, next_fn, DontEnum).FromMaybe(false) ||
      !proto->DefineOwnProperty(ctx, return_name, return_fn, DontEnum).FromMaybe(false) ||
      !ctx->Global()->SetPrivate(ctx, cache_key, proto).FromMaybe(false))
    return {};
  return proto;
}

Local<Function> MakeReactionFn(Isolate* vm, Local<Context> ctx, std::uint64_t reaction_id, bool is_reject) {
  Local<Value> meta_items[]{BigInt::NewFromUnsigned(vm, reaction_id), Boolean::New(vm, is_reject)};
  auto meta = Array::New(vm, meta_items, 2);
  Local<Function> fn;
  if (!Function::New(ctx, OnScriptReaction, meta, 1, ConstructorBehavior::kThrow).ToLocal(&fn))
    return {};
  return fn;
}

void RunScriptLoop(State& state, Local<Context> ctx, std::uint64_t run_id,
                   Local<Object> construct_this,
                   Local<Value>& out_value, bool& threw, Local<Value>& thrown_value) {
  struct RunGuard {
    Session* session;
    std::uint64_t id;
    ~RunGuard() { bindings_script_end(session, id); }
  } guard{state.session, run_id};

  auto* vm = state.vm;
  threw = false;
  ScriptFeedback fb{};
  std::vector<std::uint16_t> scratch_u16;
  std::vector<std::uint8_t> scratch_u8;

  while (!vm->IsExecutionTerminating()) {
    EscapableHandleScope scope(vm);
    ScriptStep step{};
    if (!bindings_script_step(state.session, run_id, &fb, &step))
      throw std::logic_error("Invalid script step");
    fb = {};
    scratch_u16.clear();
    scratch_u8.clear();

    switch (step.op) {
      case ScriptOpKind::Done:
        return;
      case ScriptOpKind::ReturnValue: {
        auto v = LoadValue(state, ctx, step.id0);
        if (step.flags & 1) DeleteValue(state, ctx, step.id0);
        out_value = scope.Escape(v);
        return;
      }
      case ScriptOpKind::ReturnBind:
        if (!construct_this.IsEmpty()) {
          state.Bind(construct_this, step.id0, step.brand);
          out_value = scope.Escape(construct_this);
        } else {
          out_value = scope.Escape(state.Wrap(ctx, step.brand, step.id0));
        }
        return;
      case ScriptOpKind::ThrowValue: {
        auto v = LoadValue(state, ctx, step.id0);
        if (step.flags & 1) DeleteValue(state, ctx, step.id0);
        threw = true;
        thrown_value = scope.Escape(v);
        return;
      }
      case ScriptOpKind::ThrowTypeError:
      case ScriptOpKind::ThrowRangeError: {
        Local<String> msg;
        if (!String::NewFromUtf8(vm, step.len ? static_cast<const char*>(step.data) : "",
                                 NewStringType::kNormal, static_cast<int>(step.len)).ToLocal(&msg))
          return;
        threw = true;
        thrown_value = scope.Escape(step.op == ScriptOpKind::ThrowTypeError
                                        ? Exception::TypeError(msg)
                                        : Exception::RangeError(msg));
        return;
      }
      case ScriptOpKind::ThrowDomException: {
        auto err = state.Wrap(ctx, step.brand, step.id0);
        if (err.IsEmpty()) return;
        threw = true;
        thrown_value = scope.Escape(err);
        return;
      }
      case ScriptOpKind::DropValue:
        DeleteValue(state, ctx, step.id0);
        break;
      case ScriptOpKind::WrapNative: {
        auto wrapped = state.Wrap(ctx, step.brand, step.id1);
        if (wrapped.IsEmpty()) return;
        StoreValue(state, ctx, step.id0, wrapped);
        fb.flags = kFbOk;
        fb.id = step.id0;
        break;
      }
      case ScriptOpKind::InspectValue: {
        auto val = LoadValue(state, ctx, step.id0);
        fb.js_type = Classify(val, state);
        if (val->IsBoolean()) fb.flags |= val->BooleanValue(vm) ? kFbOk : 0;
        if (val->IsNumber()) fb.number = val.As<Number>()->Value();
        if (val->IsArray()) fb.flags |= kFbArray;
        if (val->IsFunction() && val.As<Function>()->IsConstructor()) fb.flags |= kFbCtor;
        if (val->IsPromise()) {
          auto p = val.As<Promise>();
          fb.flags |= static_cast<Id>(p->State()) << kFbPromiseShift;
          if (p->HasHandler()) fb.flags |= kFbHasHandler;
        }
        if (val->IsArrayBuffer()) {
          auto ab = val.As<ArrayBuffer>();
          fb.byte_len = ab->ByteLength();
          if (ab->WasDetached()) fb.flags |= kFbDetached;
          if (ab->IsSharedArrayBuffer()) fb.flags |= kFbShared;
          if (ab->IsResizableByUserJavaScript()) fb.flags |= kFbResizable;
        } else if (val->IsArrayBufferView()) {
          auto v = val.As<ArrayBufferView>();
          auto ab = v->Buffer();
          fb.view_kind = static_cast<Id>(ClassifyView(val));
          fb.byte_len = v->ByteLength();
          fb.byte_offset = v->ByteOffset();
          if (ab->WasDetached()) fb.flags |= kFbDetached;
          if (ab->IsSharedArrayBuffer()) fb.flags |= kFbShared;
          if (ab->IsResizableByUserJavaScript()) fb.flags |= kFbResizable;
        } else if (val->IsObject()) {
          auto handle = state.Unwrap(val.As<Object>());
          fb.id = handle;
          if (step.brand != absent) {
            if (handle && step.brand < state.view.count &&
                bindings_is_native(state.session, handle, state.view.interfaces[step.brand].name))
              fb.flags |= kFbOk;
          } else if (handle) {
            fb.flags |= kFbOk;
          }
        }
        break;
      }
      case ScriptOpKind::GetProperty: {
        auto obj = LoadValue(state, ctx, step.id0);
        Local<String> key;
        if (!String::NewFromUtf8(vm, step.len ? static_cast<const char*>(step.data) : "",
                                 NewStringType::kNormal, static_cast<int>(step.len)).ToLocal(&key))
          return;
        if (obj->IsNullOrUndefined()) {
          StoreValue(state, ctx, step.id1, Undefined(vm));
          fb.js_type = JsType::Undefined;
          fb.flags = kFbOk;
          break;
        }
        Local<Object> as_obj;
        if (!obj->ToObject(ctx).ToLocal(&as_obj)) {
          return;
        }
        TryCatch caught(vm);
        Local<Value> prop;
        if (!as_obj->Get(ctx, key).ToLocal(&prop)) {
          if (caught.HasTerminated() || vm->IsExecutionTerminating()) return;
          StoreValue(state, ctx, step.id1, caught.Exception());
          fb.flags = 0;
          fb.id = step.id1;
          break;
        }
        StoreValue(state, ctx, step.id1, prop);
        fb.flags = kFbOk;
        fb.js_type = Classify(prop, state);
        if (prop->IsNumber()) fb.number = prop.As<Number>()->Value();
        if (prop->IsBoolean() && prop->BooleanValue(vm)) fb.reserved = 1;
        if (prop->IsObject()) fb.id = state.Unwrap(prop.As<Object>());
        break;
      }
      case ScriptOpKind::Call: {
        auto fn_val = LoadValue(state, ctx, step.id0);
        auto this_val = step.id1 ? LoadValue(state, ctx, step.id1) : Local<Value>(Undefined(vm));
        if (!fn_val->IsFunction()) {
          auto err = Exception::TypeError(Lit(vm, "Value is not callable"));
          StoreValue(state, ctx, step.id2, err);
          fb.flags = 0;
          fb.id = step.id2;
          break;
        }
        LocalVector<Value> argv(vm);
        if (step.len && step.data) {
          const auto* ids = static_cast<const std::uint64_t*>(step.data);
          argv.reserve(step.len);
          for (std::size_t i = 0; i < step.len; ++i) argv.push_back(LoadValue(state, ctx, ids[i]));
        }
        TryCatch caught(vm);
        Local<Value> res;
        if (!fn_val.As<Function>()->Call(ctx, this_val, static_cast<int>(argv.size()), argv.data()).ToLocal(&res)) {
          if (caught.HasTerminated() || vm->IsExecutionTerminating()) return;
          StoreValue(state, ctx, step.id2, caught.Exception());
          fb.flags = 0;
          fb.id = step.id2;
          break;
        }
        StoreValue(state, ctx, step.id2, res);
        fb.flags = kFbOk;
        fb.js_type = Classify(res, state);
        if (res->IsNumber()) fb.number = res.As<Number>()->Value();
        if (res->IsBoolean() && res->BooleanValue(vm)) fb.reserved = 1;
        break;
      }
      case ScriptOpKind::ToNumber: {
        auto val = LoadValue(state, ctx, step.id0);
        TryCatch caught(vm);
        double num = 0;
        if (!val->NumberValue(ctx).To(&num)) {
          if (caught.HasTerminated() || vm->IsExecutionTerminating()) return;
          StoreValue(state, ctx, step.id2, caught.Exception());
          fb.flags = 0;
          fb.id = step.id2;
          break;
        }
        fb.flags = kFbOk;
        fb.number = num;
        break;
      }
      case ScriptOpKind::ToBoolean: {
        auto val = LoadValue(state, ctx, step.id0);
        fb.flags = kFbOk;
        fb.reserved = val->BooleanValue(vm) ? 1 : 0;
        break;
      }
      case ScriptOpKind::ToString: {
        auto val = LoadValue(state, ctx, step.id0);
        TryCatch caught(vm);
        Local<String> str;
        if (!val->ToString(ctx).ToLocal(&str)) {
          if (caught.HasTerminated() || vm->IsExecutionTerminating()) return;
          StoreValue(state, ctx, step.id2, caught.Exception());
          fb.flags = 0;
          fb.id = step.id2;
          break;
        }
        const auto len = static_cast<std::size_t>(str->Length());
        scratch_u16.resize(len);
        if (len) str->Write(vm, 0, static_cast<int>(len), scratch_u16.data());
        fb.flags = kFbOk;
        fb.data = scratch_u16.empty() ? nullptr : scratch_u16.data();
        fb.len = len;
        break;
      }
      case ScriptOpKind::NewPrimitive: {
        Local<Value> val = Undefined(vm);
        bool stored = false;
        switch (step.brand) {
          case 0: val = Undefined(vm); break;
          case 1: val = Null(vm); break;
          case 2: val = Boolean::New(vm, step.flags != 0); break;
          case 3: val = Number::New(vm, step.number); break;
          case 4: {
            Local<String> s;
            if (!String::NewFromUtf8(vm, step.len ? static_cast<const char*>(step.data) : "",
                                     NewStringType::kNormal, static_cast<int>(step.len)).ToLocal(&s))
              return;
            val = s;
            break;
          }
          case 5: {
            const std::uint16_t empty = 0;
            Local<String> s;
            if (!String::NewFromTwoByte(vm, step.len ? static_cast<const std::uint16_t*>(step.data) : &empty,
                                        NewStringType::kNormal, static_cast<int>(step.len)).ToLocal(&s))
              return;
            val = s;
            break;
          }
          case 6: {
            auto ab = ArrayBuffer::New(vm, step.len);
            if (step.len && step.data) std::memcpy(ab->Data(), step.data, step.len);
            val = Uint8Array::New(ab, 0, step.len);
            break;
          }
          case 7:
          case 8: {
            Local<String> s;
            if (!String::NewFromUtf8(vm, step.len ? static_cast<const char*>(step.data) : "",
                                     NewStringType::kNormal, static_cast<int>(step.len)).ToLocal(&s))
              return;
            val = step.brand == 7 ? Exception::TypeError(s) : Exception::RangeError(s);
            break;
          }
          case 9: {
            Local<String> s;
            if (!String::NewFromUtf8(vm, step.len ? static_cast<const char*>(step.data) : "",
                                     NewStringType::kNormal, static_cast<int>(step.len)).ToLocal(&s))
              return;
            TryCatch caught(vm);
            Local<Value> parsed;
            stored = true;
            if (!JSON::Parse(ctx, s).ToLocal(&parsed)) {
              if (caught.HasTerminated() || vm->IsExecutionTerminating()) return;
              StoreValue(state, ctx, step.id0, caught.Exception());
              fb.flags = 0;
              break;
            }
            StoreValue(state, ctx, step.id0, parsed);
            fb.flags = kFbOk;
            break;
          }
          default: throw std::logic_error("Invalid primitive kind");
        }
        if (!stored) {
          StoreValue(state, ctx, step.id0, val);
          fb.flags = kFbOk;
        }
        break;
      }
      case ScriptOpKind::NewReadResult: {
        auto val = LoadValue(state, ctx, step.id1);
        Local<Name> keys[]{Lit(vm, "value"), Lit(vm, "done")};
        Local<Value> vals[]{val, Boolean::New(vm, step.flags != 0)};
        StoreValue(state, ctx, step.id0, Object::New(vm, Object::New(vm)->GetPrototype(), keys, vals, 2));
        fb.flags = kFbOk;
        break;
      }
      case ScriptOpKind::NewPairArray: {
        Local<Value> vals[]{LoadValue(state, ctx, step.id1), LoadValue(state, ctx, step.id2)};
        StoreValue(state, ctx, step.id0, Array::New(vm, vals, 2));
        fb.flags = kFbOk;
        break;
      }
      case ScriptOpKind::NewObject: {
        StoreValue(state, ctx, step.id0, Object::New(vm));
        fb.flags = kFbOk;
        break;
      }
      case ScriptOpKind::NewFunction: {
        Local<Value> meta_items[]{BigInt::NewFromUnsigned(vm, step.id1), Boolean::New(vm, step.flags != 0)};
        auto meta = Array::New(vm, meta_items, 2);
        Local<Function> fn;
        if (!Function::New(ctx, OnScriptCallback, meta, static_cast<int>(step.brand),
                           ConstructorBehavior::kThrow).ToLocal(&fn))
          return;
        if (step.len && step.data) {
          Local<String> name;
          if (String::NewFromUtf8(vm, static_cast<const char*>(step.data), NewStringType::kNormal,
                                  static_cast<int>(step.len)).ToLocal(&name)) {
            fn->SetName(name);
          }
        }
        StoreValue(state, ctx, step.id0, fn);
        fb.flags = kFbOk;
        break;
      }
      case ScriptOpKind::NewAsyncIter: {
        Local<String> tag;
        if (!String::NewFromUtf8(vm, step.len ? static_cast<const char*>(step.data) : "AsyncIter",
                                 NewStringType::kInternalized, static_cast<int>(step.len)).ToLocal(&tag))
          return;
        auto proto = AsyncIterPrototype(ctx, vm, tag);
        if (proto.IsEmpty()) return;
        auto iter = Object::New(vm);
        if (!iter->SetPrototype(ctx, proto).FromMaybe(false) ||
            !iter->SetPrivate(ctx, Private::ForApi(vm, Lit(vm, "pyv8c.asyncIterNext")),
                              BigInt::NewFromUnsigned(vm, step.id1)).FromMaybe(false) ||
            !iter->SetPrivate(ctx, Private::ForApi(vm, Lit(vm, "pyv8c.asyncIterReturn")),
                              BigInt::NewFromUnsigned(vm, step.id2)).FromMaybe(false))
          return;
        StoreValue(state, ctx, step.id0, iter);
        fb.flags = kFbOk;
        break;
      }
      case ScriptOpKind::ReadBytes: {
        auto val = LoadValue(state, ctx, step.id0);
        if (val->IsArrayBuffer()) {
          auto ab = val.As<ArrayBuffer>();
          if (ab->WasDetached()) fb.flags |= kFbDetached;
          if (ab->IsSharedArrayBuffer()) fb.flags |= kFbShared;
          if (ab->IsResizableByUserJavaScript()) fb.flags |= kFbResizable;
          fb.byte_len = ab->ByteLength();
          if (!(fb.flags & kFbDetached)) {
            scratch_u8.resize(fb.byte_len);
            if (fb.byte_len) std::memcpy(scratch_u8.data(), ab->Data(), fb.byte_len);
            fb.flags |= kFbOk;
            fb.data = scratch_u8.empty() ? nullptr : scratch_u8.data();
            fb.len = scratch_u8.size();
          }
        } else if (val->IsArrayBufferView()) {
          auto view = val.As<ArrayBufferView>();
          auto ab = view->Buffer();
          fb.view_kind = static_cast<Id>(ClassifyView(val));
          if (ab->WasDetached()) fb.flags |= kFbDetached;
          if (ab->IsSharedArrayBuffer()) fb.flags |= kFbShared;
          if (ab->IsResizableByUserJavaScript()) fb.flags |= kFbResizable;
          fb.byte_offset = view->ByteOffset();
          fb.byte_len = view->ByteLength();
          if (!(fb.flags & kFbDetached)) {
            scratch_u8.resize(fb.byte_len);
            if (fb.byte_len) {
              const auto* src = static_cast<const std::uint8_t*>(ab->Data()) + fb.byte_offset;
              std::memcpy(scratch_u8.data(), src, fb.byte_len);
            }
            fb.flags |= kFbOk;
            fb.data = scratch_u8.empty() ? nullptr : scratch_u8.data();
            fb.len = scratch_u8.size();
          }
        }
        break;
      }
      case ScriptOpKind::CopyToView: {
        auto val = LoadValue(state, ctx, step.id0);
        if (!val->IsArrayBufferView()) break;
        auto view = val.As<ArrayBufferView>();
        auto ab = view->Buffer();
        if (ab->WasDetached() || ab->IsSharedArrayBuffer()) break;
        const auto off = static_cast<std::size_t>(step.id1);
        if (off > view->ByteLength() || step.len > view->ByteLength() - off) break;
        if (step.len && step.data) {
          auto* dst = static_cast<std::uint8_t*>(ab->Data()) + view->ByteOffset() + off;
          std::memcpy(dst, step.data, step.len);
        }
        fb.flags = kFbOk;
        break;
      }
      case ScriptOpKind::TransferView: {
        auto src_val = LoadValue(state, ctx, step.id0);
        if (!src_val->IsArrayBufferView()) break;
        auto view = src_val.As<ArrayBufferView>();
        auto ab = view->Buffer();
        if (ab->WasDetached() || ab->IsSharedArrayBuffer() || !ab->IsDetachable() || ab->IsImmutable())
          break;
        const auto src_off = view->ByteOffset();
        const auto src_len = view->ByteLength();
        const auto target_kind =
            step.id2 == absent ? ClassifyView(src_val) : static_cast<ViewKind>(step.id2);
        const auto slice_len = step.len;
        const auto slice_off = static_cast<std::size_t>(step.brand);
        const bool use_data = (step.flags & 1) != 0;
        if (!use_data && (slice_off > src_len || slice_len > src_len - slice_off)) break;
        scratch_u8.resize(slice_len);
        if (slice_len) {
          if (use_data && step.data) {
            std::memcpy(scratch_u8.data(), step.data, slice_len);
          } else {
            const auto* src = static_cast<const std::uint8_t*>(ab->Data()) + src_off + slice_off;
            std::memcpy(scratch_u8.data(), src, slice_len);
          }
        }
        if (!ab->Detach({}).FromMaybe(false)) break;
        auto new_ab = ArrayBuffer::New(vm, slice_len);
        if (slice_len) std::memcpy(new_ab->Data(), scratch_u8.data(), slice_len);
        StoreValue(state, ctx, step.id1, WrapView(vm, new_ab, target_kind, slice_len));
        fb.flags = kFbOk;
        break;
      }
      case ScriptOpKind::NewPromise: {
        Local<Promise::Resolver> resolver;
        if (!Promise::Resolver::New(ctx).ToLocal(&resolver)) return;
        StoreValue(state, ctx, step.id1, resolver);
        StoreValue(state, ctx, step.id0, resolver->GetPromise());
        fb.flags = kFbOk;
        break;
      }
      case ScriptOpKind::ResolvePromise: {
        auto r = LoadValue(state, ctx, step.id0);
        if (r->IsObject()) {
          (void)r.As<Promise::Resolver>()->Resolve(ctx, LoadValue(state, ctx, step.id1));
          fb.flags = kFbOk;
        }
        break;
      }
      case ScriptOpKind::RejectPromise: {
        auto r = LoadValue(state, ctx, step.id0);
        if (r->IsObject()) {
          (void)r.As<Promise::Resolver>()->Reject(ctx, LoadValue(state, ctx, step.id1));
          fb.flags = kFbOk;
        }
        break;
      }
      case ScriptOpKind::MarkHandled: {
        auto p = LoadValue(state, ctx, step.id0);
        if (p->IsPromise()) {
          p.As<Promise>()->MarkAsHandled();
          fb.flags = kFbOk;
        }
        break;
      }
      case ScriptOpKind::AdoptPromise: {
        auto val = LoadValue(state, ctx, step.id1);
        if (val->IsPromise()) {
          StoreValue(state, ctx, step.id0, val);
          fb.flags = kFbOk;
          break;
        }
        Local<Promise::Resolver> resolver;
        if (!Promise::Resolver::New(ctx).ToLocal(&resolver)) return;
        (void)resolver->Resolve(ctx, val);
        StoreValue(state, ctx, step.id0, resolver->GetPromise());
        fb.flags = kFbOk;
        break;
      }
      case ScriptOpKind::ThenPromise: {
        auto p_val = LoadValue(state, ctx, step.id0);
        if (!p_val->IsPromise()) break;
        auto p = p_val.As<Promise>();
        Local<Promise> chained;
        if (step.id1 && step.id2) {
          auto on_ok = MakeReactionFn(vm, ctx, step.id1, false);
          auto on_err = MakeReactionFn(vm, ctx, step.id2, true);
          if (on_ok.IsEmpty() || on_err.IsEmpty() || !p->Then(ctx, on_ok, on_err).ToLocal(&chained))
            return;
        } else if (step.id1) {
          auto on_ok = MakeReactionFn(vm, ctx, step.id1, false);
          if (on_ok.IsEmpty() || !p->Then(ctx, on_ok).ToLocal(&chained)) return;
        } else if (step.id2) {
          auto on_err = MakeReactionFn(vm, ctx, step.id2, true);
          if (on_err.IsEmpty() || !p->Catch(ctx, on_err).ToLocal(&chained)) return;
        } else {
          break;
        }
        if (step.flags & 1) chained->MarkAsHandled();
        fb.flags = kFbOk;
        break;
      }
      case ScriptOpKind::ReadInternal: {
        auto obj = LoadValue(state, ctx, step.id0);
        Local<Value> inner = Undefined(vm);
        if (obj->IsObject() && obj.As<Object>()->InternalFieldCount() > 1) {
          inner = obj.As<Object>()->GetInternalField(1).As<Value>();
        }
        StoreValue(state, ctx, step.id1, inner);
        fb.flags = kFbOk;
        break;
      }
      case ScriptOpKind::StoreInternal: {
        auto obj = LoadValue(state, ctx, step.id0);
        if (obj->IsObject() && obj.As<Object>()->InternalFieldCount() > 1) {
          obj.As<Object>()->SetInternalField(1, LoadValue(state, ctx, step.id1));
          fb.flags = kFbOk;
        }
        break;
      }
      case ScriptOpKind::TriggerEffect: {
        Effect effect{};
        if (bindings_script_effect(state.session, step.id0, &effect) &&
            effect.kind == Effect::Commands) {
          if (!RunCommands(state, effect, false)) return;
          fb.flags = kFbOk;
        }
        break;
      }
      case ScriptOpKind::RegisterResolver: {
        auto r = LoadValue(state, ctx, step.id0);
        if (r->IsObject() && StorePendingResolver(state, ctx, step.id1, r.As<Promise::Resolver>())) {
          fb.flags = kFbOk;
        }
        break;
      }
      case ScriptOpKind::UnregisterResolver: {
        (void)TakePendingResolver(state, ctx, step.id1);
        fb.flags = kFbOk;
        break;
      }
      case ScriptOpKind::SameValue: {
        auto a = LoadValue(state, ctx, step.id0);
        auto b = LoadValue(state, ctx, step.id1);
        fb.flags = kFbOk;
        fb.reserved = a->SameValue(b) ? 1 : 0;
        break;
      }
      case ScriptOpKind::PinThis:
        break;
    }
  }
}
}  // namespace

void ExecuteScript(State& state, Id slot, const Info& info) {
  auto* vm = state.vm;
  auto ctx = vm->GetCurrentContext();
  const auto& spec = state.view.slots[slot];
  const bool global = state.GlobalReceiver(spec, info.This(), ctx);
  const auto receiver = info.IsConstructCall() ? 0 : state.Unwrap(info.This());
  if (!info.IsConstructCall() && !bindings_receiver(state.session, slot, receiver, global)) {
    vm->ThrowException(Exception::TypeError(Lit(vm, "Illegal invocation")));
    return;
  }
  const Id argc = static_cast<Id>(info.Length());
  std::vector<std::uint64_t> ids(argc + 1, 0);
  if (!bindings_script_alloc(state.session, argc + 1, ids.data())) return;
  StoreValue(state, ctx, ids[0], info.This());
  for (Id i = 0; i < argc; ++i) StoreValue(state, ctx, ids[i + 1], info[i]);
  std::uint64_t run_id = 0;
  if (!bindings_script_enter(state.session, slot, state.RealmId(ctx), receiver, ids[0],
                             info.IsConstructCall(), argc ? ids.data() + 1 : nullptr, argc,
                             &run_id) ||
      !run_id) {
    for (auto id : ids) DeleteValue(state, ctx, id);
    return;
  }

  // Handle ReturnBind directly onto info.This() when constructing by observing
  // the return value or having Rust emit WrapNative / ReturnValue.
  Local<Value> out_value, thrown;
  bool threw = false;
  Local<Object> construct_this = info.IsConstructCall() ? info.This() : Local<Object>();
  if (spec.returns_promise) {
    TryCatch caught(vm);
    RunScriptLoop(state, ctx, run_id, construct_this, out_value, threw, thrown);
    if (caught.HasTerminated() || vm->IsExecutionTerminating()) return;
    if (threw) {
      state.ReturnPromise(info, thrown, true);
    } else if (caught.HasCaught()) {
      state.ReturnPromise(info, caught.Exception(), true);
    } else if (!out_value.IsEmpty() && out_value->IsPromise()) {
      info.GetReturnValue().Set(out_value);
    } else {
      state.ReturnPromise(info, out_value.IsEmpty() ? Local<Value>(Undefined(vm)) : out_value, false);
    }
    return;
  }
  RunScriptLoop(state, ctx, run_id, construct_this, out_value, threw, thrown);
  if (vm->IsExecutionTerminating()) return;
  if (threw) {
    vm->ThrowException(thrown);
  } else if (info.IsConstructCall()) {
    if (!out_value.IsEmpty() && out_value->IsObject() &&
        !state.Unwrap(info.This()) && state.Unwrap(out_value.As<Object>())) {
      info.GetReturnValue().Set(out_value);
    } else if (!out_value.IsEmpty() && out_value->IsObject()) {
      info.GetReturnValue().Set(out_value);
    }
  } else if (!out_value.IsEmpty()) {
    info.GetReturnValue().Set(out_value);
  }
}
}  // namespace pyv8c::bridge
