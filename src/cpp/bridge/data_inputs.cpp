#include "bridge/data.h"
#include "bridge/clone.h"
#include <bit>
#include <cmath>
#include <limits>

namespace pyv8c::bridge {
namespace {
using namespace v8;
using Consume = std::function<bool(Local<Value>)>;

Local<String> Key(Isolate* vm, const char* key) {
  return String::NewFromUtf8(vm, key, NewStringType::kInternalized).ToLocalChecked();
}

bool Invalid(Isolate* vm, const char* reason) {
  vm->ThrowException(Exception::TypeError(Key(vm, reason)));
  return false;
}

bool Iterate(Local<Context> ctx, Local<Value> value, Local<Value> method, const Consume& consume) {
  auto* vm = Isolate::GetCurrent();
  if (!method->IsFunction()) return Invalid(vm, "Expected an iterable");
  Local<Value> iterator, next;
  if (!method.As<Function>()->Call(ctx, value, 0, nullptr).ToLocal(&iterator)) return false;
  if (!iterator->IsObject()) return Invalid(vm, "Expected an iterator");
  if (!iterator.As<Object>()->Get(ctx, Key(vm, "next")).ToLocal(&next)) return false;
  if (!next->IsFunction()) return Invalid(vm, "Expected an iterator next method");
  for (;;) {
    HandleScope scope(vm);
    Local<Value> item, done, element;
    if (!next.As<Function>()->Call(ctx, iterator, 0, nullptr).ToLocal(&item)) return false;
    if (!item->IsObject()) return Invalid(vm, "Expected an iterator result");
    if (!item.As<Object>()->Get(ctx, Key(vm, "done")).ToLocal(&done)) return false;
    if (done->BooleanValue(vm)) return true;
    if (!item.As<Object>()->Get(ctx, Key(vm, "value")).ToLocal(&element) || !consume(element)) return false;
  }
}

// JS conversions can recursively invoke a binding. Only the immutable plan is
// borrowed here. Keep input objects alive across iteration and acquire byte
// spans after the last possible getter, never during user code.
class Arguments {
 public:
  Arguments(State& state, DataResult& out)
      : state_(state), out_(out), vm_(state.vm), ctx_(vm_->GetCurrentContext()) {}
  bool Read(std::span<const Parameter> params, const Info& info);
  void Graph(Id slot, Id realm, std::span<const Parameter> params, const Info& info);
  std::vector<DataArg> args;

 private:
  using P = Parameter;
  State& state_;
  DataResult& out_;
  Isolate* vm_;
  Local<Context> ctx_;
  Local<Array> roots_;
  std::vector<std::vector<std::uint16_t>> strings_;
  std::vector<std::vector<std::uint8_t>> blobs_;

  std::span<const P> Children(const P& p) const {
    return {state_.view.parameters + p.reserved_field, p.flags >> 16};
  }
  bool Root(Local<Value> value) {
    return roots_->CreateDataProperty(ctx_, roots_->Length(), value).FromMaybe(false);
  }
  bool Text(Local<Value> input, bool byte_string = false) {
    Local<String> s;
    if (!input->ToString(ctx_).ToLocal(&s)) return false;
    const auto n = static_cast<Id>(s->Length());
    auto& text = strings_.emplace_back(n);
    if (n) s->Write(vm_, 0, n, text.data());
    if (byte_string) {
      for (const auto unit : text) if (unit > 255) return Invalid(vm_, "Expected a ByteString");
    }
    args.push_back({DataArg::Text, n, 0, text.data()});
    return true;
  }
  void Push(DataArg::Tag type, std::uint64_t payload = 0) {
    args.push_back({type, 0, payload, nullptr});
  }
  bool Sequence(const P&, Local<Value>, Local<Value> method = {});
  bool Record(const P&, Local<Object>);
  bool Choice(const P&, Local<Value>);
  bool Convert(const P&, Local<Value>);
  bool ReadParams(std::span<const P>, const Info&);
  bool Buffer(Local<Value>, DataArg&);
};

bool MatchesTypedView(Local<Value> value, Id kind) {
  switch (kind) {
    case absent: return value->IsArrayBufferView();
    case 1: return value->IsUint8Array();
    case 2: return value->IsUint8ClampedArray();
    case 3: return value->IsFloat32Array();
    case 4: return value->IsFloat64Array();
    default: return false;
  }
}

bool Arguments::Sequence(const P& p, Local<Value> value, Local<Value> method) {
  auto index = args.size();
  Push(DataArg::Group);
  if (value->IsUndefined() && (p.flags & P::Optional)) return true;
  const auto& item = Children(p).front();
  auto consume = [&](Local<Value> element) { return Convert(item, element); };
  const bool ok = method.IsEmpty() ? Each(ctx_, value, consume)
                                   : Iterate(ctx_, value, method, consume);
  args[index].payload = args.size() - index - 1;
  return ok;
}

bool Arguments::Record(const P& p, Local<Object> object) {
  auto fields = Children(p);
  auto start = args.size();
  Push(DataArg::Group);
  Local<Array> keys;
  if (!object->GetOwnPropertyNames(ctx_, ALL_PROPERTIES, KeyConversionMode::kConvertToString).ToLocal(&keys))
    return false;
  for (Id i = 0; i < keys->Length(); ++i) {
    HandleScope scope(vm_);
    // Earlier getters may delete later properties or change enumerability.
    Local<Value> key, descriptor, enumerable, item;
    if (!keys->Get(ctx_, i).ToLocal(&key) ||
        !object->GetOwnPropertyDescriptor(ctx_, key.As<Name>()).ToLocal(&descriptor)) return false;
    if (descriptor->IsUndefined()) continue;
    if (!descriptor.As<Object>()->Get(ctx_, Key(vm_, "enumerable")).ToLocal(&enumerable)) return false;
    if (!enumerable->BooleanValue(vm_)) continue;
    auto entry = args.size();
    Push(DataArg::Group);
    if (!Convert(fields[0], key) || !object->Get(ctx_, key).ToLocal(&item) || !Convert(fields[1], item))
      return false;
    args[entry].payload = args.size() - entry - 1;
  }
  args[start].payload = args.size() - start - 1;
  return true;
}

bool Arguments::Choice(const P& p, Local<Value> value) {
  const P* fallback = nullptr;
  const P* num_fallback = nullptr;
  const P* dict_arm = nullptr;
  for (auto& arm : Children(p)) {
    if (arm.kind == P::Text || arm.kind == P::ByteString) fallback = &arm;
    if (arm.kind == P::Number) num_fallback = &arm;
    if (arm.kind == P::Dictionary && (arm.flags & P::Optional)) dict_arm = &arm;
    if (arm.kind == P::Number && value->IsNumber()) return Convert(arm, value);
    if (!value->IsObject()) continue;
    auto object = value.As<Object>();
    switch (arm.kind) {
      case P::Dictionary: {
        auto start = args.size();
        Push(DataArg::Group);
        if (!Convert(arm, value)) return false;
        args[start].payload = args.size() - start - 1;
        return true;
      }
      case P::Native: {
        auto id = state_.Unwrap(object);
        if (id && bindings_is_native(state_.session, id, arm.reserved_field)) {
          Push(DataArg::Handle, id);
          return Root(object);
        }
        break;
      }
      case P::Sequence: {
        Local<Value> iterator;
        if (!object->Get(ctx_, Symbol::GetIterator(vm_)).ToLocal(&iterator)) return false;
        if (!iterator->IsNullOrUndefined()) return Sequence(arm, value, iterator);
        break;
      }
      case P::Record: return Record(arm, object);
      case P::ArrayBuffer: if (value->IsArrayBuffer()) return Convert(arm, value); break;
      case P::View: if (value->IsArrayBufferView()) return Convert(arm, value); break;
      default: break;
    }
  }
  if (value->IsNullOrUndefined() && dict_arm) {
    auto start = args.size();
    Push(DataArg::Group);
    if (!Convert(*dict_arm, value)) return false;
    args[start].payload = args.size() - start - 1;
    return true;
  }
  if (fallback) return Convert(*fallback, value);
  if (value->IsUndefined() && (p.flags & P::Optional)) {
    Push(DataArg::Missing);
    return true;
  }
  if (num_fallback) return Convert(*num_fallback, value);
  return Invalid(vm_, "Value does not match a supported union member");
}

bool Arguments::Convert(const P& p, Local<Value> value) {
  if ((p.flags & P::Nullable) && p.kind == P::Native && value->IsNull()) {
    Push(DataArg::Handle);
    return true;
  }
  if (((p.flags & P::Missing) && value->IsUndefined()) ||
      ((p.flags & P::Nullable) && value->IsNullOrUndefined())) {
    Push(DataArg::Missing);
    return true;
  }
  switch (p.kind) {
    case P::Json: {
      Local<String> text;
      if (!JSON::Stringify(ctx_, value).ToLocal(&text)) return false;
      if (text->StringEquals(Key(vm_, "undefined"))) return Invalid(vm_, "Expected a JSON value");
      return Text(text);
    }
    case P::Dictionary: {
      if (!value->IsNullOrUndefined() && !value->IsObject()) return Invalid(vm_, "Expected a dictionary");
      for (auto& field : Children(p)) {
        Local<Value> item = Undefined(vm_);
        if (value->IsObject() && !value.As<Object>()->Get(ctx_, state_.Text(field.name)).ToLocal(&item)) return false;
        if (!Convert(field, item)) return false;
      }
      return true;
    }
    case P::Enumeration: {
      Local<String> name;
      if (!value->IsUndefined() && !value->ToString(ctx_).ToLocal(&name)) return false;
      Id index = 0;
      for (auto& option : Children(p)) {
        if (name.IsEmpty() ? (option.flags & P::Optional) != 0 : name->StringEquals(state_.Text(option.name))) {
          Push(DataArg::Enum, index);
          return true;
        }
        ++index;
      }
      if (p.flags & P::Permissive) {
        Push(DataArg::Missing);
        return true;
      }
      return Invalid(vm_, "Invalid enumeration value");
    }
    case P::Sequence: return Sequence(p, value);
    case P::Union: return Choice(p, value);
    case P::Record:
      return value->IsObject() ? Record(p, value.As<Object>()) : Invalid(vm_, "Expected a record");
    case P::Number:
    case P::ByteString:
    case P::Text: {
      if (value->IsUndefined()) {
        if (p.reserved_field != absent) value = state_.Text(p.reserved_field);
        else if (p.flags & P::Optional) {
          Push(DataArg::Missing);
          return true;
        }
      }
      if (p.kind != P::Number) return Text(value, p.kind == P::ByteString);
      double n;
      if (!value->NumberValue(ctx_).To(&n)) return false;
      if (p.flags & P::FiniteFloat) n = static_cast<float>(n);
      if ((p.flags & (P::FiniteFloat | P::FiniteDouble)) && !std::isfinite(n))
        return Invalid(vm_, "Expected a finite number");
      Push(DataArg::Number, std::bit_cast<std::uint64_t>(n));
      return true;
    }
    case P::Boolean:
      Push(DataArg::Boolean, value->BooleanValue(vm_));
      return true;
    case P::ArrayBuffer:
    case P::View: {
      if (p.flags & P::MutableView) {
        if (!value->IsArrayBufferView()) return Invalid(vm_, "Expected an ArrayBufferView");
        auto view = value.As<ArrayBufferView>();
        auto buffer = view->Buffer();
        if (buffer->IsSharedArrayBuffer() || buffer->WasDetached())
          return Invalid(vm_, "Unsupported buffer source");
        const bool is_int = value->IsInt8Array() || value->IsUint8Array() || value->IsUint8ClampedArray() ||
                            value->IsInt16Array() || value->IsUint16Array() || value->IsInt32Array() ||
                            value->IsUint32Array() || value->IsBigInt64Array() || value->IsBigUint64Array();
        out_.view = view;
        Push(DataArg::Boolean, is_int ? 1 : 0);
        Push(DataArg::Number, std::bit_cast<std::uint64_t>(static_cast<double>(view->ByteLength())));
        return true;
      }
      if (p.kind == P::View ? !MatchesTypedView(value, p.reserved_field) : !value->IsArrayBuffer())
        return Invalid(vm_, "Expected a buffer source");
      auto buffer = p.kind == P::View ? value.As<ArrayBufferView>()->Buffer() : value.As<ArrayBuffer>();
      if (buffer->IsSharedArrayBuffer() || (!(p.flags & P::Resizable) && buffer->IsResizableByUserJavaScript()))
        return Invalid(vm_, "Unsupported buffer source");
      if (p.kind == P::View && (p.flags & P::CaptureView)) out_.view = value.As<ArrayBufferView>();
      Push(DataArg::Bytes, roots_->Length());
      return Root(value);
    }
    case P::Native: {
      auto obj = value->IsObject() ? value.As<Object>() : Local<Object>();
      auto id = !obj.IsEmpty() ? state_.Unwrap(obj) : 0;
      if (!id || !bindings_is_native(state_.session, id, p.reserved_field))
        return Invalid(vm_, "Expected a native object");
      Push(DataArg::Handle, id);
      if (!Root(value)) return false;
      if (p.flags & P::ReadInternalView) {
        if (obj->InternalFieldCount() < 2) return Invalid(vm_, "Missing attached view");
        Local<Value> iv = obj->GetInternalField(1).As<Value>();
        if (!iv->IsArrayBufferView()) return Invalid(vm_, "Expected an attached view");
        auto buffer = iv.As<ArrayBufferView>()->Buffer();
        if (buffer->IsSharedArrayBuffer() || buffer->WasDetached())
          return Invalid(vm_, "Unsupported buffer source");
        Push(DataArg::Bytes, roots_->Length());
        return Root(iv);
      }
      return true;
    }
    case P::WriteBack: {
      if (!value->IsUint8Array()) return Invalid(vm_, "Expected a Uint8Array");
      auto target = value.As<Uint8Array>();
      if (target->Buffer()->IsSharedArrayBuffer() || target->Buffer()->IsResizableByUserJavaScript())
        return Invalid(vm_, "Expected a fixed length Uint8Array");
      out_.destination = target;
      out_.fields = Children(p).data();
      Push(DataArg::Number, std::bit_cast<std::uint64_t>(static_cast<double>(target->Length())));
      return true;
    }
    case P::AnyNull: {
      auto encoded = CloneEncode(state_, ctx_, value);
      if (!encoded) return false;
      auto& slot = blobs_.emplace_back(std::move(*encoded));
      args.push_back({DataArg::Serialized, static_cast<Id>(slot.size()), 0, slot.empty() ? nullptr : slot.data()});
      return true;
    }
    case P::Callable:
      if (!value->IsFunction()) return Invalid(vm_, "Expected a function");
      out_.callback = value.As<Function>();
      return true;
    case P::Object:
      if (!value->IsObject()) return Invalid(vm_, "Expected an object");
      return Root(value);
    default: return Invalid(vm_, "Invalid argument conversion");
  }
}

bool Arguments::Buffer(Local<Value> input, DataArg& out) {
  const bool view = input->IsArrayBufferView();
  auto buffer = view ? input.As<ArrayBufferView>()->Buffer() : input.As<ArrayBuffer>();
  const auto offset = view ? input.As<ArrayBufferView>()->ByteOffset() : 0;
  const auto n = view ? input.As<ArrayBufferView>()->ByteLength() : buffer->ByteLength();
  if (n > std::numeric_limits<Id>::max() || offset > buffer->ByteLength() || n > buffer->ByteLength() - offset)
    return Invalid(vm_, "Invalid BufferSource range");
  out = {DataArg::Bytes, static_cast<Id>(n), 0,
         n ? static_cast<const std::uint8_t*>(buffer->Data()) + offset : nullptr};
  return true;
}

void Arguments::Graph(Id slot, Id realm, std::span<const P> params, const Info& info) {
  roots_ = Array::New(vm_);
  if (!(params.front().flags & P::External)) {
    if (params.size() > 1 && !Convert(params[1], info[1])) return;
  } else {
    auto alt = Children(params.front());
    bool positional = false;
    Local<Value> sequence_method;
    if (!alt.empty() && alt.front().kind == P::Text) {
      // Web IDL dictionary overloads select dictionary for objects; strings
      // and primitives select the target-origin overload.
      positional = static_cast<Id>(info.Length()) > 1 &&
                   !info[1]->IsObject() && !info[1]->IsNull();
    } else if (!alt.empty() && alt.front().kind == P::Sequence && info[1]->IsObject()) {
      // Read Symbol.iterator exactly once: overload selection and conversion
      // must observe one getter result.
      Local<Value> method;
      if (!info[1].As<Object>()->Get(ctx_, Symbol::GetIterator(vm_)).ToLocal(&method)) return;
      sequence_method = method;
      positional = !method->IsNullOrUndefined();
    }
    if (positional) {
      for (Id i = 0; i < alt.size(); ++i) {
        if (alt[i].kind == P::Sequence) {
          if (i + 1 >= static_cast<Id>(info.Length())) {
            if (!Convert(alt[i], Undefined(vm_))) return;
          } else if (i == 0 && !sequence_method.IsEmpty()) {
            if (!Sequence(alt[i], info[i+1], sequence_method)) return;
          } else if (info[i+1]->IsObject()) {
            Local<Value> method;
            if (!info[i+1].As<Object>()->Get(ctx_, Symbol::GetIterator(vm_)).ToLocal(&method) ||
                !Sequence(alt[i], info[i+1], method)) return;
          } else if (!Convert(alt[i], info[i+1])) return;
        } else if (!Convert(alt[i], info[i+1])) return;
      }
    } else if (params.size() > 1 && !Convert(params[1], info[1])) return;
  }
  LocalVector<Value> transfer(vm_);
  transfer.reserve(roots_->Length());
  for (Id i = 0; i < roots_->Length(); ++i) {
    Local<Value> item;
    if (!roots_->Get(ctx_, i).ToLocal(&item)) return;
    transfer.push_back(item);
  }
  Serialize(state_, slot, realm, info, args, transfer);
}

bool Arguments::ReadParams(std::span<const P> params, const Info& info) {
  for (Id i = 0; i < params.size(); ++i) {
    auto& p = params[i];
    // The root array must live outside the nested HandleScopes of JS iterators.
    if (roots_.IsEmpty() &&
        (p.flags >> 16 || p.kind == P::Native || p.kind == P::View || p.kind == P::ArrayBuffer))
      roots_ = Array::New(vm_);
    if (p.flags & P::Variadic) {
      auto start = args.size();
      Push(DataArg::Group);
      auto item = Children(p).front();
      for (Id j = i; j < static_cast<Id>(info.Length()); ++j) {
        if (!Convert(item, info[j])) return false;
      }
      args[start].payload = args.size() - start - 1;
      break;
    }
    if (i >= static_cast<Id>(info.Length()) && (p.flags & P::ShortOverload)) {
      Push(DataArg::Missing);
    } else if ((p.flags & P::ShortOverload) && (p.flags & P::Missing) && info[i]->IsUndefined()) {
      // Distinguish explicit undefined from an omitted argument for overloaded trailing optionals.
      Push(DataArg::Missing, 1);
    } else if (!Convert(p, info[i])) return false;
  }
  return true;
}

bool Arguments::Read(std::span<const P> params, const Info& info) {
  if (params.size() == 1 && params[0].kind == P::Overloads) {
    if (roots_.IsEmpty()) roots_ = Array::New(vm_);
    const auto arms = Children(params[0]);
    const auto argc = static_cast<Id>(info.Length());
    Id max_len = 0;
    for (const auto& arm : arms) {
      const auto len = static_cast<Id>(Children(arm).size());
      if (len > max_len) max_len = len;
    }
    std::vector<Id> candidates;
    for (Id k = 0; k < arms.size(); ++k) {
      const auto len = static_cast<Id>(Children(arms[k]).size());
      const auto req = arms[k].flags & 0xffffu;
      if (req <= argc && (argc <= len || (argc > max_len && len == max_len))) {
        candidates.push_back(k);
      }
    }
    if (candidates.empty() && argc > max_len) {
      Id best = 0;
      for (const auto& arm : arms) {
        const auto len = static_cast<Id>(Children(arm).size());
        const auto req = arm.flags & 0xffffu;
        if (req <= argc && len > best) best = len;
      }
      for (Id k = 0; k < arms.size(); ++k) {
        const auto len = static_cast<Id>(Children(arms[k]).size());
        const auto req = arms[k].flags & 0xffffu;
        if (req <= argc && len == best) candidates.push_back(k);
      }
    }
    if (candidates.empty()) return Invalid(vm_, "No matching overload");
    Id selected = candidates[0];
    if (candidates.size() > 1) {
      bool matched = false;
      if (argc >= 1) {
        for (const auto k : candidates) {
          const auto arm_params = Children(arms[k]);
          if (arm_params.empty()) continue;
          const auto& first = arm_params[0];
          if ((first.kind == P::View && MatchesTypedView(info[0], first.reserved_field)) ||
              (first.kind == P::ArrayBuffer && info[0]->IsArrayBuffer()) ||
              (first.kind == P::Native && info[0]->IsObject() &&
               bindings_is_native(state_.session, state_.Unwrap(info[0].As<Object>()),
                                  first.reserved_field))) {
            selected = k;
            matched = true;
            break;
          }
        }
      }
      if (!matched) {
        for (const auto k : candidates) {
          const auto arm_params = Children(arms[k]);
          if (arm_params.empty() ||
              (arm_params[0].kind != P::View && arm_params[0].kind != P::ArrayBuffer &&
               arm_params[0].kind != P::Native)) {
            selected = k;
            break;
          }
        }
      }
    }
    Push(DataArg::Enum, selected);
    if (!ReadParams(Children(arms[selected]), info)) return false;
  } else if (!ReadParams(params, info)) {
    return false;
  }
  for (auto& arg : args) {
    if (arg.tag != DataArg::Bytes) continue;
    Local<Value> value;
    if (!roots_->Get(ctx_, static_cast<Id>(arg.payload)).ToLocal(&value) || !Buffer(value, arg)) return false;
  }
  return true;
}
}  // namespace

bool Each(Local<Context> ctx, Local<Value> iterable, const Consume& consume) {
  auto* vm = Isolate::GetCurrent();
  if (!iterable->IsObject()) return Invalid(vm, "Expected a sequence");
  Local<Value> method;
  return iterable.As<Object>()->Get(ctx, Symbol::GetIterator(vm)).ToLocal(&method) &&
         Iterate(ctx, iterable, method, consume);
}

bool ReadData(State& state, Id slot, Id realm, const Info& info, DataResult& out) {
  Arguments inputs(state, out);
  auto& row = state.view.slots[slot];
  auto params = std::span(state.view.parameters + row.first, row.count);
  if (!params.empty() && params.front().kind == Parameter::Serialize) {
    inputs.Graph(slot, realm, params, info);
    return false;  // The graph adapter sets the V8 result or exception directly.
  }
  if (!inputs.Read(params, info)) return false;
  return bindings_data(state.session, slot, realm, state.Unwrap(info.This()), inputs.args.data(),
                       inputs.args.size(), &out) || Invalid(state.vm, "Invalid data arguments");
}
}  // namespace pyv8c::bridge
