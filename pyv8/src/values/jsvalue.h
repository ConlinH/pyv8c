#ifndef js_value_H
#define js_value_H

#include "bridge_base.h"
#include <Python.h>
#include <v8.h>
#include "handle_resource.h"

class IsolateState;

struct ValueData {
    IsolateState* isolate_state;
    V8HandleSlot<v8::Value> value;
    PyObject* py_context;
    PyObject* py_isolate;
    HandleRegistration registration;
};

extern PyTypeObject *js_value_type;
inline ValueData* value_data(PyObject* object) {
    return static_cast<ValueData*>(PyObject_GetTypeData(object, js_value_type));
}
int js_value_type_init();

PyObject *js_value_new(v8::Local<v8::Value> value, v8::Local<v8::Context> context);
void js_value_dealloc(PyObject *object);

PyObject *js_value_repr(PyObject *object);

#endif
