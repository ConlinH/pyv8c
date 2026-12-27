#pragma once
#include "bridge/state.h"

namespace pyv8c::bridge {
struct RealmModules;
void RegisterModuleCallbacks(State&);
void UnregisterModuleCallbacks(State&) noexcept;
void ClearRealmModules(State&, Id realm) noexcept;
void ClearAllRealmModules(State&) noexcept;
Result CompileModuleStep(State&, v8::Local<v8::Context>, const LoadStep&);
Result EvaluateModuleStep(State&, v8::Local<v8::Context>, const LoadStep&, bool nested);
Result SettleImportStep(State&, v8::Local<v8::Context>, const LoadStep&);
}  // namespace pyv8c::bridge
