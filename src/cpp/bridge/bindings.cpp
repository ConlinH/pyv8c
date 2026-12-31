#include "bridge/bindings.h"
#include "bridge/state.h"
#include "bridge/effects.h"
#include "bridge/data.h"
#include "bridge/script_ops.h"
#include "bridge/modules.h"
#include "bridge/observers.h"
#include <effects.h>
#include <stdexcept>
#include <cmath>
#include <utility>
#include <vector>

namespace pyv8c {
Bindings::Bindings(Engine& engine, std::span<const uint8_t> idl, std::uint64_t worker_id,
                   const char* worker_url, Wake wake, void* wake_data, LogSink log, void* log_data)
    : state_(std::make_unique<bridge::State>(engine.isolate(), idl, worker_id, worker_url, wake, wake_data, log, log_data)) {}
std::string_view Bindings::Diagnostics(bool reset) {
  size_t size = 0;
  auto* bytes = bindings_report(state_->session, reset, &size);
  if (!bytes) throw std::runtime_error("Failed to report diagnostics");
  return {bytes, size};
}
Bindings::~Bindings() = default;
bridge::Session* Bindings::session() const noexcept { return state_->session; }
void Bindings::ReportError(v8::Local<v8::Context> ctx, v8::TryCatch& caught,
                           std::string_view fallback_url) {
  bridge::ReportUncaughtError(*state_, ctx, caught, fallback_url, true);
}
Result Bindings::Input(Realm& realm, std::string_view command, TraceSink sink, void* data) noexcept {
  auto* vm = state_->vm;
  v8::Isolate::Scope entered(vm);
  v8::HandleScope handles(vm);
  auto ctx = realm.context();
  v8::Context::Scope scope(ctx);
  v8::TryCatch caught(vm);
  bridge::Effect effect{};
  const auto status = bridge::bindings_input(state_->session, realm.id(), command.data(),
                                             command.size(), &effect, sink, data);
  if (status != 0) return {Result::Exception, {}};
  if (effect.kind == bridge::Effect::Commands) {
    if (!bridge::RunCommands(*state_, effect, true)) {
      if (caught.HasTerminated() || vm->IsExecutionTerminating()) return {Result::Terminated, {}};
      const std::string_view msg("Input dispatch failed");
      if (sink) sink(data, msg.data(), msg.size());
      return {Result::Exception, {}};
    }
    if (auto* queue = ctx->GetMicrotaskQueue(); queue && !vm->IsExecutionTerminating())
      queue->PerformCheckpoint(vm);
  }
  if (caught.HasTerminated() || vm->IsExecutionTerminating()) return {Result::Terminated, {}};
  if (caught.HasCaught()) {
    bridge::ReportUncaughtError(*state_, ctx, caught, {}, true);
    if (caught.HasTerminated() || vm->IsExecutionTerminating()) return {Result::Terminated, {}};
  }
  return {Result::Ok, {}};
}
Realm::Installer Bindings::installer(std::uint64_t elapsed_ns) {
  return [this, elapsed_ns](v8::Isolate* vm, v8::MicrotaskQueue* queue) {
    if (vm != state_->vm) throw std::logic_error("binding plan belongs to another isolate");
    const auto id = bridge::bindings_open_timeline(state_->session, elapsed_ns);
    if (!id) throw std::runtime_error("Failed to create Realm timeline");
    try {
      const auto ctx = state_->Install(queue, id);
      if (ctx.IsEmpty()) throw std::runtime_error("Realm installation failed");
      return Realm::Installation{ctx, id, bridge::RetireRealm};
    } catch (...) {
      bridge::bindings_close_timeline(state_->session, id);
      throw;
    }
  };
}
namespace bridge {
namespace {
State& Current(v8::Local<v8::Context> ctx) {
  return *static_cast<State*>(ctx->GetEmbedderData(State::kState).As<v8::External>()->Value(
      v8::kExternalPointerTypeTagDefault));
}
}  // namespace

void CancelLoad(v8::Local<v8::Context> ctx) noexcept {
  auto& state = Current(ctx);
  const auto root = state.RealmId(ctx);
  for (auto& [id, context] : state.contexts) {
    if (bindings_cancel_load(state.session, root, id))
      context.Get(state.vm)->SetEmbedderData(state.LoadKey(), v8::Undefined(state.vm));
  }
}

void ResetDelivery(v8::Local<v8::Context> ctx) noexcept {
  auto& state = Current(ctx);
  bindings_cancel_deliveries(state.session, state.RealmId(ctx));
  ctx->SetEmbedderData(state.ResolverKey(), v8::Undefined(state.vm));
  ResetObservers(state, ctx, false);
}

void RetireRealm(v8::Local<v8::Context> ctx) noexcept {
  auto& state = Current(ctx);
  const auto id = state.RealmId(ctx);
  while (const auto child = bindings_retire_child(state.session, id)) {
    auto next = state.FindContext(child);
    if (next.IsEmpty()) break;
    RetireRealm(next);
  }
  ResetObservers(state, ctx, true);
  bindings_close_timeline(state.session, id);
  state.ClearRealmHandles(ctx);
}

void State::ClearRealmHandles(v8::Local<v8::Context> ctx) noexcept {
  const auto id = RealmId(ctx);
  contexts.erase(id);
  realm_modules.erase(id);
  for (auto key : {LoadKey(), TimerKey(), ResolverKey(), FrameKey(), RejectionKey(), ValueKey()})
    ctx->SetEmbedderData(key, v8::Undefined(vm));
}

State::State(v8::Isolate* isolate, std::span<const uint8_t> idl, std::uint64_t worker_id,
             const char* worker_url, Bindings::Wake wake, void* wake_data,
             Bindings::LogSink log, void* log_data) : vm(isolate) {
  char error[1024]{};
  session = bindings_open(idl.data(), idl.size(), worker_id, worker_url, wake, wake_data,
                          log, log_data,
                          &view, error, sizeof(error));
  if (!session) throw std::runtime_error(error);
  if (view.version != 22 || view.size != sizeof(View) || view.global >= view.count) {
    bindings_close(session);
    throw std::runtime_error("Invalid IDL plan ABI");
  }
  RegisterModuleCallbacks(*this);
  vm->SetPromiseRejectCallback(OnPromiseReject);
}
State::~State() {
  if (tracks_external) vm->RemoveGCEpilogueCallback(AfterGc, this);
  if (reported_bytes) external.Decrease(vm, reported_bytes);
  vm->SetPromiseRejectCallback(nullptr);
  if (microtask_queue) {
    microtask_queue->RemoveMicrotasksCompletedCallback(OnMicrotasksCompleted, this);
    microtask_queue = nullptr;
  }
  realm_modules.clear();
  UnregisterModuleCallbacks(*this);
  contexts.clear();
  wrappers.clear();
  bindings_close(session);
}

void State::AccountExternal(std::size_t bytes) {
  if (bytes == reported_bytes) return;
  if (!tracks_external) {
    vm->AddGCEpilogueCallback(AfterGc, this);
    tracks_external = true;
  }
  // Increase may trigger GC. Publish the total before entering V8 and never
  // overwrite a newer total established by the epilogue on return.
  const auto previous = std::exchange(reported_bytes, bytes);
  if (bytes > previous) external.Increase(vm, bytes - previous);
  else external.Decrease(vm, previous - bytes);
}

void State::AfterGc(v8::Isolate* vm, v8::GCType, v8::GCCallbackFlags, void* data) {
  auto& state = *static_cast<State*>(data);
  if (!state.reported_bytes) return;
  // Weak callbacks have only dropped native leases. Decrease cannot trigger
  // another GC; never issue an Increase from a collector callback.
  const auto bytes = bindings_external_bytes(state.session);
  if (bytes < state.reported_bytes) {
    const auto previous = std::exchange(state.reported_bytes, bytes);
    state.external.Decrease(vm, previous - bytes);
  }
}

void State::Bind(v8::Local<v8::Object> object, std::uint64_t id, Id brand) {
  if (!id || !object->InternalFieldCount() || wrappers.contains(id))
    throw std::logic_error("invalid native wrapper");
  auto entry = std::make_unique<Wrapper>();
  entry->owner = this;
  entry->id = id;
  entry->brand = brand;
  entry->handle.Reset(vm, object);
  object->SetInternalField(0, v8::BigInt::NewFromUnsigned(vm, id));
  auto* weak = entry.get();
  wrappers.emplace(id, std::move(entry));
  weak->handle.SetWeak(
      weak,
      [](const v8::WeakCallbackInfo<Wrapper>& info) {
        auto* item = info.GetParameter();
        item->owner->ReleaseWrapper(item->id);
      },
      v8::WeakCallbackType::kParameter);
}
void State::ReleaseWrapper(std::uint64_t id) noexcept {
  auto found = wrappers.find(id);
  if (found == wrappers.end()) return;
  // V8 requires resetting the weak persistent before releasing its native lease.
  found->second->handle.Reset();
  bindings_release(session, id);
  wrappers.erase(found);
}
v8::Local<v8::Object> State::Lookup(std::uint64_t id) {
  auto it = wrappers.find(id);
  return it == wrappers.end() ? v8::Local<v8::Object>() : it->second->handle.Get(vm);
}
std::uint64_t State::Unwrap(v8::Local<v8::Object> object) {
  if (object.IsEmpty() || !object->InternalFieldCount()) return 0;
  auto data = object->GetInternalField(0);
  if (!data->IsValue() || !data.As<v8::Value>()->IsBigInt()) return 0;
  const auto id = data.As<v8::BigInt>()->Uint64Value();
  return Lookup(id) == object ? id : 0;
}
v8::Local<v8::Object> State::Wrap(v8::Local<v8::Context> ctx, Id type, std::uint64_t id) {
  if (auto existing = Lookup(id); !existing.IsEmpty()) return existing;
  if (type >= view.count) throw std::logic_error("invalid interface id");
  if (!EnsureBrand(ctx, type)) { bindings_release(session, id); return {}; }
  auto brand = ctx->GetEmbedderDataV2(kBrands + type);
  v8::Local<v8::Object> object;
  if (!brand->IsObjectTemplate() || !brand.As<v8::ObjectTemplate>()->NewInstance(ctx).ToLocal(&object)) {
    bindings_release(session, id);
    return {};
  }
  Bind(object, id, type);
  return object;
}

void State::Call(const Info& info) {
  auto* vm = info.GetIsolate();
  auto data = vm->GetCurrentContext()->GetEmbedderData(kState);
  auto* state = static_cast<State*>(data.As<v8::External>()->Value(v8::kExternalPointerTypeTagDefault));
  const auto index = info.Data().As<v8::Uint32>()->Value();
  if (state->trace_limit) return state->Observe(index, info, nullptr);
  state->Invoke(index, info);
}
void State::ReturnPromise(const Info& info, v8::Local<v8::Value> value, bool reject) {
  auto ctx = vm->GetCurrentContext();
  v8::Local<v8::Promise::Resolver> resolver;
  if (!v8::Promise::Resolver::New(ctx).ToLocal(&resolver)) return;
  const auto settled = reject ? resolver->Reject(ctx, value) : resolver->Resolve(ctx, value);
  if (settled.FromMaybe(false)) info.GetReturnValue().Set(resolver->GetPromise());
}

void State::Invoke(Id index, const Info& info, const Override* entry) try {
  const auto& slot = view.slots[index];
  const auto ctx = vm->GetCurrentContext();
  const auto receiver = info.This();
  const auto type_error = [&](const char* message) {
    vm->ThrowException(v8::Exception::TypeError(v8::String::NewFromUtf8(vm, message).ToLocalChecked()));
  };
  if (IllegalCall(index, info)) return type_error("Illegal constructor");
  if (slot.access == Slot::SameOrigin && receiver != ctx->Global()) {
    v8::Local<v8::Context> owner;
    if (receiver->GetCreationContext().ToLocal(&owner) &&
        owner->GetSecurityToken() != ctx->GetSecurityToken()) return DenyAccess();
  }
  if (entry && (entry->Callable() || !entry->fixed.empty()))
    return InvokeOverride(index, *entry, info);
  switch (slot.route) {
    case Route::Global: {
      auto source = ctx;
      if (!GlobalReceiver(slot, receiver, source)) return type_error("Illegal invocation");
      const auto target = bindings_global_realm(session, RealmId(source), index);
      auto realm = target == RealmId(source) ? source : FindContext(target);
      if (realm.IsEmpty()) return info.GetReturnValue().SetNull();
      return info.GetReturnValue().Set(realm->Global());
    }
    case Route::Data:
      return ExecuteData(*this, index, info);
    case Route::Script:
      return ExecuteScript(*this, index, info);
    case Route::Effect:
      return ExecuteEffect(*this, index, info);
    case Route::Service:
      return Service(index, info);
    case Route::Illegal:
      return type_error("Illegal constructor");
    case Route::Stub: {
      std::uint64_t handle = 0;
      if (!bindings_stub(session, index, Unwrap(receiver), receiver == ctx->Global(), &handle))
        return type_error("Illegal invocation");
      if (handle) return Bind(receiver, handle, slot.owner);
      if (slot.returns_promise) return ReturnPromise(info, v8::Undefined(vm), false);
      // The default V8 return value is undefined, including for no-op setters.
      return;
    }
    case Route::Dictionary:
    case Route::Native:
      break;
  }
  const auto id = Unwrap(receiver);
  if (!bindings_accepts(session, index, id)) return type_error("Illegal invocation");
  const bool dictionary = slot.route == Route::Dictionary;
  if (!dictionary && slot.count && std::isnan(view.args[slot.first].fallback) && !info.Length())
    return type_error("Missing argument");
  if (dictionary && !info[0]->IsNullOrUndefined() && !info[0]->IsObject())
    return type_error("Expected a dictionary");
  // Input conversion can run arbitrary JS. No Rust state is borrowed here.
  double local[8];
  std::vector<double> overflow;
  if (slot.count > std::size(local)) overflow.resize(slot.count);
  double* values = overflow.empty() ? local : overflow.data();
  for (Id i = 0; i < slot.count; ++i) {
    const auto& arg = view.args[slot.first + i];
    v8::Local<v8::Value> value = v8::Undefined(vm);
    if (!dictionary)
      value = info[i];
    else if (info[0]->IsObject() && !info[0].As<v8::Object>()->Get(ctx, Text(arg.name)).ToLocal(&value))
      return;
    if (value->IsUndefined())
      values[arg.index] = arg.fallback;
    else if (!value->NumberValue(ctx).To(&values[arg.index]))
      return;
  }
  Reply reply{};
  if (!bindings_call(session, index, id, values, slot.count, &reply)) return type_error("Invalid receiver");
  switch (reply.type) {
    case Reply::Undefined:
      return;
    case Reply::Number:
      return info.GetReturnValue().Set(reply.number);
    case Reply::Object: {
      if (info.IsConstructCall()) return Bind(receiver, reply.object, reply.interface_id);
      auto object = Wrap(ctx, reply.interface_id, reply.object);
      if (!object.IsEmpty()) info.GetReturnValue().Set(object);
      return;
    }
    case Reply::Record: {
      auto result = v8::Object::New(vm);
      for (auto& field : std::span(reply.fields, reply.count)) {
        auto key = v8::String::NewFromUtf8(vm, field.name, v8::NewStringType::kInternalized,
                                           static_cast<int>(field.len))
                       .ToLocalChecked();
        if (!result->CreateDataProperty(ctx, key, v8::Number::New(vm, field.value)).FromMaybe(false)) return;
      }
      return info.GetReturnValue().Set(result);
    }
  }
} catch (...) {
  if (!vm->IsExecutionTerminating())
    vm->ThrowException(v8::Exception::Error(v8::String::NewFromUtf8Literal(vm, "native binding failed")));
}
}  // namespace bridge
}  // namespace pyv8c
