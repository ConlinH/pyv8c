#ifndef TEMPLATE_H
#define TEMPLATE_H

#include "bridge_base.h"
#include <Python.h>
#include <v8.h>

#include "v8_handle_slot.h"

extern PyTypeObject* py_function_type;
int py_function_type_init();

PyObject *py_function_new(PyObject *func, context_c* owner);
void py_function_release_handle(PyObject* function);

// Returns a reference of its own; the realm's cache keeps the template alive.
PyObject *py_function_to_template(PyObject *func, context_c* owner);
v8::Local<v8::Function> py_template_to_function(PyObject *object, v8::Local<v8::Context> context);

#endif
