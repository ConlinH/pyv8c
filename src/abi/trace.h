#pragma once
#include "bridge.h"

// Private owner-thread protocol. V8 handles never cross this boundary.
// All input slices are borrowed only for the duration of a call.
namespace pyv8c::bridge {
struct TraceControl {
  Id max_string;  // zero disables the observation path
  Id filtered;  // bits 8..13: property kinds requiring a top-frame position
  // Optional immutable mask per interface, owned by the recorder until close.
  const std::uint8_t* probes;  // bits 0..5: operation, bit 7: test the key before sampling
  const std::uint8_t* slots;   // bits 0..4: selected targets; bit 7: exceptions only
};
struct TraceProperty {
  enum Kind : Id { Has, Descriptor, Get, Set, Define, Delete } kind;
  Id brand;
  const std::uint16_t* key;
  std::size_t length;
};
struct TraceValue {
  enum Type : Id { Undefined, Null, Boolean, Number, Text, Object, Function, Promise,
                   Symbol, BigInt, Error, Proxy, Unknown,
                   Array, ArrayBuffer, SharedArrayBuffer, DataView, TypedArray } type;
  Id brand;
  std::uint64_t object;
  double number;
  const std::uint16_t* text;
  std::size_t length;
};
// Only the synchronous trace sink may borrow these UTF-8 spans.
struct TraceFrame {
  const char* script;
  std::size_t script_length;
  const char* function;
  std::size_t function_length;
  Id script_id, line, column, is_eval;
};
struct TraceInput {
  enum Target : Id { Linked, Callback, Fixed, IllegalConstructor, JavaScript };
  Id slot, depth, generation, realm, target, flags; // bit 4: key truncated, bit 5: confirmed missing GET
  const char* script;
  std::size_t script_length;
  TraceValue receiver, value, error;
  const TraceValue* args;
  std::size_t count;
  const TraceProperty* property;  // null for a completed binding
  std::uint64_t call_id;
  const TraceFrame* frames;  // optional pair: active frame and nearest named caller
};
static_assert(sizeof(TraceControl) == 24 && sizeof(TraceValue) == 40 && sizeof(TraceProperty) == 24);
static_assert(sizeof(TraceFrame) == 48 && offsetof(TraceFrame, script_id) == 32);
static_assert(sizeof(TraceInput) == 200 && offsetof(TraceInput, property) == 176 &&
              offsetof(TraceInput, frames) == 192);
extern "C" {
bool bindings_trace_control(Session*, const char*, std::size_t, TraceControl*,
                            void (*sink)(void*, const char*, std::size_t), void*) noexcept;
bool bindings_trace_property(const Session*, const TraceProperty*) noexcept;
bool bindings_trace_script(const Session*, const char*, std::size_t) noexcept;
void bindings_trace_record(Session*, const TraceInput*) noexcept;
}
}  // namespace pyv8c::bridge
