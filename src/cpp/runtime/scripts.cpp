#include "runtime/realm.h"
#include "runtime/scripts.h"

#include <algorithm>
#include <optional>
#include <stdexcept>
#include <utility>

namespace pyv8c {
namespace {
v8::MaybeLocal<v8::Script> Compile(v8::Local<v8::Context> ctx, std::string_view source,
                                    std::string_view filename) {
  auto* vm = v8::Isolate::GetCurrent();
  std::optional<v8::ScriptOrigin> origin;
  if (!filename.empty()) {
    v8::Local<v8::String> name;
    if (!v8::String::NewFromUtf8(vm, filename.data(), v8::NewStringType::kNormal,
                                static_cast<int>(filename.size())).ToLocal(&name)) return {};
    origin.emplace(name);
  }
  v8::Local<v8::String> text;
  if (!v8::String::NewFromUtf8(vm, source.empty() ? "" : source.data(), v8::NewStringType::kNormal,
                              static_cast<int>(source.size())).ToLocal(&text)) return {};
  return v8::Script::Compile(ctx, text, origin ? &*origin : nullptr);
}
}  // namespace

v8::MaybeLocal<v8::Script> ScriptCache::Compile(v8::Local<v8::Context> ctx,
                                              std::string_view source, std::string_view filename) {
  auto* vm = v8::Isolate::GetCurrent();
  const auto found = std::find_if(entries_.begin(), entries_.end(), [&](const Entry& entry) {
    return entry.source == source && entry.filename == filename;
  });
  if (found != entries_.end()) {
    // A fresh top-level function must instantiate lexical declarations again.
    // Reusing a bound Script can retain its previous ScriptContext in V8.
    auto script = found->script.Get(vm)->BindToCurrentContext();
    entries_.splice(entries_.begin(), entries_, found);
    return script;
  }
  v8::Local<v8::Script> script;
  if (!pyv8c::Compile(ctx, source, filename).ToLocal(&script)) return {};
  // Do not retain large, one-shot scripts. Compile mode is always classic script;
  // filename is the complete origin input. Context identity is the owning Realm.
  if (source.size() <= kSourceBytes && filename.size() <= kSourceBytes - source.size()) {
    const auto bytes = source.size() + filename.size();
    while (!entries_.empty() && (entries_.size() >= kEntries || bytes_ + bytes > kBytes)) {
      bytes_ -= entries_.back().bytes();
      entries_.pop_back();
    }
    entries_.push_front({std::string(source), std::string(filename),
                        v8::Global<v8::UnboundScript>(vm, script->GetUnboundScript())});
    bytes_ += bytes;
  }
  return script;
}

Result RunScript(v8::Local<v8::Context> ctx, std::string_view source, std::string_view filename, EvalMode mode, ScriptCache* cache) {
  auto* vm = v8::Isolate::GetCurrent();
  v8::TryCatch catcher(vm);
  if (source.size() > v8::String::kMaxLength) return {Result::Exception, "Source exceeds V8 string limit"};
  if (filename.size() > v8::String::kMaxLength) return {Result::Exception, "Filename exceeds V8 string limit"};
  v8::Local<v8::String> text;
  v8::Local<v8::Script> script;
  v8::Local<v8::Value> value;
  bool ok = (cache ? cache->Compile(ctx, source, filename) : Compile(ctx, source, filename)).ToLocal(&script) &&
            script->Run(ctx).ToLocal(&value);
  if (catcher.HasTerminated() || vm->IsExecutionTerminating()) return {Result::Terminated, {}};
  if (ok) {
    if (mode == EvalMode::Discard) return {Result::Ok, {}};
    if (mode == EvalMode::Boolean) return {Result::Ok, value->BooleanValue(vm) ? "1" : "0"};
    if (mode == EvalMode::Json) {
      if (value->IsUndefined() || value->IsSymbol() || value->IsFunction()) {
        return {Result::Exception, "Result is not JSON-serializable"};
      }
      if (!v8::JSON::Stringify(ctx, value).ToLocal(&text)) {
        if (catcher.HasTerminated() || vm->IsExecutionTerminating()) return {Result::Terminated, {}};
        if (!catcher.HasCaught()) return {Result::Exception, "Result is not JSON-serializable"};
        ok = false;
      }
    } else {
      ok = value->ToString(ctx).ToLocal(&text);
    }
  }
  if (catcher.HasTerminated() || vm->IsExecutionTerminating()) return {Result::Terminated, {}};
  if (!ok) {
    const auto message = catcher.Message();
    text = message.IsEmpty() ? v8::String::NewFromUtf8Literal(vm, "JavaScript exception") : message->Get();
    catcher.Reset();
  }
  std::string output(text->Utf8Length(vm), '\0');
  const auto written = text->WriteUtf8(vm, output.data(), output.size(),
                                      v8::String::WriteFlags::kReplaceInvalidUtf8);
  if (written != output.size()) throw std::runtime_error("Incomplete V8 UTF-8 result");
  if (ok && mode == EvalMode::Json && output == "undefined") {
    return {Result::Exception, "Result is not JSON-serializable"};
  }
  return {ok ? Result::Ok : Result::Exception, std::move(output)};
}
}  // namespace pyv8c
