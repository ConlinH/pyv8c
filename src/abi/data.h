#pragma once
#include "bridge.h"

namespace pyv8c::bridge {
// A Group's payload counts its following argument cells, including nested groups.
// The engine never validates a sequence's domain-specific length while iterating.
struct DataArg {
  enum Tag : Id { Missing, Text, Bytes, Handle, Number, Boolean, Group, Enum, Serialized } tag;
  Id size;
  std::uint64_t payload;
  const void* data;
};
struct DataObject {
  std::uint64_t handle;
  Id brand;
};
struct Slice {
  const char* data;
  std::size_t size;
};
struct DataItem {
  DataObject object;
  Slice text;
};
struct DataField {
  const char* name;
  std::size_t size;
  Id kind;   // 0 = Number, 1 = Boolean, 2 = Object, 3 = Utf8Text, 4 = Uint8Array, 5 = Json
  Id brand;
  std::uint64_t handle;
  double number;
};
struct Iteration {
  Slice items[2];
  DataObject objects[2];
  Id count;
};
struct DataReply {
  enum Kind : Id {
    Undefined, Null, Boolean, Number, Text, Strings, Bind, Object, SameObject,
    TypeError, RangeError, Throw, Iterator, ForEach, Bytes, Encoded, Date, Deferred, Buffer,
    Json, RejectReason, Actions, Deadline, ExternalBytes, Objects, Serialized, WriteView, Items,
    RunScripts, Record, Retained, BindView, ObjectView, Observable,
    ScheduleCallback, CancelCallback, FrozenNumbers, FrozenObjects, Callback, EffectTask, RejectionTask
  } kind;
  Id brand;
  std::uint64_t handle;
  double number;
  std::uint64_t related;  // Wrapper, resolver root, cache token or Actions owner Realm by kind.
  const void* data;
  std::size_t size;
  void* storage;
};
static_assert(sizeof(DataArg) == 24 && sizeof(DataObject) == 16 && sizeof(DataReply) == 56);
static_assert(sizeof(Slice) == 16 && sizeof(DataItem) == 32 && sizeof(DataField) == 40 && sizeof(Iteration) == 72);
struct EngineAction {
  enum Kind : Id { Done, Retain, Release, Dispatch, Invalidate } kind;
  std::uint64_t target, ticket;
  const char* name;
};
static_assert(sizeof(EngineAction) == 32);
enum class CloneStage : Id { Prepare, Serialized, Shared, Wasm, Failed };
enum TransferFact : Id { Duplicate = 1, Other = 2, Detached = 4, NotDetachable = 8, CrossOwner = 16 };
// All spans are borrowed only during submission. Rust owns the resulting
// contiguous bytes, native snapshots and transfer decisions.
struct ClonePacket {
  std::uint64_t receiver;
  Id slot, realm, caller;
  const DataArg* args;
  std::size_t arg_count;
  const std::uint64_t* ports;
  std::size_t port_count;
  const DataObject* objects;
  std::size_t object_count;
  const std::uint8_t* bytes;
  std::size_t byte_count;
};
static_assert(sizeof(ClonePacket) == 88 && offsetof(ClonePacket, args) == 24);
extern "C" {
bool bindings_data(Session*, Id slot, Id realm, std::uint64_t receiver, const DataArg*, std::size_t, DataReply*) noexcept;
bool bindings_next_action(Session*, Id realm, std::uint64_t sequence, EngineAction*) noexcept;
void bindings_cancel_deliveries(Session*, Id realm) noexcept;
void bindings_data_drop(void*) noexcept;
bool bindings_clone_object(Session*, std::uint64_t, DataObject*) noexcept;
bool bindings_transferable(const Session*, std::uint64_t) noexcept;
bool bindings_reserve_transfer(Session*, Id realm, DataObject*) noexcept;
bool bindings_commit_transfer(Session*, Id realm, const std::uint64_t*, const DataObject*, std::size_t, DataReply*) noexcept;
bool bindings_publish_graph(Session*, const ClonePacket*, DataReply*) noexcept;
bool bindings_clone_step(Session*, CloneStage, Id facts, const char* reason, std::size_t length, DataReply*) noexcept;
bool bindings_next(Session*, std::uint64_t source, std::uint64_t cursor, Iteration*) noexcept;
bool bindings_next_script(Session*, std::uint64_t cursor, DataReply*) noexcept;
void bindings_discard_delivery(Session*, Id realm, std::uint64_t ticket) noexcept;
bool bindings_drain_links(Session*, ServiceReply*) noexcept;
// Descriptor facts are supplied only when explicitly present.
enum DescriptorFacts : Id {
  Accessor = 1, ReadOnly = 2, Enumerable = 4, NonEnumerable = 8,
  Configurable = 16, NonConfigurable = 32
};
bool bindings_observable_sync(Session*, Id slot, Id realm, std::uint64_t owner,
                              bool length, bool deleting, Id index, Id facts,
                              std::uint64_t value, double number,
                              DataReply* out) noexcept;
}
}  // namespace pyv8c::bridge
