#include "bridge/collections.h"
#include "bridge/data.h"
#include <stdexcept>

namespace pyv8c::bridge {
using namespace v8;
namespace {
State& Current(Local<Context> ctx) {
  return *static_cast<State*>(
      ctx->GetEmbedderData(State::kState).As<External>()->Value(kExternalPointerTypeTagDefault));
}
Local<Private> Source(Isolate* vm) {
  return Private::ForApi(vm, String::NewFromUtf8Literal(vm, "pyv8c.iterable"));
}

bool ReadItems(State& state, Local<Context> ctx, const Iteration& step, Local<Value>* pair) {
  auto* vm = state.vm;
  for (Id i = 0; i < step.count; ++i) {
    if (step.objects[i].handle) {
      auto wrapped = state.Wrap(ctx, step.objects[i].brand, step.objects[i].handle);
      if (wrapped.IsEmpty()) return false;
      pair[i] = wrapped;
    } else {
      auto item = step.items[i];
      Local<String> string;
      if (!String::NewFromUtf8(vm, item.size ? item.data : "", NewStringType::kNormal,
                               static_cast<int>(item.size))
               .ToLocal(&string))
        return false;
      pair[i] = string;
    }
  }
  return true;
}

void Next(const Info& info) {
  auto* vm = info.GetIsolate();
  auto ctx = vm->GetCurrentContext();
  auto& state = Current(ctx);
  auto id = state.Unwrap(info.This());
  Local<Value> source;
  Iteration step{};
  if (!id || !info.This()->GetPrivate(ctx, Source(vm)).ToLocal(&source) || !source->IsObject() ||
      !bindings_next(state.session, state.Unwrap(source.As<Object>()), id, &step)) {
    vm->ThrowException(Exception::TypeError(String::NewFromUtf8Literal(vm, "Illegal invocation")));
    return;
  }
  Local<Value> pair[2];
  if (!ReadItems(state, ctx, step, pair)) return;
  Local<Value> value = Undefined(vm);
  if (step.count == 1) value = pair[0];
  if (step.count == 2) value = Array::New(vm, pair, 2);
  Local<Name> fields[]{String::NewFromUtf8Literal(vm, "value"), String::NewFromUtf8Literal(vm, "done")};
  Local<Value> result[]{value, Boolean::New(vm, !step.count)};
  info.GetReturnValue().Set(Object::New(vm, Object::New(vm)->GetPrototype(), fields, result, 2));
}

// Cache a native iterator template per interface and Realm. The prototype is
// derived from the intrinsic, even when JS has replaced globalThis.Iterator.
Local<Object> Prototype(Local<Context> ctx, Local<String> tag) {
  auto* vm = v8::Isolate::GetCurrent();
  auto key = Private::ForApi(vm, tag);
  Local<Value> value;
  if (!ctx->Global()->GetPrivate(ctx, key).ToLocal(&value)) return {};
  if (value->IsObject()) return value.As<Object>();
  auto intrinsic = ObjectTemplate::New(vm);
  auto proto_key = String::NewFromUtf8Literal(vm, "proto");
  intrinsic->SetIntrinsicDataProperty(proto_key, kIteratorPrototype);
  Local<Object> holder;
  if (!intrinsic->NewInstance(ctx).ToLocal(&holder) || !holder->Get(ctx, proto_key).ToLocal(&value))
    return {};
  auto proto = Object::New(vm);
  auto name = String::NewFromUtf8Literal(vm, "next");
  Local<Function> next;
  if (!Function::New(ctx, Next, {}, 0, ConstructorBehavior::kThrow).ToLocal(&next)) return {};
  next->SetName(name);
  if (!proto->SetPrototype(ctx, value).FromMaybe(false) ||
      !proto->DefineOwnProperty(ctx, name, next, DontEnum).FromMaybe(false) ||
      !proto
           ->DefineOwnProperty(ctx, Symbol::GetToStringTag(vm), tag,
                               static_cast<PropertyAttribute>(DontEnum | ReadOnly))
           .FromMaybe(false) ||
      !ctx->Global()->SetPrivate(ctx, key, proto).FromMaybe(false))
    return {};
  return proto;
}

}  // namespace

void ReturnIterator(State& state, const Info& info, const DataReply& output) {
  auto* vm = state.vm;
  auto ctx = vm->GetCurrentContext();
  Local<String> tag;
  if (!String::NewFromTwoByte(vm, static_cast<const std::uint16_t*>(output.data),
                              NewStringType::kInternalized, static_cast<int>(output.size)).ToLocal(&tag)) {
    return bindings_release(state.session, output.handle);
  }
  auto prototype = Prototype(ctx, tag);
  auto type = ObjectTemplate::New(vm);
  type->SetInternalFieldCount(1);
  Local<Object> iterator;
  if (prototype.IsEmpty() || !type->NewInstance(ctx).ToLocal(&iterator) ||
      !iterator->SetPrototype(ctx, prototype).FromMaybe(false) ||
      !iterator->SetPrivate(ctx, Source(vm), info.This()).FromMaybe(false)) {
    return bindings_release(state.session, output.handle);
  }
  state.Bind(iterator, output.handle);
  info.GetReturnValue().Set(iterator);
}

void ForEach(State& state, const Info& info, std::uint64_t cursor) {
  struct Cursor {
    Session* session;
    std::uint64_t id;
    ~Cursor() { bindings_release(session, id); }
  } release{state.session, cursor};
  auto* vm = state.vm;
  auto ctx = vm->GetCurrentContext();
  auto source = state.Unwrap(info.This());
  for (;;) {
    HandleScope scope(vm);
    Iteration step{};
    if (!bindings_next(state.session, source, cursor, &step) || !step.count) return;
    Local<Value> pair[2];
    if (!ReadItems(state, ctx, step, pair)) return;
    Local<Value> args[]{pair[1], pair[0], info.This()};
    if (info[0].As<Function>()->Call(ctx, info[1], 3, args).IsEmpty()) return;
  }
}

namespace {
struct ObservableMeta {
  Id slot;
  std::uint64_t owner;
};

bool IsArrayIndex(Isolate* vm, Local<Value> key, std::uint32_t& out) {
  if (!key->IsString() && !key->IsNumber()) return false;
  auto ctx = vm->GetCurrentContext();
  Local<String> str;
  if (!key->ToString(ctx).ToLocal(&str)) return false;
  if (!str->Length()) return false;
  String::Utf8Value utf8(vm, str);
  if (!*utf8) return false;
  std::uint64_t val = 0;
  for (int i = 0; i < utf8.length(); ++i) {
    char c = (*utf8)[i];
    if (c < '0' || c > '9') return false;
    if (i == 0 && c == '0' && utf8.length() > 1) return false;
    val = val * 10 + static_cast<unsigned>(c - '0');
    if (val >= 0xffffffffu) return false;
  }
  out = static_cast<std::uint32_t>(val);
  return true;
}

bool SyncObservable(State& state, Local<Context> ctx, Local<Object> holder, Local<Array> backing,
                    Id slot, std::uint64_t owner, std::uint32_t new_len,
                    bool has_override, std::uint32_t override_idx, Local<Value> override_val) {
  auto* vm = state.vm;
  std::vector<std::uint64_t> handles;
  handles.reserve(new_len);
  for (std::uint32_t i = 0; i < new_len; ++i) {
    Local<Value> item;
    if (has_override && i == override_idx) {
      item = override_val;
    } else if (!backing->Get(ctx, i).ToLocal(&item)) {
      return false;
    }
    auto id = item->IsObject() ? state.Unwrap(item.As<Object>()) : 0;
    if (!id) {
      vm->ThrowException(Exception::TypeError(String::NewFromUtf8Literal(vm, "Invalid array element type")));
      return false;
    }
    handles.push_back(id);
  }
  DataResult out;
  if (!bindings_observable_sync(state.session, slot, state.RealmId(ctx), owner,
                                handles.data(), handles.size(), &out)) {
    vm->ThrowException(Exception::TypeError(String::NewFromUtf8Literal(vm, "Failed to update array")));
    return false;
  }
  if (out.kind == DataReply::Throw) {
    auto err = state.Wrap(ctx, out.brand, out.handle);
    if (!err.IsEmpty()) vm->ThrowException(err);
    return false;
  }
  if (out.kind == DataReply::TypeError) {
    Local<String> msg;
    if (String::NewFromUtf8(vm, static_cast<const char*>(out.data), NewStringType::kNormal,
                            static_cast<int>(out.size)).ToLocal(&msg))
      vm->ThrowException(Exception::TypeError(msg));
    return false;
  }
  // Keep owner reference alive via holder private array mirror.
  (void)holder;
  return true;
}

bool ReadMeta(Local<Context> ctx, Local<Object> data_obj, Id& slot, std::uint64_t& owner,
              Local<Object>& holder) {
  Local<Value> s_val, o_val, h_val;
  if (!data_obj->Get(ctx, 0).ToLocal(&s_val) || !data_obj->Get(ctx, 1).ToLocal(&o_val) ||
      !data_obj->Get(ctx, 2).ToLocal(&h_val) || !h_val->IsObject())
    return false;
  slot = s_val.As<Uint32>()->Value();
  owner = o_val.As<BigInt>()->Uint64Value();
  holder = h_val.As<Object>();
  return true;
}

void ObservableSet(const Info& info) {
  auto* vm = info.GetIsolate();
  auto ctx = vm->GetCurrentContext();
  auto& state = Current(ctx);
  auto target = info[0].As<Array>();
  auto prop = info[1];
  auto val = info[2];
  Id slot = 0;
  std::uint64_t owner = 0;
  Local<Object> holder;
  if (!ReadMeta(ctx, info.Data().As<Object>(), slot, owner, holder)) return;
  std::uint32_t idx = 0;
  if (prop->IsString() && prop.As<String>()->StringEquals(String::NewFromUtf8Literal(vm, "length"))) {
    std::uint32_t new_len = 0;
    if (!val->Uint32Value(ctx).To(&new_len)) return;
    if (!SyncObservable(state, ctx, holder, target, slot, owner, new_len, false, 0, {})) return;
    auto ok = target->Set(ctx, prop, Integer::NewFromUnsigned(vm, new_len)).FromMaybe(false);
    info.GetReturnValue().Set(ok);
    return;
  }
  if (IsArrayIndex(vm, prop, idx)) {
    std::uint32_t len = target->Length();
    if (idx > len) {
      vm->ThrowException(Exception::TypeError(String::NewFromUtf8Literal(vm, "Sparse index not allowed")));
      return;
    }
    std::uint32_t new_len = idx == len ? len + 1 : len;
    if (!SyncObservable(state, ctx, holder, target, slot, owner, new_len, true, idx, val)) return;
    auto ok = target->CreateDataProperty(ctx, idx, val).FromMaybe(false);
    info.GetReturnValue().Set(ok);
    return;
  }
  auto ok = target->Set(ctx, prop, val).FromMaybe(false);
  info.GetReturnValue().Set(ok);
}

void ObservableDefine(const Info& info) {
  auto* vm = info.GetIsolate();
  auto ctx = vm->GetCurrentContext();
  auto& state = Current(ctx);
  auto target = info[0].As<Array>();
  auto prop = info[1];
  auto desc = info[2];
  Id slot = 0;
  std::uint64_t owner = 0;
  Local<Object> holder;
  if (!ReadMeta(ctx, info.Data().As<Object>(), slot, owner, holder)) return;
  if (!desc->IsObject()) return info.GetReturnValue().Set(false);
  Local<Value> val;
  if (!desc.As<Object>()->Get(ctx, String::NewFromUtf8Literal(vm, "value")).ToLocal(&val)) return;
  std::uint32_t idx = 0;
  if (prop->IsString() && prop.As<String>()->StringEquals(String::NewFromUtf8Literal(vm, "length"))) {
    std::uint32_t new_len = 0;
    if (!val->Uint32Value(ctx).To(&new_len)) return;
    if (!SyncObservable(state, ctx, holder, target, slot, owner, new_len, false, 0, {})) return;
    info.GetReturnValue().Set(target->Set(ctx, prop, Integer::NewFromUnsigned(vm, new_len)).FromMaybe(false));
    return;
  }
  if (IsArrayIndex(vm, prop, idx)) {
    std::uint32_t len = target->Length();
    if (idx > len) {
      vm->ThrowException(Exception::TypeError(String::NewFromUtf8Literal(vm, "Sparse index not allowed")));
      return;
    }
    std::uint32_t new_len = idx == len ? len + 1 : len;
    if (!SyncObservable(state, ctx, holder, target, slot, owner, new_len, true, idx, val)) return;
    info.GetReturnValue().Set(target->CreateDataProperty(ctx, idx, val).FromMaybe(false));
    return;
  }
  info.GetReturnValue().Set(true);
}

void ObservableDelete(const Info& info) {
  auto* vm = info.GetIsolate();
  auto ctx = vm->GetCurrentContext();
  auto& state = Current(ctx);
  auto target = info[0].As<Array>();
  auto prop = info[1];
  Id slot = 0;
  std::uint64_t owner = 0;
  Local<Object> holder;
  if (!ReadMeta(ctx, info.Data().As<Object>(), slot, owner, holder)) return;
  std::uint32_t idx = 0;
  if (IsArrayIndex(vm, prop, idx)) {
    std::uint32_t len = target->Length();
    if (len > 0 && idx == len - 1) {
      if (!SyncObservable(state, ctx, holder, target, slot, owner, len - 1, false, 0, {})) return;
      auto ok = target->Delete(ctx, idx).FromMaybe(false) &&
                target->Set(ctx, String::NewFromUtf8Literal(vm, "length"),
                            Integer::NewFromUnsigned(vm, len - 1)).FromMaybe(false);
      info.GetReturnValue().Set(ok);
      return;
    }
    if (idx < len) {
      info.GetReturnValue().Set(false);
      return;
    }
  }
  info.GetReturnValue().Set(target->Delete(ctx, prop).FromMaybe(false));
}
}  // namespace

void ReturnObservableArray(State& state, const Info& info, Id slot, const DataReply& out) {
  auto* vm = state.vm;
  auto ctx = vm->GetCurrentContext();
  auto key = Private::ForApi(vm, state.Text(state.view.slots[slot].member));
  Local<Value> existing;
  if (!info.This()->GetPrivate(ctx, key).ToLocal(&existing)) return;
  Local<Array> backing;
  Local<Proxy> proxy;
  if (existing->IsArray()) {
    auto pair = existing.As<Array>();
    Local<Value> p_val, b_val;
    if (!pair->Get(ctx, 0).ToLocal(&p_val) || !pair->Get(ctx, 1).ToLocal(&b_val)) return;
    proxy = p_val.As<Proxy>();
    backing = b_val.As<Array>();
  } else {
    backing = Array::New(vm);
    auto meta = Array::New(vm, 3);
    if (!meta->Set(ctx, 0, Integer::NewFromUnsigned(vm, slot)).FromMaybe(false) ||
        !meta->Set(ctx, 1, BigInt::NewFromUnsigned(vm, state.Unwrap(info.This()))).FromMaybe(false) ||
        !meta->Set(ctx, 2, info.This()).FromMaybe(false))
      return;
    auto handler = Object::New(vm);
    Local<Function> fn_set, fn_def, fn_del;
    if (!Function::New(ctx, ObservableSet, meta, 3, ConstructorBehavior::kThrow).ToLocal(&fn_set) ||
        !Function::New(ctx, ObservableDefine, meta, 3, ConstructorBehavior::kThrow).ToLocal(&fn_def) ||
        !Function::New(ctx, ObservableDelete, meta, 2, ConstructorBehavior::kThrow).ToLocal(&fn_del) ||
        !handler->CreateDataProperty(ctx, String::NewFromUtf8Literal(vm, "set"), fn_set).FromMaybe(false) ||
        !handler->CreateDataProperty(ctx, String::NewFromUtf8Literal(vm, "defineProperty"), fn_def).FromMaybe(false) ||
        !handler->CreateDataProperty(ctx, String::NewFromUtf8Literal(vm, "deleteProperty"), fn_del).FromMaybe(false) ||
        !Proxy::New(ctx, backing, handler).ToLocal(&proxy))
      return;
    Local<Value> pair[]{proxy, backing};
    if (!info.This()->SetPrivate(ctx, key, Array::New(vm, pair, 2)).FromMaybe(false)) return;
  }
  // Sync backing contents from Rust snapshot.
  const auto new_len = static_cast<std::uint32_t>(out.size);
  const auto* items = static_cast<const DataObject*>(out.data);
  if (!backing->Set(ctx, String::NewFromUtf8Literal(vm, "length"),
                    Integer::NewFromUnsigned(vm, new_len)).FromMaybe(false))
    return;
  for (std::uint32_t i = 0; i < new_len; ++i) {
    auto wrapped = state.Wrap(ctx, items[i].brand, items[i].handle);
    if (wrapped.IsEmpty() || !backing->CreateDataProperty(ctx, i, wrapped).FromMaybe(false)) return;
  }
  info.GetReturnValue().Set(proxy);
}

}  // namespace pyv8c::bridge
