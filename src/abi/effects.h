#pragma once
#include "bridge.h"

namespace pyv8c::bridge {
struct EffectArgs {
  std::uint64_t receiver, argument, callback;
  const std::uint16_t* text;
  std::size_t length;
  Id bits, present;
  const std::uint64_t* values;  // Borrowed native IDs or IEEE-754 number bits after conversion.
  std::size_t count;
};
struct Effect {
  enum Kind : Id {
    Undefined,
    Boolean,
    Integer,
    Text,
    Bind,
    Retain,
    Release,
    Associate,
    Invoke,
    Reference,
    Sequence,
    Throw,
    Enqueue,
    Schedule,
    Cancel,
    Detail,
    DetailSlot,
    Observer,
    Watch,
    Disconnect,
    Take,
    Handler,
    SetHandler,
    Commands,
    ThrowValue,
    Number,
    StoreDetail,
    RegistryGet,
    RegistryGetName,
    RegistryWhenDefined
  } kind;
  bool release, checkpoint;
  std::uint8_t handler;
  bool refresh;
  std::uint64_t value;
  // Synchronous borrow. Text: UTF-16; Take/Sequence/observer Invoke: wrapper IDs;
  // Disconnect: ObserverRelease. Consume before calling JS or Rust again.
  const void* data;
  std::size_t length;
  std::uint64_t related;
};
// Ordered V8 actions. Copy the borrowed array before calling back into Rust.
struct EffectCommand {
  enum Op : Id {
    Create, Link, Unlink, StoreArgument, StoreObject, CopyValue,
    Release, Reject, Dispatch, Hold, Subscribe, Unsubscribe,
    DispatchEvent, Continue, StoreSerialized
  } op;
  Id destination;  // Brand for Create/StoreObject; resolver Realm for Reject.
  std::uint64_t object, value;
  const char* name;  // Static string, only for Dispatch.
};
static_assert(sizeof(EffectCommand) == 32 && offsetof(EffectCommand, object) == 8);
struct ObserverRelease {
  std::uint64_t observer, target;
  enum Kind : Id { Records, Target, Callback } kind;
};
static_assert(sizeof(ObserverRelease) == 24 && offsetof(Effect, value) == 8);
static_assert(sizeof(EffectArgs) == 64 && sizeof(Effect) == 40);
struct DataReply;
struct Task {
  Id timer, realm;
  std::uint64_t resolver;
  bool load, delivery, frame;
};
static_assert(sizeof(Task) == 24 && offsetof(Task, resolver) == 8);
struct FrameStep {
  enum Kind : Id { Done, InvokeCallback, InvokeObserver, ReportError } kind;
  bool checkpoint;
  std::uint64_t target;
  double timestamp;
  const char* message;
  std::size_t message_len;
};
static_assert(sizeof(FrameStep) == 40 && offsetof(FrameStep, target) == 8);
extern "C" {
Id bindings_open_timeline(Session*, std::uint64_t elapsed_ns) noexcept;
void bindings_close_timeline(Session*, Id realm) noexcept;
std::uint64_t bindings_task_wait(Session*, Id realm) noexcept;
bool bindings_cancel_load(Session*, Id root, Id realm) noexcept;
bool bindings_begin_task(Session*, Id realm, DataReply*, Task*) noexcept;
void bindings_discard_timer(Session*, Id realm, Id timer) noexcept;
bool bindings_finish_timer(Session*, Id realm, bool completed) noexcept;
bool bindings_frame_step(Session*, Id realm, FrameStep*, DataReply*) noexcept;
void bindings_frame_end(Session*, Id realm, bool completed) noexcept;
void bindings_discard_frame_callback(Session*, Id realm, Id id) noexcept;
std::uint64_t bindings_global(Session*, Id realm) noexcept;
bool bindings_lifecycle(Session*, std::uint64_t, const char*, bool, Effect*) noexcept;
bool bindings_begin_external_event(Session*, std::uint64_t target, std::uint64_t event, Effect*) noexcept;
bool bindings_effect(Session*, Id slot, const EffectArgs*, Effect*) noexcept;
bool bindings_observer_batch(Session*, Id realm, Effect*) noexcept;
bool bindings_observer_deliver(Session*, std::uint64_t observer, Effect*) noexcept;
bool bindings_observer_reset(Session*, Id realm, bool retiring, Effect*) noexcept;
bool bindings_event_path(const Session*, std::uint64_t event, const std::uint64_t** handles,
                         std::size_t* count, ServiceReply* links) noexcept;
void bindings_handler_result(Session*, std::uint64_t event, bool returned_false) noexcept;
bool bindings_related(Session*, std::uint64_t owner, Effect*) noexcept;
bool bindings_deadline(Session*, std::uint64_t target, Effect*) noexcept;
bool bindings_resume(Session*, std::uint64_t receiver, std::uint64_t argument, bool cancel, Effect*) noexcept;
bool bindings_script_error(Session*, Id realm,
                           const std::uint16_t* message, std::size_t message_len,
                           const std::uint16_t* filename, std::size_t filename_len,
                           Id lineno, Id colno, Id* brand, std::uint64_t* handle) noexcept;
bool bindings_error_details(const Session*, std::uint64_t event,
                            const std::uint16_t** message, std::size_t* message_len,
                            const std::uint16_t** filename, std::size_t* filename_len,
                            Id* lineno, Id* colno) noexcept;
bool bindings_finish_error_event(Session*, Id realm, std::uint64_t event) noexcept;
bool bindings_microtask_event(Session*, Id realm, std::uint64_t* target, const char** name,
                              bool* bubbles, ServiceReply* links) noexcept;
bool bindings_effect_continue(Session*, std::uint64_t token, bool accepted, Effect* out) noexcept;
bool bindings_effect_task(Session*, std::uint64_t id, Effect* out) noexcept;
bool bindings_serialized_payload(Session*, std::uint64_t object, const std::uint8_t** bytes,
                                 std::size_t* len, std::uint64_t* token) noexcept;
std::uint64_t bindings_promise_rejected(Session*, Id realm) noexcept;
bool bindings_promise_handled(Session*, Id realm, std::uint64_t id) noexcept;
void bindings_microtasks_completed(Session*) noexcept;
bool bindings_begin_rejection_event(Session*, Id realm, bool handled, Id* brand,
                                    std::uint64_t* handle) noexcept;
void bindings_finish_rejection(Session*, Id realm, std::uint64_t id, bool handled) noexcept;
struct ConstructorProperty {
  const char* name;
  Id callback_mask;
  enum Conversion : Id { CollectStrings, ConvertStrings, Read } conversion;
};
struct ReactionStep {
  enum Kind : Id { Done, Upgrade, Callback, ResolvePromise, DispatchEvent } kind;
  Id realm, callback_index, fallback_brand;
  std::uint64_t registry, entry_id, target, args[2], ticket;
  const char* attr_name;
  std::size_t attr_len;
  const char* old_val;
  std::size_t old_len;
  const char* new_val;
  std::size_t new_len;
  bool has_old, has_new;
  enum Arguments : std::uint8_t { None, Handles, NullableStrings } arguments;
  ServiceReply links;
};
static_assert(sizeof(ReactionStep) == 184 && offsetof(ReactionStep, links) == 120);
std::uint64_t bindings_default_registry(const Session*, Id realm) noexcept;
bool bindings_define_begin(Session*, Id realm, std::uint64_t registry,
                           const std::uint16_t* name, std::size_t name_len,
                           std::uint64_t existing_entry, bool is_ctor, bool has_extends,
                           const char* const** proto_props, std::size_t* proto_count,
                           const ConstructorProperty** ctor_props, std::size_t* ctor_count,
                           Effect* error) noexcept;
bool bindings_define_commit(Session*, Id realm, std::uint64_t registry,
                            const std::uint16_t* name, std::size_t name_len,
                            const std::uint16_t* attrs, std::size_t attrs_len,
                            Id callback_mask, bool ok, std::uint64_t* entry_id,
                            Effect* error) noexcept;
bool bindings_super_construct(Session*, Id realm, std::uint64_t registry,
                              std::uint64_t entry_id, ServiceReply* out) noexcept;
bool bindings_construct_fallback(Session*, Id realm, std::uint64_t registry,
                                 std::uint64_t entry_id, ServiceReply* out) noexcept;
bool bindings_drain_reaction(Session*, ReactionStep* step) noexcept;
void bindings_reaction_result(Session*, Id realm, std::uint64_t target,
                              std::uint64_t entry_id, bool ok) noexcept;
bool bindings_begin_reactions(Session*) noexcept;
void bindings_end_reactions(Session*) noexcept;
std::int32_t bindings_input(Session*, Id realm, const char* command, std::size_t size,
                            Effect* out,
                            void (*sink)(void*, const char*, std::size_t),
                            void* data) noexcept;
}
}  // namespace pyv8c::bridge
