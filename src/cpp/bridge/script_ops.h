#pragma once
#include "bridge/state.h"

namespace pyv8c::bridge {
void ExecuteScript(State& state, Id slot, const Info& info);
}  // namespace pyv8c::bridge
