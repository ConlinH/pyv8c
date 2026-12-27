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
                               static_cast<PropertyAttribute>(v8::DontEnum | v8::ReadOnly))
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
// Proxy traps convert V8 property keys and descriptors into facts. Rust
// owns mutation validation and returns either false or the new mirror length.
struct Descriptor {
  Local<Value> value, get, set, writable, configurable, enumerable;
  bool Read(Local<Context> ctx, Local<Object> obj, Isolate* vm) {
    auto read = [&](Local<String> key, Local<Value>& result) {
      auto has = obj->HasOwnProperty(ctx, key);
      return !has.IsNothing() && (!has.FromJust() || obj->Get(ctx, key).ToLocal(&result));
    };
    return read(String::NewFromUtf8Literal(vm, "value"), value) &&
           read(String::NewFromUtf8Literal(vm, "get"), get) &&
           read(String::NewFromUtf8Literal(vm, "set"), set) &&
           read(String::NewFromUtf8Literal(vm, "writable"), writable) &&
           read(String::NewFromUtf8Literal(vm, "configurable"), configurable) &&
           read(String::NewFromUtf8Literal(vm, "enumerable"), enumerable);
  }
  bool Accessors() const { return !get.IsEmpty() || !set.IsEmpty(); }
  Id Facts() const {
    Id flags = Accessors() ? Accessor : 0;
    if (!writable.IsEmpty() && writable->IsFalse()) flags |= DescriptorFacts::ReadOnly;
    if (!configurable.IsEmpty()) flags |= configurable->IsTrue() ? Configurable : NonConfigurable;
    if (!enumerable.IsEmpty()) flags |= enumerable->IsTrue() ? Enumerable : NonEnumerable;
    return flags;
  }
  bool Define(Local<Context> ctx, Local<Object> target, Local<Name> key) const {
    auto apply = [&](PropertyDescriptor& desc) {
      if (!enumerable.IsEmpty()) desc.set_enumerable(enumerable->IsTrue());
      if (!configurable.IsEmpty()) desc.set_configurable(configurable->IsTrue());
      return target->DefineProperty(ctx, key, desc).FromMaybe(false);
    };
    if (Accessors()) {
      PropertyDescriptor desc(get, set);
      return apply(desc);
    }
    if (!writable.IsEmpty()) {
      PropertyDescriptor desc(value, writable->IsTrue());
      return apply(desc);
    }
    PropertyDescriptor desc(value);
    return apply(desc);
  }
};

enum class Mutation { Set, Define, Delete };
template <Mutation op>
void ObservableMutation(const Info& info) {
  auto* vm = info.GetIsolate();
  auto ctx = vm->GetCurrentContext();
  auto& state = Current(ctx);
  auto target = info[0].As<Array>();
  auto key = info[1].As<Name>();
  auto length_key = String::NewFromUtf8Literal(vm, "length");
  bool length = key->StrictEquals(length_key);
  Local<Uint32> index;
  Descriptor desc;
  if constexpr (op == Mutation::Define) {
    if (!desc.Read(ctx, info[2].As<Object>(), vm)) return;
  } else if constexpr (op == Mutation::Set) {
    desc.value = info[2];
  }
  if (!length && (key->IsSymbol() || !key->ToArrayIndex(ctx).ToLocal(&index))) {
    bool ok;
    if constexpr (op == Mutation::Define) ok = desc.Define(ctx, target, key);
    if constexpr (op == Mutation::Set) ok = target->Set(ctx, key, desc.value).FromMaybe(false);
    if constexpr (op == Mutation::Delete) ok = target->Delete(ctx, key).FromMaybe(false);
    return info.GetReturnValue().Set(ok);
  }
  auto meta = info.Data().As<Array>();
  Local<Value> slot, holder;
  if (!meta->Get(ctx, 0).ToLocal(&slot) || !meta->Get(ctx, 1).ToLocal(&holder)) return;
  auto value = desc.value.IsEmpty() ? Local<Value>(Undefined(vm)) : desc.value;
  double number = 0;
  if (length && op != Mutation::Delete && !desc.Accessors() &&
      !value->NumberValue(ctx).To(&number)) return;
  DataResult out;
  if (!bindings_observable_sync(state.session, slot.As<Uint32>()->Value(), state.RealmId(ctx),
                                state.Unwrap(holder.As<Object>()), length, op == Mutation::Delete,
                                length ? 0 : index->Value(), desc.Facts(), value->IsObject() ? state.Unwrap(value.As<Object>()) : 0, number, &out)) {
    vm->ThrowException(Exception::TypeError(String::NewFromUtf8Literal(vm, "Invalid array receiver")));
    return;
  }
  if (out.kind == DataReply::Throw) {
    auto err = state.Wrap(ctx, out.brand, out.handle);
    if (!err.IsEmpty()) vm->ThrowException(err);
    return;
  }
  if (out.kind == DataReply::TypeError || out.kind == DataReply::RangeError) {
    Local<String> msg;
    if (String::NewFromUtf8(vm, static_cast<const char*>(out.data), NewStringType::kNormal,
                            static_cast<int>(out.size)).ToLocal(&msg))
      vm->ThrowException(out.kind == DataReply::TypeError ? Exception::TypeError(msg)
                                                         : Exception::RangeError(msg));
    return;
  }
  if (out.kind != DataReply::Number) return info.GetReturnValue().Set(false);
  const bool ok = (length || op == Mutation::Delete)
      ? target->Set(ctx, length_key, Number::New(vm, out.number)).FromMaybe(false)
      : target->CreateDataProperty(ctx, index->Value(), value).FromMaybe(false);
  info.GetReturnValue().Set(ok);
}

void RejectFreeze(const Info& info) { info.GetReturnValue().Set(false); }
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
    Local<Value> fields[]{Integer::NewFromUnsigned(vm, slot), info.This()};
    auto meta = Array::New(vm, fields, 2);
    auto handler = Object::New(vm);
    Local<Function> fn_set, fn_def, fn_del, fn_prevent;
    if (!handler->SetPrototype(ctx, Null(vm)).FromMaybe(false) ||
        !Function::New(ctx, RejectFreeze, meta, 1, ConstructorBehavior::kThrow).ToLocal(&fn_prevent) ||
        !handler->CreateDataProperty(ctx, String::NewFromUtf8Literal(vm, "preventExtensions"), fn_prevent).FromMaybe(false) ||
        !Function::New(ctx, ObservableMutation<Mutation::Set>, meta, 3, ConstructorBehavior::kThrow).ToLocal(&fn_set) ||
        !Function::New(ctx, ObservableMutation<Mutation::Define>, meta, 3, ConstructorBehavior::kThrow).ToLocal(&fn_def) ||
        !Function::New(ctx, ObservableMutation<Mutation::Delete>, meta, 2, ConstructorBehavior::kThrow).ToLocal(&fn_del) ||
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
