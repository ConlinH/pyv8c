#include "bridge/effects.h"
#include "bridge/data.h"
#include "bridge/clone.h"
#include "bridge/observers.h"
#include <messaging.h>
#include <effects.h>
#include <task_wait.h>
#include <stdexcept>

namespace pyv8c::bridge {
static_assert(pyv8c::abi::kTaskWaitIdle == UINT64_MAX &&
              pyv8c::abi::kTaskWaitResources == UINT64_MAX - 1 &&
              pyv8c::abi::kTaskWaitLoaded == UINT64_MAX - 2 &&
              pyv8c::abi::kTaskWaitExit == UINT64_MAX - 3 &&
              pyv8c::abi::kTaskWaitDomContentLoaded == UINT64_MAX - 4);
namespace {
using namespace v8;
Local<Map> Pending(State& state, Local<Context> ctx) {
  auto value = ctx->GetEmbedderData(state.ResolverKey());
  if (value->IsMap()) return value.As<Map>();
  auto table = Map::New(state.vm);
  ctx->SetEmbedderData(state.ResolverKey(), table);
  return table;
}

Local<Promise::Resolver> Take(State& state, std::uint64_t ticket) {
  return TakePendingResolver(state, state.vm->GetCurrentContext(), ticket);
}
}  // namespace

bool StorePendingResolver(State& state, Local<Context> ctx, std::uint64_t ticket,
                          Local<Promise::Resolver> resolver) {
  return !Pending(state, ctx)->Set(ctx, BigInt::NewFromUnsigned(state.vm, ticket), resolver).IsEmpty();
}

Local<Promise::Resolver> TakePendingResolver(State& state, Local<Context> ctx,
                                             std::uint64_t ticket) {
  auto table = Pending(state, ctx);
  auto key = BigInt::NewFromUnsigned(state.vm, ticket);
  Local<Value> entry;
  if (!table->Get(ctx, key).ToLocal(&entry) || !entry->IsObject() ||
      !table->Delete(ctx, key).FromMaybe(false)) return {};
  return entry.As<Promise::Resolver>();
}

void ReturnPromise(State& state, Local<Context> owner, const Info& info, std::uint64_t ticket, std::uint64_t root) {
  auto* vm = state.vm;
  auto ctx = vm->GetCurrentContext();
  Local<Promise::Resolver> resolver;
  if (!Promise::Resolver::New(ctx).ToLocal(&resolver)) {
    bindings_discard_delivery(state.session, state.RealmId(owner), ticket);
    return;
  }
  if (ticket) {
    auto keep = state.Lookup(root);
    if ((!keep.IsEmpty() && !resolver->SetPrivate(ctx, Private::New(vm), keep).FromMaybe(false)) ||
        Pending(state, owner)->Set(owner, BigInt::NewFromUnsigned(vm, ticket), resolver).IsEmpty()) {
      bindings_discard_delivery(state.session, state.RealmId(owner), ticket);
      return;
    }
  }
  info.GetReturnValue().Set(resolver->GetPromise());
}

void StoreCallback(State& state, Local<Context> ctx, const Info& info, const DataReply& out) {
  if (!out.handle) return;
  auto fn = info[static_cast<int>(out.brand)];
  if (!fn->IsFunction() ||
      Pending(state, ctx)->Set(ctx, BigInt::NewFromUnsigned(state.vm, out.handle), fn).IsEmpty())
    bindings_discard_delivery(state.session, state.RealmId(ctx), out.handle);
}

static bool InvokeCallback(State& state, Local<Context> ctx, std::uint64_t ticket, const DataReply& out) {
  auto* vm = state.vm;
  auto table = Pending(state, ctx);
  auto key = BigInt::NewFromUnsigned(vm, ticket);
  Local<Value> fn, args;
  Local<String> json;
  if (!table->Get(ctx, key).ToLocal(&fn) || !table->Delete(ctx, key).FromMaybe(false) ||
      !fn->IsFunction() || !String::NewFromTwoByte(vm, static_cast<const uint16_t*>(out.data),
          NewStringType::kNormal, static_cast<int>(out.size)).ToLocal(&json) ||
      !JSON::Parse(ctx, json).ToLocal(&args) || !args->IsArray()) return false;
  LocalVector<Value> values(vm);
  for (uint32_t i = 0; i < args.As<Array>()->Length(); ++i) {
    Local<Value> value;
    if (!args.As<Array>()->Get(ctx, i).ToLocal(&value)) return false;
    values.push_back(value);
  }
  return !fn.As<Function>()->Call(ctx, Null(vm), static_cast<int>(values.size()), values.data()).IsEmpty();
}

bool RejectPending(State& state, Id realm, std::uint64_t ticket, Local<Value> reason) {
  auto ctx = state.FindContext(realm);
  if (ctx.IsEmpty()) return true;  // Retired while an earlier action ran JS.
  Context::Scope scope(ctx);
  auto resolver = Take(state, ticket);
  return !resolver.IsEmpty() && resolver->Reject(ctx, reason).FromMaybe(false);
}

bool ApplyActions(State& state, const DataReply& actions, bool top_level) {
  auto* vm = state.vm;
  const auto realm = static_cast<Id>(actions.related);
  auto ctx = state.FindContext(realm);
  if (ctx.IsEmpty()) return false;
  Context::Scope scope(ctx);
  while (!vm->IsExecutionTerminating()) {
    EngineAction step{};
    if (!bindings_next_action(state.session, realm, actions.handle, &step))
      throw std::logic_error("Invalid engine action");
    switch (step.kind) {
      case EngineAction::Done: return true;
      case EngineAction::Retain: {
        auto object = state.Lookup(step.target);
        if (object.IsEmpty() || Pending(state, ctx)->Set(ctx, BigInt::NewFromUnsigned(vm, step.ticket), object).IsEmpty())
          return false;
        break;
      }
      case EngineAction::Release: {
        // A local handle keeps the receiver alive for the remaining callbacks.
        auto target = state.Lookup(step.target);
        if (target.IsEmpty() || !Pending(state, ctx)->Delete(ctx, BigInt::NewFromUnsigned(vm, step.ticket)).FromMaybe(false))
          return false;
        break;
      }
      case EngineAction::Invalidate: {
        auto target = state.Lookup(step.target);
        Local<String> key;
        if (target.IsEmpty() || !String::NewFromUtf8(vm, step.name).ToLocal(&key) ||
            target->DeletePrivate(ctx, Private::ForApi(vm, key)).IsNothing()) return false;
        break;
      }
      case EngineAction::Dispatch:
        if (!DispatchTrusted(state, step.target, step.name, top_level)) return false;
        break;
    }
  }
  return false;
}

bool Settle(State& state, Local<Context> ctx, std::uint64_t ticket, const DataReply& out) {
  auto* vm = state.vm;
  auto resolver = Take(state, ticket);
  if (resolver.IsEmpty()) return false;
  Local<Value> value;
  if (out.kind == DataReply::Object) {
    auto wrapper = state.Wrap(ctx, out.brand, out.handle);
    if (wrapper.IsEmpty() || (out.related && !RetainRelated(state, wrapper, out.handle))) return false;
    value = wrapper;
  } else if (out.kind == DataReply::TypeError) {
    Local<String> message;
    if (!String::NewFromUtf8(vm, static_cast<const char*>(out.data), NewStringType::kNormal,
                             static_cast<int>(out.size)).ToLocal(&message)) return false;
    return resolver->Reject(ctx, Exception::TypeError(message)).FromMaybe(false);
  } else if (out.kind == DataReply::Boolean) {
    value = Boolean::New(vm, out.handle != 0);
  } else if (out.kind == DataReply::Json) {
    auto text = DataValue(vm, out);
    if (text.IsEmpty() || !JSON::Parse(ctx, text.As<String>()).ToLocal(&value)) return false;
  } else {
    value = DataValue(vm, out);
  }
  if (!value.IsEmpty()) return resolver->Resolve(ctx, value).FromMaybe(false);
  if (vm->IsExecutionTerminating()) return false;
  auto error = Exception::RangeError(String::NewFromUtf8Literal(vm, "Result is too large"));
  return resolver->Reject(ctx, error).FromMaybe(false);
}
}  // namespace pyv8c::bridge

namespace pyv8c {
namespace {
struct Firing {
  bridge::Session* session;
  bridge::Id realm;
  bool Complete() {
    if (!session) return false;
    const bool repeat = bindings_finish_timer(session, realm, true);
    session = nullptr;
    return repeat;
  }
  ~Firing() {
    if (session) bindings_finish_timer(session, realm, false);
  }
};

bool InvokeTimer(v8::Isolate* vm, v8::Local<v8::Context> ctx, v8::Local<v8::Value> callback) {
  if (callback->IsString()) {
    v8::Local<v8::Script> script;
    return v8::Script::Compile(ctx, callback.As<v8::String>()).ToLocal(&script) &&
           !script->Run(ctx).IsEmpty();
  }
  if (!callback->IsArray()) throw std::logic_error("Invalid timer callback");
  const auto values = callback.As<v8::Array>();
  v8::Local<v8::Value> fn;
  if (!values->Get(ctx, 0).ToLocal(&fn)) return false;
  v8::LocalVector<v8::Value> args(vm);
  for (std::uint32_t i = 1; i < values->Length(); ++i) {
    v8::Local<v8::Value> value;
    if (!values->Get(ctx, i).ToLocal(&value)) return false;
    args.push_back(value);
  }
  return !fn.As<v8::Function>()->Call(ctx, ctx->Global(), static_cast<int>(args.size()), args.data()).IsEmpty();
}

struct FrameGuard {
  bridge::Session* session;
  bridge::Id realm;
  bool completed = false;
  ~FrameGuard() {
    bridge::bindings_frame_end(session, realm, completed);
  }
};

Result RunFrame(bridge::State& state, bridge::Id realm) {
  auto* vm = state.vm;
  FrameGuard guard{state.session, realm};
  auto ctx = state.FindContext(realm);
  if (ctx.IsEmpty()) return {Result::Ok, {}};
  v8::Context::Scope scope(ctx);
  // A local handle roots this batch only until RunTask returns, even on termination.
  // New registrations go into the next batch. Rust decides which IDs may run.
  auto callbacks = ctx->GetEmbedderData(state.FrameKey());
  if (callbacks->IsMap()) ctx->SetEmbedderData(state.FrameKey(), v8::Undefined(vm));
  std::string first_error;
  bool any_failed = false;
  while (!vm->IsExecutionTerminating()) {
    v8::HandleScope handles(vm);
    bridge::FrameStep step{};
    bridge::DataResult payload;
    if (!bridge::bindings_frame_step(state.session, realm, &step, &payload))
      throw std::logic_error("Invalid frame step");
    if (step.kind == bridge::FrameStep::Done) {
      guard.completed = true;
      return {any_failed ? Result::Exception : Result::Ok, std::move(first_error)};
    }
    v8::TryCatch caught(vm);
    v8::Local<v8::Context> error_ctx = ctx;
    bool ok = true;
    switch (step.kind) {
      case bridge::FrameStep::InvokeCallback:
      case bridge::FrameStep::InvokeObserver: {
        const bool observing = step.kind == bridge::FrameStep::InvokeObserver;
        bridge::ObjectBatch entries(state, payload);
        v8::Local<v8::Value> cb;
        v8::Local<v8::Object> observer;
        if (observing) {
          observer = state.Lookup(step.target);
          if (observer.IsEmpty()) continue;
          ok = observer->GetPrivate(ctx, bridge::ObserverCallbackKey(vm)).ToLocal(&cb);
        } else {
          if (!callbacks->IsMap()) continue;
          auto key = v8::Integer::NewFromUnsigned(vm, static_cast<bridge::Id>(step.target));
          ok = callbacks.As<v8::Map>()->Get(ctx, key).ToLocal(&cb);
        }
        if (!ok || !cb->IsFunction()) break;
        auto fn = cb.As<v8::Function>();
        v8::Local<v8::Context> creation;
        if (!fn->GetCreationContext().ToLocal(&creation)) break;
        v8::Context::Scope cb_scope(creation);
        error_ctx = creation;
        if (observing) {
          auto array = entries.Wrap(creation);
          v8::Local<v8::Value> args[]{array, observer};
          ok = !array.IsEmpty() && !fn->Call(creation, observer, 2, args).IsEmpty();
        } else {
          v8::Local<v8::Value> args[]{v8::Number::New(vm, step.timestamp)};
          ok = !fn->Call(creation, v8::Undefined(vm), 1, args).IsEmpty();
        }
        break;
      }
      case bridge::FrameStep::ReportError: {
        v8::Local<v8::String> msg_str;
        std::vector<std::uint16_t> msg_u16;
        if (step.message_len &&
            v8::String::NewFromUtf8(vm, step.message, v8::NewStringType::kNormal,
                                    static_cast<int>(step.message_len))
                .ToLocal(&msg_str)) {
          msg_u16.resize(msg_str->Length());
          if (!msg_u16.empty()) msg_str->Write(vm, 0, static_cast<int>(msg_u16.size()), msg_u16.data());
        }
        bridge::ReportRawError(state, ctx, v8::Null(vm),
                               msg_u16.data(), msg_u16.size(),
                               nullptr, 0, 0, 0, true);
        break;
      }
      default:
        throw std::logic_error("Unexpected frame step kind");
    }
    if (caught.HasTerminated() || vm->IsExecutionTerminating()) return {Result::Terminated, {}};
    if (!ok) {
      any_failed = true;
      auto message = caught.Message();
      if (first_error.empty() && !message.IsEmpty()) {
        v8::String::Utf8Value text(vm, message->Get());
        if (*text) first_error.assign(*text, text.length());
      }
      if (caught.HasCaught()) {
        bridge::ReportUncaughtError(state, error_ctx, caught, {}, true);
      } else {
        caught.Reset();
      }
    }
    if (caught.HasTerminated() || vm->IsExecutionTerminating()) return {Result::Terminated, {}};
    if (step.checkpoint) {
      if (auto* queue = error_ctx->GetMicrotaskQueue()) queue->PerformCheckpoint(vm);
      if (caught.HasTerminated() || vm->IsExecutionTerminating()) return {Result::Terminated, {}};
    }
  }
  return {Result::Terminated, {}};
}
}  // namespace

std::uint64_t Bindings::TaskWait(const Realm& realm) const noexcept {
  return bridge::bindings_task_wait(state_->session, realm.id());
}

Result Bindings::RunTask(Realm& realm) {
  bridge::Task task{};
  bridge::DataResult payload;
  if (!bridge::bindings_begin_task(state_->session, realm.id(), &payload, &task))
    throw std::logic_error("Invalid task destination");
  const auto id = task.timer;
  if (!task.load && !task.delivery && !task.frame && !id && !task.resolver && payload.kind == bridge::DataReply::Undefined) return {Result::Ok, {}};
  Firing firing{id ? state_->session : nullptr, task.realm};
  auto* vm = state_->vm;
  v8::Isolate::Scope entered(vm);
  v8::HandleScope handles(vm);
  if (task.load) return state_->RunLoad(task.realm, false);
  if (task.frame) return RunFrame(*state_, task.realm);
  const auto ctx = task.realm == realm.id() ? realm.context() : state_->FindContext(task.realm);
  if (ctx.IsEmpty()) throw std::logic_error("Missing task context");
  v8::Context::Scope scope(ctx);
  if (task.delivery) {
    const auto queue_target = task.resolver;
    bridge::Delivery delivery{};
    if (!bridge::bindings_take_message(state_->session, queue_target, task.realm, &delivery))
      return {Result::Exception, "Could not take queued message"};
    const auto target = queue_target ? queue_target : bridge::GlobalId(*state_, ctx);
    if (!target) return {Result::Exception, "Missing message target"};
    const auto* delivery_error = bridge::DeliverMessage(*state_, ctx, target, delivery, true);
    if (vm->IsExecutionTerminating()) return {Result::Terminated, {}};
    if (auto* queue = ctx->GetMicrotaskQueue()) queue->PerformCheckpoint(vm);
    if (vm->IsExecutionTerminating()) return {Result::Terminated, {}};
    return {delivery_error ? Result::Exception : Result::Ok,
            delivery_error ? std::string("Could not dispatch queued message: ") + delivery_error : std::string{}};
  }
  v8::TryCatch caught(vm);
  v8::Local<v8::Map> table;
  v8::Local<v8::Value> callback, key;
  bool ok;
  if (payload.kind == bridge::DataReply::Actions) {
    ok = bridge::ApplyActions(*state_, payload, true);
  } else if (payload.kind == bridge::DataReply::Deadline) {
    ok = bridge::DeliverDeadline(*state_, payload.handle);
  } else if (payload.kind == bridge::DataReply::Callback) {
    ok = bridge::InvokeCallback(*state_, ctx, task.resolver, payload);
  } else if (payload.kind == bridge::DataReply::EffectTask) {
    ok = bridge::DeliverEffect(*state_, payload.handle);
  } else if (payload.kind == bridge::DataReply::RejectionTask) {
    ok = bridge::DeliverRejection(*state_, ctx, payload.handle, payload.brand != 0);
  } else if (task.resolver) {
    ok = bridge::Settle(*state_, ctx, task.resolver, payload);
  } else {
    table = ctx->GetEmbedderData(state_->TimerKey()).As<v8::Map>();
    key = v8::Integer::NewFromUnsigned(vm, id);
    // Take the root out before JS. Termination must unwind without V8 calls.
    if (!table->Get(ctx, key).ToLocal(&callback) || !table->Delete(ctx, key).FromMaybe(false)) {
      if (caught.HasTerminated() || vm->IsExecutionTerminating()) return {Result::Terminated, {}};
      throw std::logic_error("Missing timer callback");
    }
    ok = InvokeTimer(vm, ctx, callback);
  }
  if (caught.HasTerminated() || vm->IsExecutionTerminating()) return {Result::Terminated, {}};
  std::string error;
  if (!ok) {
    auto message = caught.Message();
    if (!message.IsEmpty()) {
      v8::String::Utf8Value text(vm, message->Get());
      if (*text) error.assign(*text, text.length());
    }
    if (caught.HasCaught()) {
      bridge::ReportUncaughtError(*state_, ctx, caught, {}, true);
    } else {
      caught.Reset();
    }
  }
  // Keep the Rust firing scope through the checkpoint. A Promise can clear
  // the current interval or register another nested timer.
  if (auto* queue = ctx->GetMicrotaskQueue()) queue->PerformCheckpoint(vm);
  if (caught.HasTerminated() || vm->IsExecutionTerminating()) return {Result::Terminated, {}};
  if (firing.Complete() && table->Set(ctx, key, callback).IsEmpty()) {
    bridge::bindings_discard_timer(state_->session, task.realm, id);
    if (caught.HasTerminated() || vm->IsExecutionTerminating()) return {Result::Terminated, {}};
    throw std::runtime_error("Failed to retain timer callback");
  }
  return {ok ? Result::Ok : Result::Exception, std::move(error)};
}
}  // namespace pyv8c
