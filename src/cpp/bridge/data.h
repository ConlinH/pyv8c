#pragma once
#include "bridge/state.h"
#include <data.h>
#include <functional>
#include <span>

namespace pyv8c::bridge {
bool Each(v8::Local<v8::Context> ctx, v8::Local<v8::Value> iterable,
          const std::function<bool(v8::Local<v8::Value>)>& consume);
void ExecuteData(State&, Id, const Info&);
void ReturnPromise(State&, v8::Local<v8::Context> owner, const Info&, std::uint64_t ticket, std::uint64_t root);
void StoreCallback(State&, v8::Local<v8::Context>, const Info&, const DataReply&);
bool RejectPending(State&, Id realm, std::uint64_t ticket, v8::Local<v8::Value> reason);
bool ApplyActions(State&, const DataReply&, bool top_level);
bool Settle(State&, v8::Local<v8::Context>, std::uint64_t ticket, const DataReply&);
// Reply payloads are independent of the Session and of nested JS invocations.
struct DataResult final : DataReply {
  // Synchronous engine-local targets. No V8 values enter the Rust reply.
  v8::Local<v8::Uint8Array> destination;
  v8::Local<v8::ArrayBufferView> view;
  v8::Local<v8::Function> callback;
  const Parameter* fields = nullptr;
  DataResult() : DataReply{} {}
  DataResult(const DataResult&) = delete;
  ~DataResult() { if (storage) bindings_data_drop(storage); }
};
// Newly allocated objects transfer to their wrappers one at a time. An abandoned
// conversion must release only the unclaimed tail, never borrowed identities.
class ObjectBatch final {
 public:
  ObjectBatch(State& state, const DataReply& out)
      : state_(state), pending_(static_cast<const DataObject*>(out.data), out.size), owned_(out.related != 0) {}
  ObjectBatch(const ObjectBatch&) = delete;
  ~ObjectBatch();
  v8::Local<v8::Array> Wrap(v8::Local<v8::Context>);
 private:
  State& state_;
  std::span<const DataObject> pending_;
  bool owned_;
};
bool ReadData(State&, Id slot, Id realm, const Info&, DataResult&);
v8::Local<v8::Value> DataValue(v8::Isolate*, const DataReply&);
}  // namespace pyv8c::bridge
