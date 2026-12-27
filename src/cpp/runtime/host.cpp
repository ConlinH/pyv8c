#include "host.h"
#include "bridge.h"
#include "bridge/bindings.h"
#include "bridge/effects.h"
#include "runtime/realm.h"
#include <filesystem>
#include <mutex>

namespace {
std::mutex service_mutex;
std::unique_ptr<pyv8c::Platform> platform;
std::shared_ptr<v8::Platform> Acquire() {
  std::lock_guard guard(service_mutex);
  if (!platform)
    throw std::logic_error("Runtime is not initialized");
  return platform->Acquire();
}

template <class Function>
int Invoke(Sink sink, void *data, Function run) noexcept {
  try {
    return run();
  } catch (const std::exception &error) {
    const std::string_view message(error.what());
    sink(data, message.data(), message.size());
  } catch (...) {
    return 255;
  }
  return 1;
}
} // namespace

struct EngineSession {
  pyv8c::Engine engine{Acquire()};
  v8::Isolate *const vm{engine.isolate()};
  pyv8c::Agent agent{engine};
  pyv8c::Bindings bindings;
  std::unique_ptr<pyv8c::Realm> realm;

  // Record what actually unwound on the owner. A late interrupt can arrive
  // after a successful return and must not cancel an unrelated delivery.
  bool terminated = false;
  int Status(pyv8c::Result::Status status) noexcept {
    terminated = status == pyv8c::Result::Terminated;
    return static_cast<int>(status);
  }

  EngineSession(std::span<const uint8_t> idl, const char *environment,
                const OverrideEntry *entries, std::size_t count,
                std::uint64_t worker_id, const char *worker_url,
                OwnerWake wake, void *wake_data, LogSink log, void* log_data,
                const EngineProfile *profile)
      : bindings(engine, idl, worker_id, worker_url, wake, wake_data, log, log_data) {
    if (environment || profile)
      bindings.Environment(environment ? environment : "", profile);
    for (std::size_t i = 0; i < count; ++i) {
      const auto &e = entries[i];
      bindings.Override(e.interface_name, e.member, e.kind, e.fixed, e.callback,
                        e.data);
    }
  }
  pyv8c::Realm &Current() {
    // The navigation owner commits about:blank immediately after creation.
    // The standalone target instead installs a Realm on its first evaluation.
    if (!realm)
      realm = std::make_unique<pyv8c::Realm>(agent, bindings.installer());
    return *realm;
  }
};

std::uint32_t nr_engine_abi() noexcept { return 0x4e520015U; }

std::int32_t nr_engine_initialize(const char *directory) noexcept {
  if (!directory)
    return 1;
  try {
    std::lock_guard guard(service_mutex);
    if (!platform) {
#if defined(_WIN32)
      auto path = std::filesystem::u8path(directory) / "icudtl.dat";
#else
      auto path = std::filesystem::path(directory) / "icudtl.dat";
#endif
      if (!std::filesystem::is_regular_file(path))
        return 7;
      platform = std::make_unique<pyv8c::Platform>(path.string().c_str());
    }
    return 0;
  } catch (...) {
    return 255;
  }
}

std::int32_t nr_engine_shutdown() noexcept {
  std::lock_guard guard(service_mutex);
  if (platform && platform->InUse())
    return 1;
  platform.reset();
  return 0;
}

std::int32_t nr_engine_create(const uint8_t *idl, std::size_t len,
                              const char *environment,
                              const OverrideEntry *entries, std::size_t count,
                              EngineSession **out, Sink sink,
                              void *data, std::uint64_t worker_id,
                              const char *worker_url, OwnerWake wake,
                              void *wake_data, LogSink log, void* log_data,
                              const EngineProfile *profile) noexcept {
  if (!idl || !len || !out || !sink || (count && !entries) || !wake || !wake_data ||
      ((log == nullptr) != (log_data == nullptr)) ||
      (worker_id != 0) != (worker_url != nullptr))
    return 1;
  *out = nullptr;
  return Invoke(sink, data, [&] {
    *out = new EngineSession({idl, len}, environment, entries, count,
                             worker_id, worker_url, wake, wake_data, log, log_data, profile);
    return 0;
  });
}
std::int32_t nr_engine_eval(EngineSession *session, const char *source,
                            std::size_t size, const char *filename,
                            std::size_t filename_len, std::uint8_t mode,
                            Sink sink, void *data) noexcept {
  if (!session || !source || !filename || !sink || mode > 4)
    return 1;
  return Invoke(sink, data, [&] {
    auto &realm = session->Current();
    if (mode == 4) {
      auto *vm = session->vm;
      v8::Isolate::Scope entered(vm);
      v8::HandleScope handles(vm);
      const auto ctx = realm.context();
      const bool top_level = !vm->InContext();
      v8::Context::Scope scope(ctx);
      v8::TryCatch catcher(vm);
      std::string_view src(source, size);
      std::string_view file(filename, filename_len);
      v8::Local<v8::String> text, name;
      v8::Local<v8::Script> compiled;
      v8::Local<v8::Value> ignored;
      std::optional<v8::ScriptOrigin> origin;
      bool ok = src.size() <= v8::String::kMaxLength &&
                file.size() <= v8::String::kMaxLength &&
                v8::String::NewFromUtf8(vm, src.empty() ? "" : src.data(),
                                        v8::NewStringType::kNormal,
                                        static_cast<int>(src.size()))
                    .ToLocal(&text);
      if (ok && !file.empty() &&
          v8::String::NewFromUtf8(vm, file.data(), v8::NewStringType::kNormal,
                                  static_cast<int>(file.size()))
              .ToLocal(&name)) {
        origin.emplace(name);
      }
      if (ok) {
        ok = v8::Script::Compile(ctx, text, origin ? &*origin : nullptr)
                 .ToLocal(&compiled) &&
             compiled->Run(ctx).ToLocal(&ignored);
      }
      if (catcher.HasTerminated() || vm->IsExecutionTerminating()) {
        return session->Status(pyv8c::Result::Terminated);
      }
      if (!ok && catcher.HasCaught()) {
        session->bindings.ReportError(ctx, catcher, file);
        if (catcher.HasTerminated() || vm->IsExecutionTerminating()) {
          return session->Status(pyv8c::Result::Terminated);
        }
      }
      if (top_level) session->agent.queue()->PerformCheckpoint(vm);
      if (catcher.HasTerminated() || vm->IsExecutionTerminating()) {
        return session->Status(pyv8c::Result::Terminated);
      }
      return session->Status(pyv8c::Result::Ok);
    }
    const auto result = realm.Evaluate({source, size}, {filename, filename_len},
                                       static_cast<pyv8c::EvalMode>(mode));
    sink(data, result.text.data(), result.text.size());
    return session->Status(result.status);
  });
}
std::int32_t nr_engine_selector_matches(EngineSession *session,
                                        const char *selector,
                                        std::size_t size, Sink sink,
                                        void *data) noexcept {
  if (!session || !session->realm || !sink || (size && !selector)) {
    if (sink) {
      const std::string_view message("Invalid selector call");
      sink(data, message.data(), message.size());
    }
    return -1;
  }
  return pyv8c::bridge::bindings_selector_matches(
      session->bindings.session(), session->realm->id(), selector, size, sink,
      data);
}
std::int32_t nr_engine_input(EngineSession *session, const char *command,
                             std::size_t size, Sink sink, void *data) noexcept {
  if (!session || !session->realm || !sink || (size && !command)) {
    if (sink) {
      const std::string_view message("Invalid input call");
      sink(data, message.data(), message.size());
    }
    return -1;
  }
  const auto result = session->bindings.Input(
      *session->realm, {command ? command : "", size}, sink, data);
  return session->Status(result.status);
}
// Only this operation is allowed off-owner, protected by the current JS ticket.
void nr_engine_interrupt(EngineSession *session) noexcept {
  session->vm->TerminateExecution();
}
void nr_engine_reset(EngineSession *session) noexcept {
  session->vm->CancelTerminateExecution();
  if (session->terminated && session->realm) {
    session->terminated = false;
    v8::Isolate::Scope entered(session->vm);
    v8::HandleScope handles(session->vm);
    pyv8c::bridge::ResetDelivery(session->realm->context());
  }
}
void nr_engine_destroy(EngineSession *session) noexcept { delete session; }
std::int32_t nr_engine_diagnostics(EngineSession *session, bool reset,
                                   Sink sink, void *data) noexcept {
  if (!session || !sink)
    return 1;
  return Invoke(sink, data, [&] {
    auto report = session->bindings.Diagnostics(reset);
    sink(data, report.data(), report.size());
    return 0;
  });
}

std::int32_t nr_engine_trace(EngineSession *session, const char *command,
                             std::size_t size, Sink sink, void *data) noexcept {
  if (!session || !command || !sink)
    return 1;
  return session->bindings.Trace({command, size}, sink, data) ? 0 : 1;
}

extern "C" bool bindings_resources(pyv8c::bridge::Session*, std::uint32_t, ResourceSink, void*) noexcept;
extern "C" bool bindings_resource_complete(pyv8c::bridge::Session*,std::uint32_t,std::uint64_t,EngineResourceResponse*) noexcept;

bool nr_engine_resources(EngineSession* s,ResourceSink emit,void* data) noexcept {
  return s && s->realm && emit && bindings_resources(s->bindings.session(),s->realm->id(),emit,data);
}
bool nr_engine_resource_complete(EngineSession* s,std::uint64_t id,EngineResourceResponse* response) noexcept {
  return s && s->realm && response && bindings_resource_complete(s->bindings.session(),s->realm->id(),id,response);
}

std::uint64_t nr_engine_task_wait(EngineSession *session) noexcept {
  return session && session->realm ? session->bindings.TaskWait(*session->realm) : UINT64_MAX;
}
std::int32_t nr_engine_task_run(EngineSession *session, Sink sink, void *data) noexcept {
  if (!session || !session->realm || !sink)
    return 1;
  return Invoke(sink, data, [&] {
    const auto result = session->bindings.RunTask(*session->realm);
    if (result.status == pyv8c::Result::Exception)
      sink(data, result.text.data(), result.text.size());
    return session->Status(result.status);
  });
}
#ifdef PYV8C_NAVIGATION
std::int32_t nr_engine_commit(EngineSession *session, const char *snapshot,
                              std::size_t size, std::uint64_t elapsed_ns, Sink sink,
                              void *data) noexcept {
  if (!session || !snapshot || !sink)
    return 1;
  return Invoke(sink, data, [&] {
    auto replacement = std::make_unique<pyv8c::Realm>(
        session->agent, session->bindings.installer(elapsed_ns));
    {
      v8::Isolate::Scope entered(session->vm);
      v8::HandleScope handles(session->vm);
      const auto context = replacement->context();
      v8::Context::Scope scope(context);
      session->bindings.Mount(context, {snapshot, size});
    }
    if (!pyv8c::bridge::bindings_document_meta(session->bindings.session(),
                                               replacement->id(), sink, data))
      throw std::runtime_error("Failed to read committed document metadata");
    session->realm.swap(replacement);
    return 0;
  });
}
void nr_engine_cancel_load(EngineSession* session) noexcept {
  if (!session || !session->realm) return;
  v8::Isolate::Scope entered(session->vm);
  v8::HandleScope handles(session->vm);
  pyv8c::bridge::CancelLoad(session->realm->context());
}
#endif
