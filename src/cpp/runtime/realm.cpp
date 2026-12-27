#include "runtime/realm.h"
#include "runtime/scripts.h"

#include <libplatform/libplatform.h>
#include <stdexcept>
#include <utility>

// MSVC's equivalent of the frame address intrinsic used by this cppgc SDK.
#if defined(_MSC_VER) && !defined(__clang__)
#include <intrin.h>
#define __builtin_frame_address(level) _AddressOfReturnAddress()
#endif
#include <cppgc/cross-thread-persistent.h>
#if defined(_MSC_VER) && !defined(__clang__)
#undef __builtin_frame_address
#endif

namespace pyv8c {
Engine::Engine(std::shared_ptr<v8::Platform> platform) : platform_(std::move(platform)) {
  if (!platform_) throw std::invalid_argument("Missing V8 platform");
  allocator_.reset(v8::ArrayBuffer::Allocator::NewDefaultAllocator());
  if (!allocator_) throw std::bad_alloc();
  v8::Isolate::CreateParams params;
  params.array_buffer_allocator = allocator_.get();
  isolate_ = v8::Isolate::New(params);
  if (!isolate_) throw std::bad_alloc();
  isolate_->SetMicrotasksPolicy(v8::MicrotasksPolicy::kExplicit);
  isolate_->SetMemorySaverMode(true);
}

v8::Isolate* Engine::isolate() const {
  if (owner_ != std::this_thread::get_id()) throw std::logic_error("V8 owner thread required");
  return isolate_;
}

Engine::~Engine() {
  v8::platform::NotifyIsolateShutdown(platform_.get(), isolate());
  isolate_->Dispose();
}

struct Agent::Storage {
  explicit Storage(v8::Isolate* vm) : queue(v8::MicrotaskQueue::New(vm, v8::MicrotasksPolicy::kExplicit)) {}
  cppgc::subtle::CrossThreadPersistent<v8::MicrotaskQueue> queue;
};

Agent::Agent(Engine& engine) : engine_(engine) {
  v8::Isolate::Scope entered(isolate());
  storage_ = std::make_unique<Storage>(isolate());
}
Agent::~Agent() = default;
v8::MicrotaskQueue* Agent::queue() const { return storage_->queue.Get(); }

Realm::Realm(Agent& agent, const Installer& install) : agent_(agent) {
  auto* vm = agent_.isolate();
  v8::Isolate::Scope entered(vm);
  v8::HandleScope handles(vm);
  const auto [context, id, retire] = install(vm, agent_.queue());
  if (context.IsEmpty() || context->GetMicrotaskQueue() != agent_.queue())
    throw std::runtime_error("Realm installation failed");
  id_ = id;
  retire_ = retire;
  context_.Reset(vm, context);
  scripts_ = std::make_unique<ScriptCache>();
}

Realm::~Realm() {
  auto* vm = agent_.isolate();
  v8::Isolate::Scope entered(vm);
  v8::HandleScope handles(vm);
  const auto ctx = context();
  scripts_.reset();
  if (retire_) retire_(ctx);
  ctx->DetachGlobal();
  context_.Reset();
}

v8::Local<v8::Context> Realm::context() const { return context_.Get(agent_.isolate()); }

Result Realm::Evaluate(std::string_view source, std::string_view filename, EvalMode mode) {
  return Run(source, filename, mode);
}
Result Realm::Execute(std::string_view source, std::string_view filename) {
  return Run(source, filename, EvalMode::Discard);
}
Result Realm::Run(std::string_view source, std::string_view filename, EvalMode mode) {
  auto* vm = agent_.isolate();
  v8::Isolate::Scope entered(vm);
  v8::HandleScope handles(vm);
  const auto ctx = context();
  const bool top_level = !vm->InContext();
  v8::Context::Scope scope(ctx);
  v8::TryCatch catcher(vm);
  auto result = RunScript(ctx, source, filename, mode, mode != EvalMode::Discard ? scripts_.get() : nullptr);
  if (result.status == Result::Terminated) return result;
  if (top_level) agent_.queue()->PerformCheckpoint(vm);
  if (catcher.HasTerminated() || vm->IsExecutionTerminating()) return {Result::Terminated, {}};
  return result;
}

}  // namespace pyv8c
