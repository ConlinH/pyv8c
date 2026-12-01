#ifndef JS_NULL_H
#define JS_NULL_H

#include "bridge_base.h"
#include <Python.h>
#include <v8.h>

extern PyTypeObject* js_null_type;
extern PyObject* js_null_object;

int js_null_type_init();

PyObject* js_null_repr(PyObject* self);
int js_null_bool(PyObject* self);

#endif
