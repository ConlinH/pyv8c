#pragma once
#include "bridge.h"
#include "override.h"
#include <trace.h>
#include "bridge/bindings.h"
#include <v8.h>
#include <v8-external-memory-accounter.h>
#include <span>
#include <vector>
#include <memory>
#include <unordered_map>

namespace pyv8c::bridge {
using Info = v8::FunctionCallbackInfo<v8::Value>;
struct State;
struct RealmModules;
State* Owner(v8::Local<v8::Object>, v8::Local<v8::Context>&);
v8::Local<v8::Object> Descriptor(v8::Isolate*, v8::Local<v8::Value>, Id);
struct State {
  explicit State(v8::Isolate*, std::span<const std::uint8_t>, std::uint64_t worker_id,
                 const char* worker_url, Bindings::Wake, void* wake_data,
                 Bindings::LogSink, void* log_data);
  ~State();
  v8::Isolate* const vm;
  View view{};
  // Isolate-local templates only. Contexts own all JS constructors and prototypes.
  std::vector<v8::Global<v8::FunctionTemplate>> templates;
  Session* session;
  v8::ExternalMemoryAccounter external;
  std::size_t reported_bytes = 0;
  bool tracks_external = false;
  void AccountExternal(std::size_t bytes);
  static void AfterGc(v8::Isolate*, v8::GCType, v8::GCCallbackFlags, void*);
  static constexpr int kState = 1, kBrands = 2, kSingletonCount = 5;
  struct ConstructFrame {
    v8::Local<v8::Object> target;
    v8::Local<v8::Object> proto;
    v8::Local<v8::Object> ctor;
    bool constructed = false;
    ConstructFrame* prev = nullptr;
  };
  ConstructFrame* construct_stack = nullptr;
  void DrainReactions();
  v8::Local<v8::Object> ConstructRegistered(v8::Local<v8::Context> ctx, std::uint64_t registry,
                                            std::uint64_t entry_id);
  // Only live V8 Contexts are pinned here. Rust owns their relationships,
  // lifetimes, access tokens and the instructions delivered to each Realm.
  std::unordered_map<Id, v8::Global<v8::Context>> contexts;
  std::unordered_map<Id, std::unique_ptr<RealmModules>> realm_modules;
  v8::Local<v8::Context> FindContext(Id) const;
  v8::Local<v8::Context> Install(v8::MicrotaskQueue*, Id realm, v8::Local<v8::Object> proxy = {});
  void Mount(v8::Local<v8::Context>, std::string_view);
  // Clear engine-owned strong callback roots after Rust has retired the Realm.
  void ClearRealmHandles(v8::Local<v8::Context>) noexcept;
  void ReleaseWrapper(std::uint64_t) noexcept;
  void CreateContext(v8::Local<v8::Context>, Id replace);
  Result RunLoad(Id origin, bool nested);
  void Protect(v8::Local<v8::ObjectTemplate>, Id);
  void DenyAccess();
  std::unordered_map<Id, v8::Global<v8::FunctionTemplate>> remote_templates;
  v8::Local<v8::String> Text(Id offset) const {
    return v8::String::NewFromUtf8(vm, view.strings + offset, v8::NewStringType::kInternalized)
        .ToLocalChecked();
  }
  std::span<const Member> Members(const Interface& type) const {
    return {view.members + type.first, type.count};
  }
  struct Override;
  static void Call(const Info&);
  static void CallOverride(const Info&);
  static void CallInstance(const Info&);
  v8::FunctionCallback Callback(Id slot) const;
  bool IllegalCall(Id index, const Info& info) const {
    const auto& type = view.interfaces[view.slots[index].owner];
    return info.IsConstructCall() ? type.call_slot == index : type.slot == index;
  }
  void Invoke(Id, const Info&, const Override* = nullptr);
  void Observe(Id, const Info&, const Override*);
  void AttachProperties(v8::Local<v8::ObjectTemplate>, Id);
  void ProbeProperty(v8::Local<v8::Context>, v8::Local<v8::Object>, Id, TraceProperty::Kind,
                     v8::Local<v8::String>, v8::Local<v8::Value>, bool) noexcept;
  const std::uint8_t* trace_probes = nullptr;
  const std::uint8_t* trace_slots = nullptr;
  bool probing = false;
  Id trace_limit = 0;
  Id trace_filters = 0;
  Id trace_depth = 0;
  std::uint64_t trace_call_sequence = 0;
  Id generation = 0;
  int RealmKey() const { return kBrands + 2 * view.count + kSingletonCount; }
  Id RealmId(v8::Local<v8::Context> ctx) const {
    return ctx->GetEmbedderData(RealmKey()).As<v8::Uint32>()->Value();
  }
  int TimerKey() const { return RealmKey() + 2; }
  int ResolverKey() const { return RealmKey() + 4; }
  int LoadKey() const { return RealmKey() + 5; }
  int ObserverKey() const { return RealmKey() + 3; }
  int FrameKey() const { return RealmKey() + 6; }
  int RejectionKey() const { return RealmKey() + 7; }
  int ValueKey() const { return RealmKey() + 8; }
  v8::MicrotaskQueue* microtask_queue = nullptr;
  bool EnsureBrand(v8::Local<v8::Context>, Id);
  bool GlobalReceiver(const Slot&, v8::Local<v8::Object>, v8::Local<v8::Context>&) const;
  void Service(Id, const Info&);
  void ReturnService(const Info&, const ServiceReply&, v8::Local<v8::Context>);
  v8::MaybeLocal<v8::Array> StringList(v8::Local<v8::Context>, const ServiceReply&);
  struct Override {
    std::string fixed;
    Extension callback;
    void* data;
    enum Flags : std::uint8_t { Class = 1, Initialize = 2, CallableObject = 4, Static = 8 };
    std::string script;
    std::uint8_t flags;
    bool Callable() const { return callback || !script.empty(); }
  };
  std::unordered_map<Id, Override> overrides, instance_calls;
  void InvokeOverride(Id, const Override&, const Info&);
  void ReturnPromise(const Info&, v8::Local<v8::Value>, bool reject);
  std::uint64_t Unwrap(v8::Local<v8::Object>);
  void Bind(v8::Local<v8::Object>, std::uint64_t, Id brand = absent);
  v8::Local<v8::Object> Lookup(std::uint64_t);
  v8::Local<v8::Object> Wrap(v8::Local<v8::Context>, Id, std::uint64_t);
  v8::Local<v8::Object> WrapService(v8::Local<v8::Context>, v8::Local<v8::Object>, const ServiceReply&);
  bool LinkObjects(v8::Local<v8::Context>, v8::Local<v8::Object>, const ServiceReply&);
  struct Wrapper {
    State* owner;
    std::uint64_t id;
    Id brand;
    std::uint64_t anchor = 0;
    v8::Global<v8::Object> handle;
  };
  std::unordered_map<std::uint64_t, std::unique_ptr<Wrapper>> wrappers;
};
}  // namespace pyv8c::bridge
