#pragma once
#include <cstddef>
#include <cstdint>
#include "engine_resources.h"

#if defined(_WIN32)
#define NR_ENGINE_API __declspec(dllexport)
#else
#define NR_ENGINE_API __attribute__((visibility("default")))
#endif

// Engine primitives shared by all owner threads. Views are borrowed; an opaque
// response-body lease may transfer while its allocator stays in the source DLL.
struct EngineSession;
using ResourceSink = void (*)(void*,const EngineResourceCommand*);
using Sink = void (*)(void*, const char*, std::size_t);
// Sync, host-owned Jar; neither read, write nor sink may call JS or run a loader.
using ReadCookies = bool (*)(const void*, const char*, std::size_t, Sink, void*);
using WriteCookies = bool (*)(const void*, const char*, std::size_t, const char*, std::size_t);
// Sync, host-owned resource loader for worker script imports. Neither callback nor sinks may call JS.
using FetchResource = bool (*)(const void*, const char*, std::size_t, const char*, std::size_t,
                               std::uint16_t*, Sink, void*, Sink, void*);
// Borrowed until nr_engine_destroy returns. May run on other threads; the
// callback only wakes the owner and never calls back into the engine.
using OwnerWake = void (*)(void*);
using LogSink = bool (*)(void*, std::uint8_t, const char*, std::size_t);
using Extension = int (*)(void*, const char*, std::size_t, Sink, void*);
struct OverrideEntry {
  // Null fixed and callback denote environment provenance only (trace).
  const char *interface_name, *member, *kind, *fixed;
  Extension callback;
  void* data;
};
static_assert(sizeof(OverrideEntry) == 48 && offsetof(OverrideEntry, data) == 40);
extern "C" {
// Engine ABI has its own namespace and version, independent of the legacy Host SDK.
// Allocated and released by Rust inside the engine DLL. The caller owns
// one reference. Session creation only borrows it for the duration of the call.
struct EngineProfile;
// Keep the jar and host alive through destruction of the profile and all sessions.
EngineProfile* nr_engine_profile_create(ReadCookies, WriteCookies, const void* jar,
                                        FetchResource = nullptr,
                                        const void* host = nullptr) noexcept;
void nr_engine_profile_destroy(EngineProfile*) noexcept;
bool nr_engine_profile_storage_load(EngineProfile*, const char* data, std::size_t size) noexcept;
bool nr_engine_profile_storage_export(const EngineProfile*, Sink, void* data) noexcept;
NR_ENGINE_API std::uint32_t nr_engine_abi() noexcept;
NR_ENGINE_API std::int32_t nr_engine_initialize(const char* directory) noexcept;
NR_ENGINE_API std::int32_t nr_engine_shutdown() noexcept;
NR_ENGINE_API std::int32_t nr_engine_create(const std::uint8_t* idl, std::size_t idl_len,
                                            const char* environment, const OverrideEntry*,
                                            std::size_t count, EngineSession** out, Sink sink,
                                            void* data, std::uint64_t worker_id,
                                            const char* worker_url, OwnerWake wake,
                                            void* wake_data, LogSink log, void* log_data,
                                            const EngineProfile* profile) noexcept;
std::int32_t nr_engine_catalog_idl(const std::uint8_t*,std::size_t,Sink,void*) noexcept;
// Source and filename are borrowed UTF-8 spans. Empty filenames denote anonymous scripts.
// mode: 0=discard, 1=ToString, 2=Boolean ("1"/"0"), 3=JSON.stringify, 4=worker entry.
NR_ENGINE_API std::int32_t nr_engine_eval(EngineSession*, const char* source, std::size_t size,
                                          const char* filename, std::size_t filename_len,
                                          std::uint8_t mode, Sink sink, void* data) noexcept;
// Owner-only asynchronous script. Start returns [Promise, cancel function] in V8.
// Take returns 3 while pending and consumes the settled result as JSON.
// Cancel consumes the handle before invoking the function. Bytes are borrowed.
enum class PromiseOp : std::uint8_t { Start, Take, Cancel };
NR_ENGINE_API std::int32_t nr_engine_promise(EngineSession*, std::uint64_t ticket, PromiseOp,
                                              const char* source, std::size_t size,
                                              Sink, void*) noexcept;
// Owner only. Returns 1 if selector matches in current document, 0 if not,
// or -1 with UTF-8 error message emitted to sink. Does not enter V8.
NR_ENGINE_API std::int32_t nr_engine_selector_matches(EngineSession*, const char* selector,
                                                      std::size_t size, Sink sink,
                                                      void* data) noexcept;
// Owner only. Dispatches a structured host input command in the current document.
NR_ENGINE_API std::int32_t nr_engine_input(EngineSession*, const char* command, std::size_t size,
                                           Sink sink, void* data) noexcept;
// Owner only. UINT64_MAX means no deadline; UINT64_MAX-1 requests a drain;
// UINT64_MAX-2 acknowledges a completed top-level load once; UINT64_MAX-3
// requests an orderly exit from this owner's task loop; UINT64_MAX-4
// acknowledges a completed top-level DOMContentLoaded once.
// Synchronous typed views; kind=0 cancels a ticket. Completion consumes an owned
// body by clearing its input lease. No V8 entry during drain/completion.
NR_ENGINE_API bool nr_engine_resources(EngineSession*, ResourceSink, void*) noexcept;
NR_ENGINE_API bool nr_engine_resource_complete(EngineSession*,std::uint64_t,EngineResourceResponse*) noexcept;
NR_ENGINE_API std::uint64_t nr_engine_task_wait(EngineSession*) noexcept;
NR_ENGINE_API std::int32_t nr_engine_task_run(EngineSession*, Sink, void*) noexcept;
NR_ENGINE_API void nr_engine_interrupt(EngineSession*) noexcept;
NR_ENGINE_API void nr_engine_reset(EngineSession*) noexcept;
NR_ENGINE_API void nr_engine_destroy(EngineSession*) noexcept;
NR_ENGINE_API std::int32_t nr_engine_diagnostics(EngineSession*, bool, Sink, void*) noexcept;
NR_ENGINE_API std::int32_t nr_engine_trace(EngineSession*, const char* command, std::size_t size,
                                           Sink, void*) noexcept;
#ifdef PYV8C_NAVIGATION
// On status 0, emits UTF-8 JSON {"url","origin"} for the committed document via sink.
NR_ENGINE_API std::int32_t nr_engine_commit(EngineSession*, const char*, std::size_t,
                                            std::uint64_t elapsed_ns, Sink sink,
                                            void* data) noexcept;
NR_ENGINE_API void nr_engine_cancel_load(EngineSession*) noexcept;
#endif
}
