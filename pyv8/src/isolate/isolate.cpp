#include "bridge_base.h"
#include "datetime.h"
#include "entry.h"
#include "runtime.h"

#include "context.h"
#include "isolate.h"
#include "microtask_queue.h"
#include "foreground_notification.h"

using namespace v8;

struct IsolateData {
    IsolateState* state;
};

static IsolateData* isolate_data(PyObject* object) {
    return static_cast<IsolateData*>(PyObject_GetTypeData(object, isolate_type));
}

static PyObject* isolate_new(PyTypeObject* type, PyObject* args, PyObject* kwargs);
static void isolate_dealloc(PyObject* self);
static PyObject* isolate_close(PyObject* self, PyObject* args);
static PyObject* isolate_context(PyObject* self, PyObject* args, PyObject* kwargs);
static PyObject* isolate_gc(PyObject* self, PyObject* args);
static PyObject* isolate_set_host_datetime(PyObject* self, PyObject* args, PyObject* kwargs);
static PyObject* isolate_get_closed(PyObject* self, void* closure);
static PyObject* isolate_get_external_memory(PyObject* self, void* closure);
static PyObject* isolate_get_live_v8_handles(PyObject* self, void* closure);
static PyObject* isolate_foreground_version(PyObject* self, PyObject*);
static PyObject* isolate_foreground_wait(PyObject* self, PyObject*);
static PyObject* isolate_foreground_deadline(PyObject* self, PyObject*);
static PyObject* isolate_set_wasm_response_handler(PyObject* self, PyObject*);

static PyMethodDef isolate_methods[] = {
    {"close", (PyCFunction)PythonBoundary<isolate_close>::call, METH_NOARGS, "close this V8 isolate"},
    {"context", (PyCFunction)PythonBoundary<isolate_context>::call, METH_VARARGS | METH_KEYWORDS,
     "create a Context owned by this isolate"},
    {"gc", (PyCFunction)PythonBoundary<isolate_gc>::call, METH_NOARGS, "request a full V8 garbage collection"},
    {"set_host_datetime", (PyCFunction)PythonBoundary<isolate_set_host_datetime>::call,
     METH_VARARGS | METH_KEYWORDS, "set this isolate's IANA time zone and BCP 47 language"},
    {"_foreground_version", (PyCFunction)PythonBoundary<isolate_foreground_version>::call, METH_NOARGS, nullptr},
    {"_foreground_wait", (PyCFunction)PythonBoundary<isolate_foreground_wait>::call, METH_O, nullptr},
    {"_foreground_deadline", (PyCFunction)PythonBoundary<isolate_foreground_deadline>::call, METH_NOARGS, nullptr},
    {"_set_wasm_response_handler", (PyCFunction)PythonBoundary<isolate_set_wasm_response_handler>::call, METH_O, nullptr},
    {nullptr},
};

static PyObject* isolate_set_wasm_response_handler(PyObject* self, PyObject* handler) {
    auto* state = isolate_state_from_python(self);
    if (!state || !state->set_wasm_response_handler(handler)) return nullptr;
    Py_RETURN_NONE;
}

static PyObject* isolate_foreground_version(PyObject* self, PyObject*) {
    if (!isolate_state_from_python(self)) return nullptr;
    auto notifications = runtime_manager.foreground_notifications();
    if (!notifications) { PyErr_SetString(PyExc_RuntimeError, "V8 platform is closed"); return nullptr; }
    return PyLong_FromUnsignedLongLong(notifications->version());
}

static PyObject* isolate_foreground_wait(PyObject* self, PyObject* arg) {
    if (!isolate_state_from_python(self)) return nullptr;
    auto version = PyLong_AsUnsignedLongLong(arg);
    if (PyErr_Occurred()) return nullptr;
    auto notifications = runtime_manager.foreground_notifications();
    if (!notifications) { PyErr_SetString(PyExc_RuntimeError, "V8 platform is closed"); return nullptr; }
    auto next = without_gil([&] { return notifications->wait(version); });
    return PyLong_FromUnsignedLongLong(next);
}

static PyObject* isolate_foreground_deadline(PyObject* self, PyObject*) {
    auto* state = isolate_state_from_python(self);
    if (!state) return nullptr;
    auto notifications = runtime_manager.foreground_notifications();
    if (!notifications) { PyErr_SetString(PyExc_RuntimeError, "V8 platform is closed"); return nullptr; }
    auto token = runtime_manager.foreground_token(state->isolate());
    ForegroundNotifications::Clock::duration remaining;
    if (!notifications->next_deadline(token, remaining)) Py_RETURN_NONE;
    return PyFloat_FromDouble(std::chrono::duration<double>(remaining).count());
}

static PyGetSetDef isolate_getset[] = {
    {(char*)"closed", (getter)PythonBoundary<isolate_get_closed>::call, nullptr, nullptr, nullptr},
    {(char*)"external_memory",
     (getter)PythonBoundary<isolate_get_external_memory>::call, nullptr,
     (char*)"bytes this isolate has reported to V8 as kept alive outside its heap",
     nullptr},
    {(char*)"live_v8_handles",
     (getter)PythonBoundary<isolate_get_live_v8_handles>::call, nullptr,
     (char*)"persistent handles this isolate is still holding; closing it is refused while any are live",
     nullptr},
    {nullptr},
};

static PyType_Slot isolate_slots[] = {
    {Py_tp_new, (void*)PythonBoundary<isolate_new>::call},
    {Py_tp_dealloc, (void*)PythonBoundary<isolate_dealloc>::call},
    {Py_tp_methods, isolate_methods},
    {Py_tp_getset, isolate_getset},
    {Py_tp_doc, (void*)"independent V8 isolate"},
    {0, nullptr},
};

static PyType_Spec isolate_spec = {
    "pyv8c.pyv8.Isolate",
    -static_cast<int>(sizeof(IsolateData)),
    0,
    Py_TPFLAGS_DEFAULT | Py_TPFLAGS_BASETYPE,
    isolate_slots,
};

PyTypeObject* isolate_type = nullptr;

int
isolate_type_init()
{
    isolate_type = (PyTypeObject*)PyType_FromSpec(&isolate_spec);
    return isolate_type == nullptr ? -1 : 0;
}

IsolateState*
isolate_state_from_python(PyObject* object, bool allow_none)
{
    if (allow_none && (object == nullptr || object == Py_None))
        return select_isolate(IsolateSelection::DefaultOnly);
    if (object == nullptr || !PyObject_TypeCheck(object, isolate_type))
    {
        PyErr_SetString(PyExc_TypeError, "isolate must be an Isolate instance");
        return nullptr;
    }
    auto* py_isolate = isolate_data(object);
    if (py_isolate->state == nullptr || !py_isolate->state->is_active())
    {
        PyErr_SetString(PyExc_RuntimeError, "V8 isolate has been closed");
        return nullptr;
    }
    return py_isolate->state;
}

static PyObject*
isolate_new(PyTypeObject* type, PyObject* args, PyObject* kwargs)
{
    PyObject* thread_bound = Py_False;
    static const char* keywords[] = {"thread_bound", nullptr};
    if (!PyArg_ParseTupleAndKeywords(args, kwargs, "|$O", (char**)keywords, &thread_bound))
        return nullptr;
    if (!PyBool_Check(thread_bound)) {
        PyErr_SetString(PyExc_TypeError, "thread_bound must be a bool");
        return nullptr;
    }

    IsolateState* state = runtime_manager.create_isolate(thread_bound == Py_True);
    if (state == nullptr)
        return nullptr;

    PyObject* self = PyType_GenericAlloc(type, 0);
    if (self == nullptr)
    {
        runtime_manager.destroy_isolate(state, false);
        return nullptr;
    }
    isolate_data(self)->state = state;
    state->bind_python_owner(self);
    return self;
}

static void
isolate_dealloc(PyObject* self)
{
    if (isolate_data(self)->state != nullptr)
    {
        isolate_data(self)->state->bind_python_owner(nullptr);
        runtime_manager.destroy_isolate(isolate_data(self)->state, false);
        isolate_data(self)->state = nullptr;
        PyErr_Clear();
    }
    TP_FREE_ABI3(isolate_type, self);
}

static PyObject*
isolate_close(PyObject* self, PyObject* args)
{
    if (isolate_data(self)->state == nullptr)
        PYV8_RETURN_FALSE;
    if (!runtime_manager.destroy_isolate(isolate_data(self)->state, true))
        return nullptr;
    isolate_data(self)->state = nullptr;
    PYV8_RETURN_TRUE;
}

static PyObject*
isolate_context(PyObject* self, PyObject* args, PyObject* kwargs)
{
    if (isolate_state_from_python(self) == nullptr)
        return nullptr;

    PyObject* call_kwargs = kwargs == nullptr ? PyDict_New() : PyDict_Copy(kwargs);
    if (call_kwargs == nullptr)
        return nullptr;
    if (PyDict_SetItemString(call_kwargs, "isolate", self) < 0)
    {
        Py_DECREF((PyObject*)call_kwargs);
        return nullptr;
    }
    PyObject* result = PyObject_Call((PyObject*)context_type, args, call_kwargs);
    Py_DECREF((PyObject*)call_kwargs);
    return result;
}

static PyObject*
isolate_gc(PyObject* self, PyObject* args)
{
    IsolateState* state = isolate_state_from_python(self);
    if (state == nullptr)
        return nullptr;
    IN_ISOLATE(state);
    isolate->LowMemoryNotification();
    PYV8_RETURN_NONE;
}

static PyObject*
isolate_set_host_datetime(PyObject* self, PyObject* args, PyObject* kwargs)
{
    const char* timezone = nullptr;
    const char* locale = nullptr;
    static const char* keywords[] = {"timezone", "locale", nullptr};
    if (!PyArg_ParseTupleAndKeywords(args, kwargs, "ss", (char**)keywords, &timezone, &locale))
        return nullptr;
    IsolateState* state = isolate_state_from_python(self);
    if (state == nullptr)
        return nullptr;

    char canonical_zone[128];
    char canonical_locale[128];
    if (pyv8_icu_canonicalize_timezone(timezone, canonical_zone, static_cast<int>(sizeof(canonical_zone))) != 0) {
        PyErr_Format(PyExc_ValueError, "unknown time zone: %s", timezone);
        return nullptr;
    }
    if (pyv8_icu_canonicalize_locale(locale, canonical_locale, static_cast<int>(sizeof(canonical_locale))) != 0) {
        PyErr_Format(PyExc_ValueError, "invalid language tag: %s", locale);
        return nullptr;
    }
    const bool configured = state->host_datetime_configured();
    if (configured && state->host_timezone() == canonical_zone && state->host_locale() == canonical_locale)
        return Py_BuildValue("ss", canonical_zone, canonical_locale);
    const bool locale_changed = !configured || state->host_locale() != canonical_locale;

    IN_ISOLATE(state);
    state->set_host_datetime(canonical_zone, canonical_locale);
    pyv8_apply_thread_datetime(state);
    if (locale_changed)
        isolate->LocaleConfigurationChangeNotification();
    // kRedetect would adopt the host zone and erase the override just applied.
    isolate->DateTimeConfigurationChangeNotification(Isolate::TimeZoneDetection::kSkip);
    // LocaleConfigurationChangeNotification clears default_locale_.
    // DateTimeConfigurationChangeNotification does not. Background compilers
    // construct LocalIsolate, whose constructor calls DefaultLocale(). An empty
    // cache would be filled from that worker's process locale and then stick.
    // Refill it now, while this thread's locale is still applied.
    if (locale_changed)
        isolate->GetDefaultLocale();
    return Py_BuildValue("ss", canonical_zone, canonical_locale);
}

static PyObject*
isolate_get_closed(PyObject* self, void* closure)
{
    return PyBool_FromLong(isolate_data(self)->state == nullptr || !isolate_data(self)->state->is_active());
}

// Bytes this isolate has reported to V8 as kept alive outside its heap.
static PyObject*
isolate_get_external_memory(PyObject* self, void* closure)
{
    const int64_t bytes = isolate_data(self)->state == nullptr ? 0 : isolate_data(self)->state->external_memory();
    return PyLong_FromLongLong((long long)bytes);
}

static PyObject*
isolate_get_live_v8_handles(PyObject* self, void* closure)
{
    const std::size_t live = isolate_data(self)->state == nullptr ? 0 : isolate_data(self)->state->live_v8_handles();
    return PyLong_FromSize_t(live);
}

int isolate_register_microtask_queue(PyObject* module) {
    if (microtask_queue_type_init() < 0) return -1;
    return PyModule_AddObject(module, "MicrotaskQueue", (PyObject*)microtask_queue_type);
}
