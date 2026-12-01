#ifndef JS_UNDEFINED_H
#define JS_UNDEFINED_H

#include "bridge_base.h"
#include <Python.h>
#include <v8.h>

extern PyTypeObject* js_undefined_type;
extern PyObject* js_undefined_object;

int js_undefined_type_init();

PyObject* js_undefined_repr(PyObject* self);
int js_undefined_bool(PyObject* self);

#endif
