#pragma once
#include "bridge/state.h"
#include <data.h>

namespace pyv8c::bridge {
void ReturnIterator(State&, const Info&, const DataReply&);
void ForEach(State&, const Info&, std::uint64_t cursor);
void ReturnObservableArray(State&, const Info&, Id slot, const DataReply&);
}  // namespace pyv8c::bridge
