// V8's failed access checks use a different handler set from ordinary
// interceptors. Never read a property or a function off the foreign object.
#include "bridge/state.h"
#include <stdexcept>
#include <type_traits>

namespace pyv8c::bridge {
namespace {
using namespace v8;
using Probe = TraceProperty;
using Row = RemoteProperty;

bool Access(Local<Context> caller, Local<Object> holder, Local<Value>) {
  Local<Context> target;
  return holder->GetCreationContext().ToLocal(&target) &&
         caller->GetSecurityToken() == target->GetSecurityToken();
}

// Some V8 operations (notably define/delete) fail before an interceptor
// receives them. Use the caller's Realm for the exception in both paths.
void FailedAccess(Local<Object>, AccessType, Local<Value>) {
  auto* vm = Isolate::GetCurrent();
  Local<Context> caller;
  if (auto* state = Owner(vm->GetCurrentContext()->Global(), caller)) state->DenyAccess();
}

Local<Name> Key(State& state, const Row& row) {
  switch (row.symbol) {
    case Row::Tag:
      return Symbol::GetToStringTag(state.vm);
    case Row::HasInstance:
      return Symbol::GetHasInstance(state.vm);
    case Row::Spreadable:
      return Symbol::GetIsConcatSpreadable(state.vm);
    default:
      return state.Text(row.name);
  }
}

Id SymbolId(Isolate* vm, Local<Name> key) {
  if (key->IsString()) return Row::StringKey;
  if (key == Symbol::GetToStringTag(vm)) return Row::Tag;
  if (key == Symbol::GetHasInstance(vm)) return Row::HasInstance;
  if (key == Symbol::GetIsConcatSpreadable(vm)) return Row::Spreadable;
  return Row::Unknown;
}

// Cache only templates in the Isolate. GetFunction supplies stable identity
// within each caller Realm without retaining any target Context.
MaybeLocal<Function> FunctionFor(State& state, const Row& row, Id slot) {
  auto* vm = state.vm;
  auto& entry = state.remote_templates[slot];
  if (entry.IsEmpty()) {
    auto name = state.Text(row.name);
    if (slot == row.getter) name = String::Concat(vm, String::NewFromUtf8Literal(vm, "get "), name);
    if (slot == row.setter) name = String::Concat(vm, String::NewFromUtf8Literal(vm, "set "), name);
    auto fn = FunctionTemplate::New(vm, state.Callback(slot), Integer::NewFromUnsigned(vm, slot), {},
                                    slot == row.setter ? 1 : row.length, ConstructorBehavior::kThrow);
    fn->SetClassName(name);
    entry.Reset(vm, fn);
  }
  return entry.Get(vm)->GetFunction(vm->GetCurrentContext());
}

MaybeLocal<Value> Read(State& state, const Row& row, Local<Object> receiver, bool describe) {
  auto* vm = state.vm;
  auto ctx = vm->GetCurrentContext();
  Local<Value> value = Undefined(vm);
  if (row.getter != absent || row.setter != absent) {
    Local<Function> getter, setter;
    if (row.getter != absent && !FunctionFor(state, row, row.getter).ToLocal(&getter)) return {};
    if (!describe) return getter->Call(ctx, receiver, 0, nullptr);
    if (row.setter != absent && !FunctionFor(state, row, row.setter).ToLocal(&setter)) return {};
    Local<Name> keys[] = {String::NewFromUtf8Literal(vm, "get"), String::NewFromUtf8Literal(vm, "set"),
                          String::NewFromUtf8Literal(vm, "enumerable"),
                          String::NewFromUtf8Literal(vm, "configurable")};
    Local<Value> values[] = {
        getter.IsEmpty() ? value : getter.As<Value>(), setter.IsEmpty() ? value : setter.As<Value>(),
        Boolean::New(vm, !(row.flags & DontEnum)), Boolean::New(vm, !(row.flags & DontDelete))};
    return Object::New(vm, Null(vm), keys, values, std::size(keys));
  }
  if (row.method != absent) {
    if (!FunctionFor(state, row, row.method).ToLocal(&value)) return {};
  } else if (row.target) {
    auto child = state.FindContext(row.target);
    if (child.IsEmpty()) return {};
    value = child->Global();
  }
  if (describe) return Descriptor(vm, value, row.flags);
  return value;
}

template <class K>
struct Remote {
  static constexpr bool named = std::is_same_v<K, Local<Name>>;
  template <Probe::Kind op, class T>
  static Intercepted Dispatch(K key, const PropertyCallbackInfo<T>& info, Local<Value> input = {}) try {
    auto* vm = info.GetIsolate();
    auto caller = vm->GetCurrentContext();
    Local<Context> ctx, current;
    auto* state = Owner(info.Holder(), ctx);
    if (!state || Owner(caller->Global(), current) != state) return Intercepted::kNo;
    auto brand = info.Data().template As<Uint32>()->Value();
    Local<Name> name;
    if constexpr (named)
      name = key;
    else {
      Local<String> text;
      if (!Integer::NewFromUnsigned(vm, key)->ToString(caller).ToLocal(&text)) return Intercepted::kYes;
      name = text;
    }
    Id symbol = SymbolId(vm, name);
    String::Value text(vm, symbol ? String::Empty(vm) : name.As<String>());
    Row row{};
    if (!bindings_remote(state->session, state->RealmId(ctx), brand, op, symbol, *text, text.length(),
                         &row)) {
      // Key enumeration uses the query hook to filter out non-enumerable
      // names. Only a direct failed access should raise an exception.
      if constexpr (op == Probe::Has) return Intercepted::kNo;
      state->DenyAccess();
      return Intercepted::kYes;
    }
    auto receiver = brand == state->view.global ? ctx->Global() : info.Holder();
    if constexpr (op == Probe::Has) {
      info.GetReturnValue().Set(Integer::New(vm, row.flags));
    } else if constexpr (op == Probe::Set) {
      Local<Function> setter;
      if (FunctionFor(*state, row, row.setter).ToLocal(&setter) &&
          !setter->Call(caller, receiver, 1, &input).IsEmpty())
        info.GetReturnValue().Set(true);
    } else if constexpr (op == Probe::Get || op == Probe::Descriptor) {
      Local<Value> result;
      if (Read(*state, row, receiver, op == Probe::Descriptor).ToLocal(&result))
        info.GetReturnValue().Set(result);
    }
    return Intercepted::kYes;
  } catch (...) {
    auto* vm = info.GetIsolate();
    if (!vm->IsExecutionTerminating())
      vm->ThrowException(Exception::Error(String::NewFromUtf8Literal(vm, "Native access check failed")));
    return Intercepted::kYes;
  }

  static Intercepted Get(K k, const PropertyCallbackInfo<Value>& info) {
    return Dispatch<Probe::Get>(k, info);
  }
  static Intercepted Set(K k, Local<Value> v, const PropertyCallbackInfo<Boolean>& info) {
    return Dispatch<Probe::Set>(k, info, v);
  }
  static Intercepted Has(K k, const PropertyCallbackInfo<Integer>& info) {
    return Dispatch<Probe::Has>(k, info);
  }
  static Intercepted Describe(K k, const PropertyCallbackInfo<Value>& info) {
    return Dispatch<Probe::Descriptor>(k, info);
  }
  static Intercepted Delete(K k, const PropertyCallbackInfo<Boolean>& info) {
    return Dispatch<Probe::Delete>(k, info);
  }
  static Intercepted Define(K k, const PropertyDescriptor&, const PropertyCallbackInfo<Boolean>& info) {
    return Dispatch<Probe::Define>(k, info);
  }
  static void Keys(const PropertyCallbackInfo<Array>& info) {
    Local<Context> target;
    auto* state = Owner(info.Holder(), target);
    if (!state) return;
    auto brand = info.Data().As<Uint32>()->Value();
    size_t count = 0;
    const auto* rows = bindings_remote_keys(state->session, brand, &count);
    if constexpr (!named)
      count =
          brand == state->view.global ? bindings_child(state->session, state->RealmId(target), absent) : 0;
    Local<Array> keys;
    Id i = 0;
    if (Array::New(state->vm->GetCurrentContext(), count, [&]() -> MaybeLocal<Value> {
          if constexpr (named)
            return Key(*state, rows[i++]);
          else
            return Integer::NewFromUnsigned(state->vm, i++);
        }).ToLocal(&keys))
      info.GetReturnValue().Set(keys);
  }
};
}  // namespace

void State::DenyAccess() try {
  if (vm->IsExecutionTerminating()) return;
  ServiceReply out{};
  if (!bindings_access_error(session, &out)) throw std::logic_error("Missing access exception");
  auto error = Wrap(vm->GetCurrentContext(), out.brand, out.handle);
  if (!error.IsEmpty()) vm->ThrowException(error);
} catch (...) {
  if (!vm->IsExecutionTerminating())
    vm->ThrowException(v8::Exception::Error(v8::String::NewFromUtf8Literal(vm, "Access check failed")));
}

void State::Protect(v8::Local<v8::ObjectTemplate> instance, Id brand) {
  if (brand == view.global) vm->SetFailedAccessCheckCallbackFunction(FailedAccess);
  using N = Remote<v8::Local<v8::Name>>;
  using I = Remote<Id>;
  auto data = v8::Integer::NewFromUnsigned(vm, brand);
  instance->SetAccessCheckCallbackAndHandler(
      Access,
      v8::NamedPropertyHandlerConfiguration(N::Get, N::Set, N::Has, N::Delete, N::Keys, N::Define,
                                            N::Describe, data),
      v8::IndexedPropertyHandlerConfiguration(I::Get, I::Set, I::Has, I::Delete, I::Keys, I::Define,
                                              I::Describe, data));
}
}  // namespace pyv8c::bridge
