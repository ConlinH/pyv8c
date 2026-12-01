#ifndef JS_FUNCTION_H
#define JS_FUNCTION_H

#include "bridge_base.h"
#include <Python.h>
#include <v8.h>
#include "jsobject.h"
#include "v8_handle_slot.h"

using js_function = js_object;
struct FunctionReceiver {
    // The receiver a method was read from, so `obj.method()` keeps `obj`.
    V8HandleSlot<v8::Value> js_this;
};

extern PyTypeObject* js_function_type;
inline FunctionReceiver* function_receiver(js_function* object) {
    return static_cast<FunctionReceiver*>(PyObject_GetTypeData((PyObject*)object, js_function_type));
}
int js_function_type_init();
PyObject *js_function_call(js_function *self, PyObject *args, PyObject *kwargs);
PyObject* js_function_repr(js_function* self);
void js_function_dealloc(js_function *self);

#endif
