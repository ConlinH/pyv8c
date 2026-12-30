#include "bridge/state.h"
#include <v8-debug.h>
#include <algorithm>
#include <optional>

namespace pyv8c {
bool Bindings::Trace(std::string_view command, TraceSink sink, void* data) noexcept {
  bridge::TraceControl reply{};
  if (!bindings_trace_control(state_->session, command.data(), command.size(), &reply, sink, data))
    return false;
  state_->trace_probes = reply.probes;
  state_->trace_slots = reply.slots;
  state_->trace_limit = reply.max_string;
  state_->trace_filters = reply.filtered;
  return true;
}

namespace bridge {
namespace {
using namespace v8;
constexpr int kMaxArgs = 16;

struct Source {
  using Utf8 = std::optional<String::Utf8Value>;
  Utf8 text;
  Utf8 functions[2];
  TraceFrame frames[2]{};

  static void Copy(Isolate* vm, Local<String> value, int limit, Utf8& storage,
                   const char*& data, size_t& size, Id& flags) {
    if (value.IsEmpty() || !value->Length()) return;
    if (value->Length() > limit) {
      flags |= 4;
      return;
    }
    storage.emplace(vm, value);
    if (**storage) {
      data = **storage;
      size = storage->length();
    }
  }

  void Capture(Isolate* vm, Local<StackFrame> frame, Local<String> url,
               int index, TraceInput& in) {
    auto& out = frames[index];
    // At most one URL is retained: caller is only collected for an unnamed top.
    Copy(vm, url, 16384, text, out.script, out.script_length, in.flags);
    Copy(vm, frame->GetFunctionName(), 256, functions[index], out.function,
         out.function_length, in.flags);
    out.script_id = std::max(0, frame->GetScriptId());
    out.is_eval = frame->IsEval();
    if (!frame->IsWasm()) {
      auto location = frame->GetLocation();
      out.line = std::max(0, location.GetLineNumber() + 1);
      out.column = std::max(0, location.GetColumnNumber() + 1);
    }
  }

  bool Select(State& state, Local<Context> ctx, TraceInput& in) {
    const bool detailed = state.trace_filters & 8;
    const bool filter = state.trace_filters & 2;
    // Selection uses the first named script, independent of presentation style.
    auto name = StackTrace::CurrentScriptNameOrSourceURL(state.vm);
    if (!detailed || filter) {
      Copy(state.vm, name, 16384, text, in.script, in.script_length, in.flags);
      if (filter && (!in.script || !bindings_trace_script(state.session, in.script, in.script_length)))
        return false;
    }
    if (detailed) {
      // The selection URL may belong to an outer frame. Never mix it with
      // coordinates from the top frame, including when the stack is empty.
      in.script = nullptr;
      in.script_length = 0;
      auto stack = StackTrace::CurrentStackTrace(state.vm, 1);
      if (!stack.IsEmpty() && stack->GetFrameCount()) {
        auto top = stack->GetFrame(state.vm, 0);
        auto url = top->GetScriptNameOrSourceURL();
        Capture(state.vm, top, url, 0, in);
        in.frames = frames;
        if ((url.IsEmpty() || !url->Length()) && !name.IsEmpty() && name->Length()) {
          constexpr int kFrameLimit = 8;
          auto outer = StackTrace::CurrentStackTrace(state.vm, kFrameLimit);
          for (int i = 1; !outer.IsEmpty() && i < outer->GetFrameCount(); ++i) {
            auto caller = outer->GetFrame(state.vm, i);
            auto script = caller->GetScriptNameOrSourceURL();
            if (script.IsEmpty() || !script->Length()) continue;
            Capture(state.vm, caller, script, 1, in);
            break;
          }
        }
      }
    }
    in.depth = state.trace_depth;
    in.generation = ctx->GetEmbedderData(state.RealmKey() + 1).As<Uint32>()->Value();
    in.realm = state.RealmId(ctx);
    return true;
  }
};

// No conversions, enumeration or user accessors. All handles die with this
// callback. Only native wrappers get an identity (an existing weak handle).
struct Preview {
  State& state;
  Id& flags;
  // Keep short strings inline. Overflow blocks stay put when the vector grows.
  uint16_t small[128];
  size_t used = 0;
  std::vector<std::unique_ptr<uint16_t[]>> overflow;

  Preview(State& state, Id& flags) : state(state), flags(flags) {}

  TraceValue Receiver(Local<Object> receiver) {
    // Most receivers are native instances. Avoid the general value classifier
    // while preserving the preview for borrowed JS receivers and proxies.
    if (!receiver->IsProxy() && receiver->InternalFieldCount()) {
      if (auto id = state.Unwrap(receiver)) {
        return {TraceValue::Object, state.wrappers.at(id)->brand, id};
      }
    }
    return Read(receiver);
  }

  TraceValue Read(Local<Value> v, Local<Message> message = {}) {
    TraceValue out{};
    out.brand = absent;
    if (v.IsEmpty() || v->IsUndefined()) return out;
    Local<String> text;
    if (v->IsNull()) {
      out.type = TraceValue::Null;
    } else if (v->IsBoolean()) {
      out.type = TraceValue::Boolean;
      out.number = v->IsTrue();
    } else if (v->IsNumber()) {
      out.type = TraceValue::Number;
      out.number = v.As<Number>()->Value();
    } else if (v->IsString()) {
      out.type = TraceValue::Text;
      text = v.As<String>();
    } else if (v->IsBigInt()) {
      out.type = TraceValue::BigInt;
      bool exact = false;
      out.object = static_cast<uint64_t>(v.As<BigInt>()->Int64Value(&exact));
      if (!exact) {
        out.number = 1;
        flags |= 4;
      }
    } else if (v->IsSymbol()) {
      out.type = TraceValue::Symbol;
      auto description = v.As<Symbol>()->Description(state.vm);
      if (description->IsString()) text = description.As<String>();
    } else if (v->IsProxy()) {
      out.type = TraceValue::Proxy;
    } else if (v->IsNativeError()) {
      out.type = TraceValue::Error;
      if (!message.IsEmpty()) text = message->Get();
    } else if (v->IsFunction()) {
      out.type = TraceValue::Function;
      auto fn = v.As<Function>();
      // The bound-function name algorithm can consult the target. Skip it.
      if (fn->GetBoundFunction()->IsUndefined()) {
        auto name = fn->GetName();
        if (!name.IsEmpty() && name->IsString()) text = name.As<String>();
      }
    } else if (v->IsPromise()) {
      out.type = TraceValue::Promise;
    } else if (v->IsArray()) {
      out.type = TraceValue::Array;
      out.object = v.As<Array>()->Length();
    } else if (v->IsArrayBuffer()) {
      out.type = TraceValue::ArrayBuffer;
      out.object = v.As<ArrayBuffer>()->ByteLength();
    } else if (v->IsSharedArrayBuffer()) {
      out.type = TraceValue::SharedArrayBuffer;
      out.object = v.As<SharedArrayBuffer>()->ByteLength();
    } else if (v->IsDataView()) {
      out.type = TraceValue::DataView;
      out.object = v.As<DataView>()->ByteLength();
    } else if (v->IsTypedArray()) {
      out.type = TraceValue::TypedArray;
      out.object = v.As<TypedArray>()->Length();
      out.brand = v->IsInt8Array() ? 0 : v->IsUint8Array() ? 1 : v->IsUint8ClampedArray() ? 2 :
                  v->IsInt16Array() ? 3 : v->IsUint16Array() ? 4 : v->IsInt32Array() ? 5 :
                  v->IsUint32Array() ? 6 : v->IsFloat16Array() ? 7 : v->IsFloat32Array() ? 8 :
                  v->IsFloat64Array() ? 9 : v->IsBigInt64Array() ? 10 : v->IsBigUint64Array() ? 11 : absent;
    } else if (v->IsObject()) {
      out.type = TraceValue::Object;
      if (v == state.vm->GetCurrentContext()->Global()) {
        out.brand = state.view.global;
      } else if ((out.object = state.Unwrap(v.As<Object>())) != 0) {
        out.brand = state.wrappers.at(out.object)->brand;
      }
    } else {
      out.type = TraceValue::Unknown;
    }
    if (!text.IsEmpty()) {
      auto length = static_cast<Id>(text->Length());
      if (length > state.trace_limit) flags |= 4;
      length = std::min(length, state.trace_limit);
      uint16_t* bytes;
      if (used + length <= std::size(small)) {
        bytes = small + used;
        used += length;
      } else {
        overflow.push_back(std::make_unique_for_overwrite<uint16_t[]>(length));
        bytes = overflow.back().get();
      }
      if (length) text->Write(state.vm, 0, length, bytes);
      out.text = bytes;
      out.length = length;
    }
    return out;
  }
};

// Probe the real property table, never [[Get]] or [[HasProperty]]. Stop at
// proxies rather than invoking a trap, even for an existence check. An empty
// value means "unknown", distinct from an own data property set to undefined.
using Probe = TraceProperty;
bool Inspect(Local<Context> ctx, Local<Object> holder, Local<String> key, Probe::Kind kind,
             Local<Value>& value) {
  if (kind == Probe::Delete || kind == Probe::Define) return true;
  Local<Object> object = holder;
  for (int depth = 0; depth < 128; ++depth) {
    // Integer-indexed exotic objects can stop the search at an absent key.
    if (object->IsProxy() || object->IsModuleNamespaceObject() || object->IsTypedArray()) break;
    auto own = object->HasRealNamedProperty(ctx, key);
    if (own.IsNothing()) break;
    if (kind == Probe::Descriptor || (kind == Probe::Has && own.FromJust())) {
      value = Boolean::New(Isolate::GetCurrent(), own.FromJust());
      return true;
    }
    if (own.FromJust()) {
      if (object->HasRealNamedCallbackProperty(ctx, key).FromMaybe(true)) return false;
      if (kind == Probe::Get) return object->GetRealNamedProperty(ctx, key).ToLocal(&value);
      return true;
    }
    // Only preview own data reads. Prototype methods/accessors are already
    // observed at the binding boundary when invoked.
    if (kind == Probe::Get) return false;
    auto parent = object->GetPrototype();
    if (parent.IsEmpty() || !parent->IsObject()) {
      if (kind == Probe::Has) value = False(Isolate::GetCurrent());
      return true;
    }
    object = parent.As<Object>();
  }
  return kind == Probe::Has;
}

}  // namespace

// Use the interceptor's result for virtual properties. Re-inspecting the real
// property table would report them as missing (or run the lookup twice).
void State::ProbeProperty(v8::Local<v8::Context> ctx, v8::Local<v8::Object> holder, Id brand,
                          TraceProperty::Kind kind, v8::Local<v8::String> key, v8::Local<v8::Value> value,
                          bool intercepted) noexcept {
  struct Guard {
    State& state;
    ~Guard() { state.probing = false; }
  } guard{*this};
  probing = true;
  v8::TryCatch ignored(vm);
  v8::Isolate::DisallowJavascriptExecutionScope no_js(
      vm, v8::Isolate::DisallowJavascriptExecutionScope::THROW_ON_FAILURE);
  try {
    if (key.IsEmpty()) return;
    TraceInput in{};
    // Filtering observes the full key. Only the recorded preview is bounded.
    const bool filter = trace_probes[brand] & 0x80;
    const int preview_length = std::min(key->Length(), 4096);
    const int length = filter ? key->Length() : preview_length;
    if (preview_length != key->Length()) in.flags |= 4;
    uint16_t small[64];
    std::vector<uint16_t> large;
    if (length > 64) large.resize(length);
    auto* bytes = large.empty() ? small : large.data();
    if (length) key->Write(vm, 0, length, bytes);
    TraceProperty property{kind, brand, bytes, static_cast<size_t>(length)};
    if (filter && !bindings_trace_property(session, &property)) return;
    property.length = static_cast<size_t>(preview_length);
    if ((!intercepted && !Inspect(ctx, holder, key, kind, value)) || ignored.HasCaught()) return;
    Source source;
    if (!source.Select(*this, ctx, in)) return;
    in.property = &property;
    Preview preview(*this, in.flags);
    in.receiver = preview.Receiver(holder);
    in.receiver.brand = brand;
    if (value.IsEmpty())
      in.value.type = TraceValue::Unknown;
    else
      in.value = preview.Read(value);
    if (!ignored.HasCaught() && !vm->IsExecutionTerminating()) bindings_trace_record(session, &in);
  } catch (...) {
    // Observing an access cannot change its result.
  }
}

void State::Observe(Id index, const Info& info, const Override* entry) {
  auto ctx = vm->GetCurrentContext();
  auto target = TraceInput::Linked;
  if (IllegalCall(index, info))
    target = TraceInput::IllegalConstructor;
  else if (entry)
    target = !entry->script.empty() ? TraceInput::JavaScript
             : entry->Callable() ? TraceInput::Callback : TraceInput::Fixed;
  const auto mask = trace_slots ? trace_slots[index] : 0x1f;
  if (!(mask & (1u << target))) return Invoke(index, info, entry);
  const bool exceptions_only = mask & 0x80;
  TraceInput in{};
  in.slot = index;
  in.target = target;
  Source source;
  if (!exceptions_only) {
    bool selected = false;
    try {
      selected = source.Select(*this, ctx, in);
    } catch (...) {
      // A failed source preview must never skip or retry the binding.
    }
    if (!selected) return Invoke(index, info, entry);
  }

  if (!exceptions_only && (trace_filters & 4)) {
    in.call_id = ++trace_call_sequence;
    v8::TryCatch preview_errors(vm);
    Preview preview(*this, in.flags);
    in.receiver = preview.Receiver(info.This());
    TraceValue arguments[kMaxArgs]{};
    in.count = std::min(info.Length(), kMaxArgs);
    for (int i = 0; i < static_cast<int>(in.count); ++i) {
      try { arguments[i] = preview.Read(info[i]); }
      catch (...) { arguments[i].type = TraceValue::Unknown; }
    }
    in.args = arguments;
    if (info.Length() > kMaxArgs) in.flags |= 4;
    in.flags |= (info.IsConstructCall() ? 1u : 0u) | 8u;
    bindings_trace_record(session, &in);
    in.flags &= ~8u;
  }
  v8::TryCatch caught(vm);
  {
    struct Depth {
      Id& count;
      ~Depth() { --count; }
    } depth{trace_depth};
    ++trace_depth;
    Invoke(index, info, entry);
  }
  if (exceptions_only && !caught.HasCaught()) return;
  if (!caught.HasTerminated() && !vm->IsExecutionTerminating()) {
    // Any observer failure must leave the original result or exception intact.
    v8::TryCatch preview_errors(vm);
    try {
      if (!exceptions_only || source.Select(*this, ctx, in)) {
        in.flags |= (info.IsConstructCall() ? 1u : 0u) | (caught.HasCaught() ? 2u : 0u);
        if (info.Length() > kMaxArgs) in.flags |= 4;
        Preview preview(*this, in.flags);
        in.receiver = preview.Receiver(info.This());
        auto value = info.GetReturnValue().Get();
        if (caught.HasCaught())
          in.error = preview.Read(caught.Exception(), caught.Message());
        else if (info.IsConstructCall() && !value->IsObject())
          in.value = in.receiver;
        else
          in.value = preview.Read(value);
        TraceValue arguments[kMaxArgs];
        in.count = std::min(info.Length(), kMaxArgs);
        for (int i = 0; i < static_cast<int>(in.count); ++i) arguments[i] = preview.Read(info[i]);
        in.args = arguments;
        bindings_trace_record(session, &in);
      }
    } catch (...) {
      // The script must never be retried if the observer runs out of storage.
    }
  }
  if (caught.HasCaught()) caught.ReThrow();
}
}  // namespace bridge
}  // namespace pyv8c
