#pragma once
#include "bridge/state.h"
#include <data.h>
#include <messaging.h>
#include <optional>
#include <vector>

namespace pyv8c::bridge {
void Serialize(State&, Id slot, Id realm, const Info&, std::span<const DataArg>,
               const v8::LocalVector<v8::Value>& transfer);
// Takes ownership of the native snapshots. The caller already owns and roots
// the imported transfers; the graph reuses their existing V8 wrappers.
v8::MaybeLocal<v8::Value> Deserialize(State&, v8::Local<v8::Context>, std::span<const std::uint8_t>,
                                      std::span<const DataObject> objects, std::span<const DataObject> ports,
                                      bool own_ports = true);
std::optional<std::vector<std::uint8_t>> CloneEncode(State&, v8::Local<v8::Context>, v8::Local<v8::Value>);
v8::MaybeLocal<v8::Value> CloneDecode(State&, v8::Local<v8::Context>, std::span<const std::uint8_t>);
const char* DeliverMessage(State&, v8::Local<v8::Context>, std::uint64_t target, const Delivery&, bool top_level);
}  // namespace pyv8c::bridge
