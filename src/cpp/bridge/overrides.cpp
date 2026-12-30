#include "bridge/override_frame.h"
#include <stdexcept>

namespace pyv8c {
void Bindings::Override(const OverrideEntry& entry) {
  std::uint8_t flags = 0;
  const auto id = bridge::bindings_override(state_->session, entry.interface_name, entry.member,
      entry.kind, entry.fixed, entry.callback || entry.script, &flags);
  auto& entries = flags & bridge::State::Override::CallableObject ? state_->instance_calls : state_->overrides;
  if (id == bridge::absent ||
      !entries.try_emplace(id, entry.fixed ? entry.fixed : "", entry.callback,
          entry.data, entry.script ? entry.script : "", flags).second)
    throw std::invalid_argument("Invalid or duplicate Web API override");
}

namespace bridge {
namespace {
using namespace v8;

Local<Private> Key(Isolate* vm, Id slot, const char* prefix) {
  const auto name = prefix + std::to_string(slot);
  return Private::ForApi(vm, String::NewFromUtf8(vm, name.c_str()).ToLocalChecked());
}

// The function belongs to the receiving Context. The private edge is
// collected with the global, including on document replacement.
MaybeLocal<Value> ScriptOverride(Local<Context> ctx, Id slot, const std::string& source,
                                 const Info& info) {
  auto* vm = info.GetIsolate();
  auto key = Key(vm, slot, "pyv8c.override.function.");
  Local<Value> fn;
  if (!ctx->Global()->GetPrivate(ctx, key).ToLocal(&fn)) return {};
  if (fn->IsUndefined()) {
    auto code = "(\n" + source + "\n)";
    Local<String> text;
    Local<Script> script;
    if (!String::NewFromUtf8(vm, code.c_str()).ToLocal(&text) ||
        !Script::Compile(ctx, text).ToLocal(&script) || !script->Run(ctx).ToLocal(&fn)) return {};
    if (!fn->IsFunction()) {
      vm->ThrowException(Exception::TypeError(String::NewFromUtf8Literal(vm, "Expected a JS function")));
      return {};
    }
    if (!ctx->Global()->SetPrivate(ctx, key, fn).FromMaybe(false)) return {};
  }
  std::vector<Local<Value>> args;
  args.reserve(info.Length());
  for (int i = 0; i < info.Length(); ++i) args.push_back(info[i]);
  return fn.As<Function>()->Call(ctx, info.This(), info.Length(), args.data());
}

MaybeLocal<Value> JsonOverride(Local<Context> ctx, const State::Override& entry,
                               const Info& info, bool& failed) {
  auto* vm = info.GetIsolate();
  OverrideReply buffer;
  if (entry.callback) {
    auto args = Array::New(vm, info.Length());
    for (int i = 0; i < info.Length(); ++i)
      if (!args->CreateDataProperty(ctx, i, info[i]).FromMaybe(false)) return {};
    Local<String> encoded;
    if (!JSON::Stringify(ctx, args).ToLocal(&encoded)) return {};
    String::Utf8Value input(vm, encoded);
    if (!*input) throw std::bad_alloc();
    failed = entry.callback(entry.data, *input, input.length(), OverrideReply::Write, &buffer, nullptr, nullptr) != 0;
    if (buffer.failed) throw std::bad_alloc();
    if (vm->IsExecutionTerminating()) return {};
  }
  const auto& bytes = entry.callback ? buffer.data : entry.fixed;
  Local<String> result;
  if (bytes.size() > String::kMaxLength) throw std::length_error("Result too large");
  if (!String::NewFromUtf8(vm, bytes.data(), NewStringType::kNormal, static_cast<int>(bytes.size()))
           .ToLocal(&result)) return {};
  if (failed) return Exception::Error(result);
  return JSON::Parse(ctx, result);
}
}  // namespace

v8::FunctionCallback State::Callback(Id slot) const {
  return !overrides.empty() && overrides.contains(slot) ? CallOverride : Call;
}

namespace {
void DispatchExtension(const Info& info, bool instance) {
  auto* vm = info.GetIsolate();
  auto data = vm->GetCurrentContext()->GetEmbedderData(State::kState);
  auto* state = static_cast<State*>(data.As<External>()->Value(kExternalPointerTypeTagDefault));
  const auto index = info.Data().As<Uint32>()->Value();
  const auto& entries = instance ? state->instance_calls : state->overrides;
  const auto it = entries.find(index);
  if (it == entries.end()) return State::Call(info);
  if (state->trace_limit) return state->Observe(index, info, &it->second);
  state->Invoke(index, info, &it->second);
}
}  // namespace
void State::CallOverride(const Info& info) { DispatchExtension(info, false); }
void State::CallInstance(const Info& info) { DispatchExtension(info, true); }

void State::InvokeOverride(Id slot, const Override& entry, const Info& info) {
  auto ctx = vm->GetCurrentContext();
  auto receiver = info.This();
  if (entry.flags & Override::Initialize) {
    TryCatch caught(vm);
    Invoke(slot, info);
    if (caught.HasCaught() || caught.HasTerminated()) { caught.ReThrow(); return; }
    if (vm->IsExecutionTerminating()) return;
    auto result = info.GetReturnValue().Get();
    if (result->IsObject()) receiver = result.As<Object>();
  }
  const auto id = Unwrap(receiver);
  const auto& row = view.slots[slot];
  auto target = ctx;
  bool global = GlobalReceiver(row, receiver, target);
  auto fail = [&](Local<Value> error) {
    if (row.returns_promise) return ReturnPromise(info, error, true);
    vm->ThrowException(error);
  };
  if (!bindings_receiver(session, slot, id, global))
    return fail(Exception::TypeError(String::NewFromUtf8Literal(vm, "Illegal invocation")));
  if (id && Owner(receiver, target) != this) return DenyAccess();
  if (target->GetSecurityToken() != ctx->GetSecurityToken()) return DenyAccess();
  const auto realm = RealmId(target);
  if (FindContext(realm) != target) return DenyAccess();
  Context::Scope scope(target);
  const auto mode = bindings_enter_override(session, slot, realm, id, entry.flags & Override::CallableObject);
  if (!mode)
    return fail(Exception::RangeError(String::NewFromUtf8Literal(vm, "Recursive Web API override")));
  struct Leave {
    Session* session;
    ~Leave() { bindings_leave_override(session); }
  } leave{session};
  Local<Private> key;
  Local<Value> value;
  if (mode == 2) {
    key = Key(vm, slot, "pyv8c.override.same.");
    if (!receiver->GetPrivate(target, key).ToLocal(&value)) return;
    if (value->IsObject()) return info.GetReturnValue().Set(value);
  }
  bool failed = false;
  {
    TryCatch caught(vm);
    auto result = (entry.flags & Override::Class) ? OverrideFrame(*this, slot, info, target, receiver).Run(entry, failed)
        : !entry.script.empty() ? ScriptOverride(target, slot, entry.script, info)
                                : JsonOverride(target, entry, info, failed);
    if (caught.HasTerminated()) {
      caught.ReThrow();
      return;
    }
    if (vm->IsExecutionTerminating()) return;
    if (caught.HasCaught()) {
      value = caught.Exception();
      failed = true;
      caught.Reset();
    } else if (!result.ToLocal(&value)) return;
  }
  if (!failed && (entry.flags & Override::Initialize)) return;
  if (failed) return fail(value);
  if (row.returns_promise && !value->IsPromise()) return ReturnPromise(info, value, false);
  if (!key.IsEmpty() && value->IsObject() &&
      !receiver->SetPrivate(target, key, value).FromMaybe(false)) return;
  info.GetReturnValue().Set(value);
}
}  // namespace bridge
}  // namespace pyv8c
