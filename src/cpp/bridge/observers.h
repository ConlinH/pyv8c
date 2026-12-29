#pragma once
#include "bridge/state.h"
#include <effects.h>

namespace pyv8c::bridge {
v8::Local<v8::Private> ObserverCallbackKey(v8::Isolate*);
void ApplyObserver(State&, const Info&, const Effect&);
bool QueueObservation(State&, v8::Local<v8::Object>, const ObjectLink&);
void ResetObservers(State&, v8::Local<v8::Context>, bool retiring) noexcept;
}  // namespace pyv8c::bridge
