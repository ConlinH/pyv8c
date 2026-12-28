#pragma once
#include "bridge/state.h"

namespace pyv8c::bridge {
struct RealmModules {
  struct SavedError {
    v8::Global<v8::Value> exception;
    std::vector<std::uint16_t> message;
    std::vector<std::uint16_t> filename;
    Id lineno = 0;
    Id colno = 0;
  };
  std::unordered_map<std::uint64_t, v8::Global<v8::Module>> modules;
  std::unordered_multimap<int, std::uint64_t> hash_to_id;
  std::unordered_map<std::uint64_t, SavedError> errors;
  std::unordered_map<std::uint64_t, v8::Global<v8::Value>> json_values;
};

void RegisterModuleCallbacks(State&);
void UnregisterModuleCallbacks(State&) noexcept;
Result CompileModuleStep(State&, v8::Local<v8::Context>, const LoadStep&);
Result EvaluateModuleStep(State&, v8::Local<v8::Context>, const LoadStep&, bool nested);
Result SettleImportStep(State&, v8::Local<v8::Context>, const LoadStep&);
}  // namespace pyv8c::bridge
