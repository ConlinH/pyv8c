#include "bridge/observers.h"
#include "bridge/effects.h"
#include <stdexcept>

namespace pyv8c::bridge {
namespace {
using namespace v8;

Local<String> NameOf(Isolate* vm, const char* name) {
  return String::NewFromUtf8(vm, name, NewStringType::kInternalized).ToLocalChecked();
}
Local<Private> TargetsKey(Isolate* vm) {
  return Private::ForApi(vm, NameOf(vm, "pyv8c.observers"));
}
// V8 owns the strong references only. The order and lifetime of the record
// queue come exclusively from the ID slices supplied by Rust.
Local<Set> Pins(Local<Object> observer) {
  return observer->GetInternalField(1).As<Value>().As<Set>();
}

Local<Array> Materialize(State& state, Local<Object> observer, const Effect& action) {
  LocalVector<Value> records(state.vm);
  records.reserve(action.length);
  for (auto id : std::span(static_cast<const std::uint64_t*>(action.data), action.length)) {
    auto wrapper = state.Lookup(id);
    if (wrapper.IsEmpty()) throw std::logic_error("Missing record handle");
    records.push_back(wrapper);
  }
  Pins(observer)->Clear();
  return Array::New(state.vm, records.data(), records.size());
}

void Unpin(State& state, Local<Context> ctx, const Effect& action) {
  for (const auto& release : std::span(static_cast<const ObserverRelease*>(action.data), action.length)) {
    auto observer = state.Lookup(release.observer);
    if (observer.IsEmpty()) continue;
    if (release.kind == ObserverRelease::Records) {
      Pins(observer)->Clear();
      continue;
    }
    if (release.kind == ObserverRelease::Callback) {
      observer->DeletePrivate(ctx, ObserverCallbackKey(state.vm)).FromMaybe(false);
      // A retiring frame can still be pinned by the shared queue's task.
      // Keep that task in place for observers from surviving frames.
      auto document = state.Lookup(release.target);
      Local<Context> owner;
      if (!document.IsEmpty() && document->GetCreationContext().ToLocal(&owner)) {
        auto pending = owner->GetEmbedderData(state.ObserverKey());
        if (pending->IsSet()) pending.As<Set>()->Delete(owner, observer).FromMaybe(false);
      }
      continue;
    }
    auto target = state.Lookup(release.target);
    Local<Value> registrations;
    if (target.IsEmpty() || !target->GetPrivate(ctx, TargetsKey(state.vm)).ToLocal(&registrations)) continue;
    if (registrations->IsSet()) registrations.As<Set>()->Delete(ctx, observer).FromMaybe(false);
  }
}

// The Rust batch is only borrowed until the next call. Root its wrappers
// locally before entering a listener, which can disconnect another observer.
LocalVector<Object> Batch(State& state, Local<Context> ctx) {
  Effect action{};
  LocalVector<Object> batch(state.vm);
  if (!bindings_observer_batch(state.session, state.RealmId(ctx), &action))
    throw std::logic_error("Failed to begin notification");
  batch.reserve(action.length);
  for (auto id : std::span(static_cast<const std::uint64_t*>(action.data), action.length)) {
    if (auto observer = state.Lookup(id); !observer.IsEmpty()) batch.push_back(observer);
  }
  return batch;
}

void Notify(const Info& info) try {
  auto* vm = info.GetIsolate();
  auto ctx = vm->GetCurrentContext();
  auto& state = *static_cast<State*>(ctx->GetEmbedderData(State::kState).As<External>()->Value(
      kExternalPointerTypeTagDefault));
  if (ctx->GetEmbedderData(state.ObserverKey()) != info.Data()) return;
  auto batch = Batch(state, ctx);
  ctx->SetEmbedderData(state.ObserverKey(), Undefined(vm));
  info.Data().As<Set>()->Clear();
  for (auto observer : batch) {
    if (vm->IsExecutionTerminating()) return;
    HandleScope handles(vm);
    Effect action{};
    if (!bindings_observer_deliver(state.session, state.Unwrap(observer), &action))
      throw std::logic_error("Failed to deliver notification");
    if (action.kind != Effect::Invoke) continue;
    // Web IDL converts the record sequence in the callback Realm, which
    // need not own the observer or the shared notification task.
    Local<Value> callback;
    if (!observer->GetPrivate(ctx, ObserverCallbackKey(vm)).ToLocal(&callback) || !callback->IsFunction()) {
      Pins(observer)->Clear();
      continue;
    }
    Local<Context> creation;
    if (!callback.As<Function>()->GetCreationContext().ToLocal(&creation))
      throw std::logic_error("Missing callback Realm");
    Context::Scope scope(creation);
    auto records = Materialize(state, observer, action);
    Local<Value> args[]{records, observer};
    TryCatch errors(vm);
    errors.SetVerbose(true);
    Local<Value> ignored;
    if (!callback.As<Function>()->Call(creation, observer, 2, args).ToLocal(&ignored) && errors.HasTerminated()) {
      errors.ReThrow();
      return;
    }
  }
  while (!vm->IsExecutionTerminating()) {
    HandleScope handles(vm);
    std::uint64_t target = 0;
    const char* name = nullptr;
    bool bubbles = false;
    ServiceReply links{};
    if (!bindings_microtask_event(state.session, state.RealmId(ctx), &target, &name, &bubbles, &links))
      break;
    auto doc_val = ctx->GetEmbedderData(State::kBrands + state.view.count);
    auto doc = doc_val->IsObject() ? doc_val.As<Object>() : ctx->Global();
    if (links.link_count && !state.LinkObjects(ctx, doc, links)) break;
    DispatchTrustedBubbles(state, target, name, bubbles, true);
  }
} catch (...) {
  auto* vm = info.GetIsolate();
  if (vm->IsExecutionTerminating()) return;
  auto ctx = vm->GetCurrentContext();
  auto& state = *static_cast<State*>(ctx->GetEmbedderData(State::kState).As<External>()->Value(
      kExternalPointerTypeTagDefault));
  ResetObservers(state, ctx, false);
  vm->ThrowException(Exception::Error(NameOf(vm, "Native notification failed")));
}
}  // namespace

Local<Private> ObserverCallbackKey(Isolate* vm) {
  return Private::ForApi(vm, NameOf(vm, "pyv8c.observerCallback"));
}

void ApplyObserver(State& state, const Info& info, const Effect& action) {
  auto* vm = state.vm;
  auto ctx = vm->GetCurrentContext();
  auto observer = info.This();
  switch (action.kind) {
    case Effect::Observer: {
      const auto slot = info.Data().As<Uint32>()->Value();
      state.Bind(observer, action.value, state.view.slots[slot].owner);
      observer->SetInternalField(1, Set::New(vm));
      if (!observer->SetPrivate(ctx, ObserverCallbackKey(vm), info[0]).FromMaybe(false)) return;
      return;
    }
    case Effect::Watch: {
      // Only the target retains the observer. A still-live observer cannot
      // keep a disconnected tree alive through its registration.
      auto target = info[0].As<Object>();
      auto key = TargetsKey(vm);
      Local<Value> existing;
      if (!target->GetPrivate(ctx, key).ToLocal(&existing)) return;
      auto registrations = existing->IsSet() ? existing.As<Set>() : Set::New(vm);
      if (registrations->Add(ctx, observer).IsEmpty()) return;
      if (!existing->IsSet() && !target->SetPrivate(ctx, key, registrations).FromMaybe(false)) return;
      return;
    }
    case Effect::Disconnect:
      return Unpin(state, ctx, action);
    case Effect::Take:
      return info.GetReturnValue().Set(Materialize(state, observer, action));
    default:
      throw std::logic_error("Unexpected observer action");
  }
}

bool QueueObservation(State& state, Local<Object> observer, const ObjectLink& link) {
  auto document = state.Lookup(link.document);
  Local<Context> ctx;
  if (document.IsEmpty() || !document->GetCreationContext().ToLocal(&ctx)) return false;
  Context::Scope scope(ctx);
  if (!observer.IsEmpty() && link.anchor) {
    auto record = state.Lookup(link.anchor);
    if (record.IsEmpty() || Pins(observer)->Add(ctx, record).IsEmpty()) return false;
  }
  auto* vm = state.vm;
  auto key = state.ObserverKey();
  if (link.kind == ObjectLink::Enqueue) {
    auto* queue = ctx->GetMicrotaskQueue();
    if (!queue) return false;
    auto existing = ctx->GetEmbedderData(key);
    Local<Set> pending;
    if (existing->IsSet()) {
      pending = existing.As<Set>();
    } else {
      pending = Set::New(vm);
      Local<Function> task;
      if (!Function::New(ctx, Notify, pending, 0, ConstructorBehavior::kThrow).ToLocal(&task)) return false;
      ctx->SetEmbedderData(key, pending);
      queue->EnqueueMicrotask(vm, task);
    }
    return observer.IsEmpty() || !pending->Add(ctx, observer).IsEmpty();
  }
  auto pending = ctx->GetEmbedderData(key);
  return pending->IsSet() && (observer.IsEmpty() || !pending.As<Set>()->Add(ctx, observer).IsEmpty());
}

void ResetObservers(State& state, Local<Context> ctx, bool retiring) noexcept {
  Context::Scope scope(ctx);
  Effect action{};
  if (bindings_observer_reset(state.session, state.RealmId(ctx), retiring, &action)) Unpin(state, ctx, action);
  auto pending = ctx->GetEmbedderData(state.ObserverKey());
  if (pending->IsSet()) pending.As<Set>()->Clear();
  ctx->SetEmbedderData(state.ObserverKey(), Undefined(state.vm));
}
}  // namespace pyv8c::bridge
