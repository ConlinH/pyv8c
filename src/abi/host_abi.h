#pragma once
#include <cstddef>
#include <cstdint>
#if defined(_WIN32) && !defined(PYV8C_V8_HOST_EXPORTS)
#define NR_API __declspec(dllimport)
#else
#define NR_API
#endif
inline constexpr std::uint32_t kHostAbiVersion = 16;

struct ResourceRequestView;
struct BrowserConfig;
struct BrowserHost;
struct PageHost;
struct HostOperation;
struct CompletionQueue;
// Evaluation uses UTF-8; request replies are binary HPR1. Reply memory belongs to this DLL.
// Payload is length-delimited, immutable and need not end in NUL.
// Only nr_reply_free may release it, even after the page has closed.
inline constexpr std::uint32_t kCorePayload = 1;
struct HostReply { std::int32_t status; std::uint32_t storage; std::uint64_t object; char* data; std::size_t size; };
static_assert(sizeof(HostReply) == 32 && alignof(HostReply) == 8 &&
              offsetof(HostReply, object) == 8 && offsetof(HostReply, data) == 16 && offsetof(HostReply, size) == 24);
// The producing module owns the reply. Release once after V8 copies the bytes.
struct ExtensionResult {
  const char* data;
  std::size_t size;
  void (*release)(const char*, std::size_t);
};
using HostExtension = std::int32_t(*)(void*, const char*, std::size_t, ExtensionResult*);
// Borrowed during page creation. Either a fixed JSON value or a callback.
struct ExtensionEntry {
  const char* json;
  const char* frame_json;
  HostExtension callback;
  void* data;
  std::uint32_t id;
};
static_assert(sizeof(ExtensionEntry) == 40 && offsetof(ExtensionEntry, id) == 32);
static_assert(sizeof(ExtensionResult) == 24 && offsetof(ExtensionResult, release) == 16);
extern "C" {
NR_API std::uint32_t nr_host_abi_version();
NR_API std::int32_t nr_initialize(const char* icu_directory);
NR_API std::int32_t nr_shutdown();
// SDK owns the plan. Config must outlive the browser and all its groups.
// Sink values are borrowed. UINT32_MAX denotes the UA and language pair.
using ConfigSink = void (*)(void*, std::uint32_t, const char*, const char*);
NR_API std::int32_t nr_config_load(const char*, const char*, const char*, BrowserConfig**, HostReply*);
NR_API void nr_config_destroy(BrowserConfig*);
NR_API std::int32_t nr_config_environment(const BrowserConfig*, const char*, void*, ConfigSink, HostReply*);
NR_API std::int32_t nr_config_member(const BrowserConfig*, const char*, const char*, HostReply*);
NR_API std::int32_t nr_config_fixed(const BrowserConfig*, const char*, void*, ConfigSink, HostReply*);
NR_API std::int32_t nr_browser_create(const BrowserConfig*, BrowserHost**);
// Synchronous page commands run on the native owner. Never call these
// from an extension executing on that owner. Shutdown interrupts active JS.
NR_API std::int32_t nr_profile_create(BrowserHost*, const char*, const char*, HostReply*);
NR_API std::int32_t nr_profile_diagnostics(BrowserHost*, std::uint64_t profile, bool reset, HostReply*);
NR_API std::int32_t nr_page_create(BrowserHost*, std::uint64_t profile, const ExtensionEntry*, std::size_t,
                                  PageHost** group, HostReply*);
NR_API std::int32_t nr_profile_close(BrowserHost*, std::uint64_t object);
NR_API std::int32_t nr_navigation_submit(PageHost*, std::uint64_t page, const char* url, std::uint64_t timeout_ns, HostOperation**);
NR_API std::int32_t nr_document_replace(PageHost*, std::uint64_t page, HostReply*);
NR_API std::int32_t nr_request(PageHost*, std::uint64_t page, const ResourceRequestView*, std::uint64_t timeout_ns, HostOperation**);
NR_API std::int32_t nr_evaluate(PageHost*, std::uint64_t page, const char* source, std::uint64_t timeout_ns, HostOperation**);
NR_API std::int32_t nr_operation_wait(HostOperation*, std::uint64_t timeout_ns, HostReply*);
NR_API void nr_operation_trace_timeout(HostOperation*);
NR_API std::int32_t nr_operation_cancel(HostOperation*);
NR_API void nr_operation_destroy(HostOperation*);
NR_API std::int32_t nr_completion_create(CompletionQueue**);
NR_API std::int32_t nr_operation_subscribe(HostOperation*, CompletionQueue*, std::uint64_t key);
NR_API std::int32_t nr_completion_wait(CompletionQueue*, std::uint64_t* key);
NR_API void nr_completion_close(CompletionQueue*);
NR_API void nr_completion_destroy(CompletionQueue*);
NR_API std::int32_t nr_browser_close(BrowserHost*);
NR_API std::int32_t nr_page_close(BrowserHost*, std::uint64_t profile, PageHost*);
NR_API void nr_page_destroy(PageHost*);
NR_API void nr_browser_destroy(BrowserHost*);
NR_API void nr_reply_free(HostReply*);
}
