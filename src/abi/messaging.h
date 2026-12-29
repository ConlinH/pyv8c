#pragma once
#include "data.h"

namespace pyv8c::bridge {
// Rust pins every borrowed span until bindings_finish_message(). The event
// handle is the delivery ticket and already carries MessageEvent metadata.
struct Delivery {
  enum : Id { Failed = 1, Utf8Text = 2, ArrayBuffer = 4, NativeObject = 8, ReleaseHold = 16 };
  const std::uint8_t* bytes;
  std::size_t byte_count;
  Id flags;
  DataObject event;
  const DataObject* objects;
  std::size_t object_count;
  const DataObject* ports;
  std::size_t port_count;
};
static_assert(sizeof(Delivery) == 72 && offsetof(Delivery, event) == 24);
extern "C" {
bool bindings_take_message(Session*, std::uint64_t target, Id realm, Delivery*) noexcept;
void bindings_finish_message(Session*, std::uint64_t event) noexcept;
}
}  // namespace pyv8c::bridge
