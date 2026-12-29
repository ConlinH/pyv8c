#include "bridge/state.h"
#include "bridge/data.h"
#include "bridge/effects.h"
#include "bridge/modules.h"
#include <effects.h>
#include <cstdio>
#include <optional>
#include <stdexcept>

namespace pyv8c::bridge {
namespace {
using namespace v8;

struct LoadScope {
  Session* session;
  std::uint64_t id;
  ~LoadScope() { bindings_end_load(session, id); }
};

// Active continuations retain their target in the *owning* Context. Neither
// the load record in Rust nor the transport holds a persistent V8 root.
bool Pin(State& state, Local<Context> ctx, const LoadStep& step) {
  auto* vm = state.vm;
  auto field = ctx->GetEmbedderData(state.LoadKey());
  Local<Map> pins;
  if (field->IsMap()) {
    pins = field.As<Map>();
  } else {
    pins = Map::New(vm);
    ctx->SetEmbedderData(state.LoadKey(), pins);
  }
  auto key = BigInt::NewFromUnsigned(vm, step.ticket);
  if (step.kind == LoadStep::Release) return pins->Delete(ctx, key).FromMaybe(false);
  auto target = state.Lookup(step.target);
  return !target.IsEmpty() && !pins->Set(ctx, key, target).IsEmpty();
}
}  // namespace

v8::Local<v8::Context> State::FindContext(Id id) const {
  auto found = contexts.find(id);
  return found == contexts.end() ? v8::Local<v8::Context>() : found->second.Get(vm);
}

void State::CreateContext(v8::Local<v8::Context> parent, Id replace) {
  v8::Local<v8::Object> proxy;
  if (replace) {
    auto old = FindContext(replace);
    if (old.IsEmpty()) throw std::logic_error("Unknown replacement Realm");
    // V8 resets the global object, retaining only the proxy identity. Ordinary
    // removal does not steal it from a detached, still-referenced Window.
    proxy = old->Global();
    RetireRealm(old);
    old->DetachGlobal();
  }
  const auto id = bindings_open_timeline(session, 0);
  if (!id) throw std::runtime_error("Failed to open Realm timeline");
  try {
    auto ctx = Install(parent->GetMicrotaskQueue(), id, proxy);
    if (ctx.IsEmpty()) throw std::runtime_error("Realm installation failed");
    v8::Context::Scope scope(ctx);
    Mount(ctx, {});  // Rust already owns the pending snapshot.
  } catch (...) {
    if (auto ctx = FindContext(id); !ctx.IsEmpty()) RetireRealm(ctx);
    else bindings_close_timeline(session, id);
    throw;
  }
}

Result State::RunLoad(Id origin, bool nested) {
  const auto id = bindings_begin_load(session, origin, nested);
  if (!id) return {Result::Ok, {}};
  LoadScope run{session, id};
  while (!vm->IsExecutionTerminating()) {
    v8::HandleScope handles(vm);
    LoadStep step{};
    if (!bindings_load_step(session, id, &step)) throw std::logic_error("Invalid load instruction");
    if (step.kind == LoadStep::Done) return {Result::Ok, {}};
    auto ctx = FindContext(step.realm);
    if (ctx.IsEmpty()) throw std::logic_error("Unknown load Realm");
    if (step.kind == LoadStep::Create) {
      CreateContext(ctx, static_cast<Id>(step.target));
      continue;
    }
    if (step.kind == LoadStep::Drop) {
      RetireRealm(ctx);
      continue;
    }
    v8::Context::Scope scope(ctx);
    v8::TryCatch caught(vm);
    auto* queue = ctx->GetMicrotaskQueue();
    auto doc_val = ctx->GetEmbedderData(kBrands + view.count);
    auto doc = doc_val->IsObject() ? doc_val.As<v8::Object>() : v8::Local<v8::Object>();
    if (step.result.kind == ServiceReply::Object && !doc.IsEmpty() &&
        WrapService(ctx, doc, step.result).IsEmpty())
      throw std::logic_error("Invalid load target");
    bool ok = true;
    switch (step.kind) {
      case LoadStep::RejectTypeError: {
        DataReply error{};
        error.kind = DataReply::TypeError;
        error.data = step.data;
        error.size = step.len;
        ok = Settle(*this, ctx, step.target, error);
        break;
      }
      case LoadStep::Links:
        ok = LinkObjects(ctx, doc, step.result);
        if (ok && step.result.reactions && !vm->IsExecutionTerminating()) DrainReactions();
        break;
      case LoadStep::Retain:
      case LoadStep::Release:
        ok = Pin(*this, ctx, step);
        break;
      case LoadStep::Script: {
        struct ScriptScope {
          Session* session;
          Id realm;
          ~ScriptScope() { bindings_finish_script(session, realm); }
        } script_scope{session, step.realm};
        if (step.len > String::kMaxLength || step.url_len > String::kMaxLength) {
          std::fprintf(stderr, "Script or URL exceeds V8 string limit\n");
          break;
        }
        v8::TryCatch script_catch(vm);
        Local<String> source_text, url_text;
        if (!String::NewFromUtf8(vm, step.len ? step.data : "", NewStringType::kNormal,
                                 static_cast<int>(step.len)).ToLocal(&source_text)) {
          if (script_catch.HasTerminated() || vm->IsExecutionTerminating()) return {Result::Terminated, {}};
          break;
        }
        std::optional<ScriptOrigin> origin;
        if (step.url_len &&
            String::NewFromUtf8(vm, step.url, NewStringType::kNormal,
                                static_cast<int>(step.url_len)).ToLocal(&url_text)) {
          Local<Data> host_opts;
          if (step.result.brand != 0) {
            auto opts = PrimitiveArray::New(vm, 1);
            opts->Set(vm, 0, url_text);
            host_opts = opts;
          }
          origin.emplace(url_text, 0, 0, false, -1, Local<Value>(), false, false, false, host_opts);
        }
        Local<Script> compiled;
        Local<Value> ignored;
        const bool ran = Script::Compile(ctx, source_text, origin ? &*origin : nullptr).ToLocal(&compiled) &&
                         compiled->Run(ctx).ToLocal(&ignored);
        if (script_catch.HasTerminated() || vm->IsExecutionTerminating()) return {Result::Terminated, {}};
        if (!ran && script_catch.HasCaught()) {
          ReportUncaughtError(*this, ctx, script_catch,
                              step.url_len ? std::string_view(step.url, step.url_len) : std::string_view{},
                              !nested);
        }
        if (!vm->IsExecutionTerminating())
          DrainReactions();
        break;
      }
      case LoadStep::CompileModule: {
        const auto res = CompileModuleStep(*this, ctx, step);
        if (res.status == Result::Terminated) return res;
        break;
      }
      case LoadStep::EvaluateModule: {
        const auto res = EvaluateModuleStep(*this, ctx, step, nested);
        if (res.status == Result::Terminated) return res;
        break;
      }
      case LoadStep::SettleImport: {
        const auto res = SettleImportStep(*this, ctx, step);
        if (res.status == Result::Terminated) return res;
        break;
      }
      case LoadStep::Lifecycle:
        ok = DispatchLifecycle(ctx, step.target & 1, step.data, step.target & 2, !nested);
        break;
      case LoadStep::Dispatch:
        ok = DispatchTrusted(*this, step.target, step.data, !nested);
        break;
      case LoadStep::Effect: {
        Effect out{};
        ok = bindings_effect_task(session, step.target, &out) &&
             (out.kind != Effect::Commands || RunCommands(*this, out, !nested));
        break;
      }
      default:
        throw std::logic_error("Invalid load instruction kind");
    }
    if (caught.HasTerminated() || vm->IsExecutionTerminating()) return {Result::Terminated, {}};
    if (!ok || caught.HasCaught()) return {Result::Exception, "Engine load action failed"};
    const bool checkpoint = step.kind == LoadStep::Script || step.kind == LoadStep::EvaluateModule ||
                            step.kind == LoadStep::SettleImport || step.kind == LoadStep::Lifecycle ||
                            step.kind == LoadStep::Dispatch ||
                            (step.kind == LoadStep::RejectTypeError && step.checkpoint);
    if (!nested && checkpoint && queue) queue->PerformCheckpoint(vm);
    if (caught.HasTerminated() || vm->IsExecutionTerminating()) return {Result::Terminated, {}};
  }
  return {Result::Terminated, {}};
}
}  // namespace pyv8c::bridge
