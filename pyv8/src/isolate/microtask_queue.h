#ifndef PYV8_MICROTASK_QUEUE_H
#define PYV8_MICROTASK_QUEUE_H
#include "bridge_base.h"
#include "isolate_state.h"

extern PyTypeObject* microtask_queue_type;
int microtask_queue_type_init();
PyObject* microtask_queue_checkpoint(PyObject*, PyObject*, PyObject*);
IsolateState* microtask_queue_owner(PyObject* queue);
bool microtask_queue_check(PyObject* queue);
v8::MicrotaskQueue* microtask_queue_get(PyObject* queue, IsolateState* state);
void microtask_queue_detach(PyObject* queue);
void microtask_queue_attach(PyObject* queue);
#endif
