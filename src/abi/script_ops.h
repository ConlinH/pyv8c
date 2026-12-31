#pragma once
#include "bridge.h"

namespace pyv8c::bridge {
struct Effect;

enum class JsType : Id {
  Undefined,
  Null,
  Boolean,
  Number,
  String,
  Symbol,
  Object,
  Function,
  Promise,
  ArrayBuffer,
  View,
  Native,
  Error
};

enum class ViewKind : Id {
  DataView = 0,
  Int8 = 1,
  Uint8 = 2,
  Uint8Clamped = 3,
  Int16 = 4,
  Uint16 = 5,
  Int32 = 6,
  Uint32 = 7,
  Float32 = 8,
  Float64 = 9,
  BigInt64 = 10,
  BigUint64 = 11
};

enum class ScriptOpKind : Id {
  Done,
  ReturnValue,
  ReturnBind,
  ThrowValue,
  ThrowTypeError,
  ThrowRangeError,
  ThrowDomException,
  DropValue,
  PinThis,
  WrapNative,
  InspectValue,
  GetProperty,
  Call,
  ToNumber,
  ToBoolean,
  ToString,
  NewPrimitive,
  NewReadResult,
  NewPairArray,
  NewFunction,
  NewAsyncIter,
  ReadBytes,
  CopyToView,
  TransferView,
  NewPromise,
  ResolvePromise,
  RejectPromise,
  MarkHandled,
  AdoptPromise,
  ThenPromise,
  ReadInternal,
  StoreInternal,
  TriggerEffect,
  RegisterResolver,
  UnregisterResolver,
  SameValue,
  NewObject
};

struct ScriptStep {
  ScriptOpKind op;
  Id brand;
  Id flags;
  Id reserved;
  std::uint64_t id0;
  std::uint64_t id1;
  std::uint64_t id2;
  double number;
  const void* data;
  std::size_t len;
};

struct ScriptFeedback {
  JsType js_type;
  Id flags;
  Id view_kind;
  Id reserved;
  std::uint64_t id;
  std::size_t byte_len;
  std::size_t byte_offset;
  double number;
  const void* data;
  std::size_t len;
};

static_assert(sizeof(ScriptStep) == 64 && offsetof(ScriptStep, id0) == 16 &&
              offsetof(ScriptStep, data) == 48);
static_assert(sizeof(ScriptFeedback) == 64 && offsetof(ScriptFeedback, id) == 16 &&
              offsetof(ScriptFeedback, data) == 48);

extern "C" {
bool bindings_script_alloc(Session*, Id count, std::uint64_t* out_ids) noexcept;
bool bindings_script_enter(Session*, Id slot, Id realm, std::uint64_t receiver,
                           std::uint64_t receiver_val, bool is_construct,
                           const std::uint64_t* args, Id arg_count,
                           std::uint64_t* run_id) noexcept;
bool bindings_script_reaction(Session*, Id realm, std::uint64_t reaction_id, bool is_reject,
                              std::uint64_t value_id, std::uint64_t* run_id) noexcept;
bool bindings_script_callback(Session*, Id realm, std::uint64_t callback_id,
                              std::uint64_t this_id, const std::uint64_t* args, Id arg_count,
                              std::uint64_t* run_id) noexcept;
bool bindings_script_step(Session*, std::uint64_t run_id, const ScriptFeedback* feedback,
                          ScriptStep* out_step) noexcept;
void bindings_script_end(Session*, std::uint64_t run_id) noexcept;
void bindings_script_drop(Session*, Id realm, std::uint64_t value_id) noexcept;
bool bindings_script_effect(Session*, std::uint64_t signal_id, Effect* out) noexcept;
}
}  // namespace pyv8c::bridge
