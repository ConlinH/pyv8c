#include "bridge_base.h"
#include "error_hooks.h"

// bridge_base.h first: it carries the MSVC shims V8's public headers expect (see the
// NO_RETURN handling in isolate_state.h), so it has to precede <v8.h>.
#include "entry.h"

#include "convert.h"
#include "context.h"
#include "isolate_scope.h"
#include "isolate_state.h"

#include <string>
#include <vector>

using namespace v8;

namespace
{

// The realm whose isolate is running right now: both hooks fire from inside a
// realm thread executing JavaScript, so no other thread can reach them.
IsolateState*
reporting_isolate()
{
    IsolateState* state = current_isolate_state();
    if (state == nullptr || !state->is_active())
        return nullptr;
    // A crossing the host ended for its own failure reports nothing: the boundary
    // that asked for it raises that failure, and no realm hears about it.
    if (state->has_aborted_failure())
        return nullptr;
    return state;
}

// A Python reference to *value*, or None: empty handles are normal here, since a
// rejection notification carries no value for some of its events.
PyObject*
to_python(Local<Value> value, Local<Context> context)
{
    if (value.IsEmpty())
    {
        Py_INCREF((PyObject*)Py_None);
        return Py_None;
    }
    return py_from_js(value, context);
}

// Calls *callback*, saving and restoring the Python error state around it: the
// Python reached here is arbitrary page code, and a reporter that fails is
// reported as unraisable rather than replacing the JavaScript error it was called
// about.
void
call_reporter(PyObject* callback, PyObject* arguments)
{
    PyObject* error_type = nullptr;
    PyObject* error_value = nullptr;
    PyObject* error_traceback = nullptr;
    PyErr_Fetch(&error_type, &error_value, &error_traceback);
    PyObject* result = PyObject_CallObject(callback, arguments);
    if (result == nullptr)
        PyErr_WriteUnraisable(callback);
    else
        Py_DECREF((PyObject*)result);
    PyErr_Restore(error_type, error_value, error_traceback);
}

void
report_uncaught(IsolateState* state, Local<Message> message, Local<Value> data)
{
    Isolate* isolate = state->isolate();
    HandleScope handle_scope(isolate);
    Local<Context> context = isolate->GetCurrentContext();
    if (context.IsEmpty())
        return;
    auto* owner = context_from_v8(context);
    if (!context_is_active(owner) || owner->data()->uncaught_handler == nullptr) return;
    PyObject* handler = owner->data()->uncaught_handler;
    Py_INCREF((PyObject*)handler);
    PyOwnedRef keep_handler(handler);

    int line = 0;
    int column = 0;
    message->GetLineNumber(context).To(&line);
    message->GetStartColumn(context).To(&column);

    // The exception value arrives as ``data`` because the listener is installed
    // without one of its own: V8 hands over the thrown value in that case.
    PyObject* error = nullptr;
    if (data.IsEmpty() || data->IsUndefined())
    {
        error = Py_None;
        Py_INCREF((PyObject*)error);
    }
    else
    {
        error = py_from_js(data, context);
    }
    PyObject* text = to_python(message->Get(), context);
    PyObject* source = to_python(message->GetScriptResourceName(), context);
    PyObject* py_line = PyLong_FromLong(line);
    PyObject* py_column = PyLong_FromLong(column);
    PyObject* arguments = (text != nullptr && source != nullptr && py_line != nullptr &&
                           py_column != nullptr && error != nullptr)
        ? PyTuple_Pack(5, text, source, py_line, py_column, error)
        : nullptr;
    Py_XDECREF((PyObject*)text);
    Py_XDECREF((PyObject*)source);
    Py_XDECREF((PyObject*)py_line);
    Py_XDECREF((PyObject*)py_column);
    Py_XDECREF((PyObject*)error);
    if (arguments == nullptr)
    {
        PyErr_Clear();
        return;
    }
    call_reporter(handler, arguments);
    Py_DECREF((PyObject*)arguments);
}

void
report_rejection(IsolateState* state, PromiseRejectMessage message)
{
    const char* event_name = nullptr;
    switch (message.GetEvent())
    {
    case kPromiseRejectWithNoHandler:
        // A candidate only: this one is revoked below if a handler appears before
        // the checkpoint ends, and the host decides when to publish it.
        event_name = "unhandledrejection";
        break;
    case kPromiseHandlerAddedAfterReject:
        // The revocation, delivered only for promises V8 reported.
        event_name = "rejectionhandled";
        break;
    default:
        // Resolved/rejected after resolution: not a rejection a page observes.
        return;
    }
    Isolate* isolate = state->isolate();
    HandleScope handle_scope(isolate);
    Local<Context> context;
    if (!message.GetPromise()->GetCreationContext().ToLocal(&context)) return;
    auto* owner = context_from_v8(context);
    if (!context_is_active(owner) || owner->data()->rejection_handler == nullptr) return;
    PyObject* handler = owner->data()->rejection_handler;
    Py_INCREF((PyObject*)handler);
    PyOwnedRef keep_handler(handler);

    // The identity hash is stable for the lifetime of the promise and is what
    // the reporter keys its pending notifications on.
    PyObject* name = PyUnicode_FromString(event_name);
    PyObject* identity = nullptr;
    PyObject* promise = nullptr;
    Local<Promise> js_promise = message.GetPromise();
    if (!js_promise.IsEmpty())
    {
        identity = PyLong_FromLong(js_promise->GetIdentityHash());
        promise = py_from_js(js_promise, context);
    }
    PyObject* reason = to_python(message.GetValue(), context);
    PyObject* arguments = (name != nullptr && identity != nullptr && promise != nullptr &&
                           reason != nullptr)
        ? PyTuple_Pack(4, name, identity, promise, reason)
        : nullptr;
    Py_XDECREF((PyObject*)name);
    Py_XDECREF((PyObject*)identity);
    Py_XDECREF((PyObject*)promise);
    Py_XDECREF((PyObject*)reason);
    if (arguments == nullptr)
    {
        PyErr_Clear();
        return;
    }
    call_reporter(handler, arguments);
    Py_DECREF((PyObject*)arguments);
}

// Installed through ``error_hooks_install``; the isolate owns them for as long
// as they are installed, so they must stay file-static for removal to match.
void
on_uncaught_message(Local<Message> message, Local<Value> data)
{
    IsolateState* state = reporting_isolate();
    if (state != nullptr)
        report_uncaught(state, message, data);
}

void
on_promise_rejection(PromiseRejectMessage message)
{
    IsolateState* state = reporting_isolate();
    if (state != nullptr)
        report_rejection(state, message);
}

bool
require_callable(PyObject* callback, const char* name)
{
    if (callback == Py_None || PyCallable_Check(callback))
        return true;
    PyErr_Format(PyExc_TypeError, "%s must be callable or None", name);
    return false;
}

}  // namespace

bool
error_hooks_install(context_c* context, PyObject* on_uncaught, PyObject* on_rejection)
{
    auto* state = context->data()->isolate_state;
    if (!require_callable(on_uncaught, "on_uncaught"))
        return false;
    if (!require_callable(on_rejection, "on_rejection"))
        return false;
    PyObject* uncaught = on_uncaught == Py_None ? nullptr : on_uncaught;
    PyObject* rejection = on_rejection == Py_None ? nullptr : on_rejection;
    Py_XINCREF((PyObject*)uncaught);
    Py_XINCREF((PyObject*)rejection);
    Py_CLEAR(context->data()->uncaught_handler);
    Py_CLEAR(context->data()->rejection_handler);
    context->data()->uncaught_handler = uncaught;
    context->data()->rejection_handler = rejection;
    if (state->error_hooks_installed())
        return true;
    // A second AddMessageListener would report every exception twice, so the
    // listeners are installed once and only the reporters are replaced.
    state->isolate()->AddMessageListener(CallbackBoundary<on_uncaught_message>::call);
    state->isolate()->SetPromiseRejectCallback(CallbackBoundary<on_promise_rejection>::call);
    state->set_error_hooks_installed(true);
    return true;
}

void
error_hooks_uninstall(IsolateState* state)
{
    if (!state->error_hooks_installed())
        return;
    state->set_error_hooks_installed(false);
    Isolate* isolate = state->isolate();
    if (isolate == nullptr)
        return;
    isolate->RemoveMessageListeners(CallbackBoundary<on_uncaught_message>::call);
    isolate->SetPromiseRejectCallback(nullptr);
}

namespace
{

// Copies the pending Python error into a string and clears it. The callback
// must not return into V8 with a Python exception still set.
std::string
python_error_message()
{
    PyObject* type = nullptr;
    PyObject* value = nullptr;
    PyObject* traceback = nullptr;
    PyErr_Fetch(&type, &value, &traceback);
    PyErr_NormalizeException(&type, &value, &traceback);
    std::string message = "Error";
    if (value != nullptr)
    {
        PyObject* text = PyObject_Str(value);
        if (text != nullptr)
        {
            const char* utf8 = PyUnicode_AsUTF8_abi3(text);
            if (utf8 != nullptr)
                message.assign(utf8);
            Py_DECREF(text);
        }
    }
    Py_XDECREF(type);
    Py_XDECREF(value);
    Py_XDECREF(traceback);
    PyErr_Clear();
    return message;
}

Local<Value>
error_message(Isolate* isolate, const char* text)
{
    Local<String> message;
    if (text == nullptr ||
        !String::NewFromUtf8(isolate, text, NewStringType::kNormal).ToLocal(&message))
        message = String::NewFromUtf8Literal(isolate, "Error");
    return Exception::Error(message);
}

bool
reject_resolver(Local<Context> context, Local<Promise::Resolver> resolver, Local<Value> reason)
{
    bool rejected = false;
    return resolver->Reject(context, reason).To(&rejected) && rejected;
}

void
reject_text(Local<Context> context, Local<Promise::Resolver> resolver, TryCatch& caught,
            const std::string& text)
{
    if (!caught.CanContinue())
    {
        caught.ReThrow();
        return;
    }
    caught.Reset();
    const char* message = text.empty() ? "Error" : text.c_str();
    reject_resolver(context, resolver, error_message(Isolate::GetCurrent(), message));
}

PyObject*
unicode_from_value(Isolate* isolate, Local<Value> value)
{
    String::Utf8Value utf8(isolate, value);
    if (*utf8 == nullptr || utf8.length() > static_cast<size_t>(PY_SSIZE_T_MAX))
    {
        PyErr_SetString(PyExc_ValueError, "invalid module string");
        return nullptr;
    }
    return PyUnicode_DecodeUTF8(*utf8, static_cast<Py_ssize_t>(utf8.length()), nullptr);
}

// Runs after the classic script that called import() has returned. Evaluate
// stays off that call stack: a dynamic import is a Promise, and the queue
// checkpoint is what drains it.
void
on_dynamic_import_microtask(Local<Data> data)
{
    Isolate* isolate = Isolate::GetCurrent();
    HandleScope handle_scope(isolate);
    Local<Array> payload = data.As<Value>().As<Array>();
    Local<Context> context;
    if (!payload->GetCreationContext(isolate).ToLocal(&context))
        return;
    Context::Scope context_scope(context);
    TryCatch caught(isolate);

    Local<Value> resolver_value;
    Local<Value> specifier_value;
    Local<Value> referrer_value;
    if (!payload->Get(context, 0).ToLocal(&resolver_value) ||
        !payload->Get(context, 1).ToLocal(&specifier_value) ||
        !payload->Get(context, 2).ToLocal(&referrer_value) ||
        !resolver_value->IsObject())
    {
        if (caught.HasCaught() && !caught.CanContinue())
            caught.ReThrow();
        else
            caught.Reset();
        return;
    }
    Local<Promise::Resolver> resolver = resolver_value.As<Promise::Resolver>();

    context_c* owner = context_from_v8(context);
    PyObject* handler = nullptr;
    if (owner != nullptr && context_is_active(owner))
        handler = owner->data()->dynamic_import_handler;
    if (handler == nullptr)
    {
        reject_text(context, resolver, caught, "Not supported");
        return;
    }

    PyObject* specifier = unicode_from_value(isolate, specifier_value);
    if (specifier == nullptr)
    {
        reject_text(context, resolver, caught, python_error_message());
        return;
    }
    PyOwnedRef keep_specifier(specifier);

    PyObject* referrer = nullptr;
    if (referrer_value->IsString())
        referrer = unicode_from_value(isolate, referrer_value);
    if (referrer == nullptr)
    {
        PyErr_Clear();
        referrer = PyV8_NewRef(Py_None);
    }
    PyOwnedRef keep_referrer(referrer);

    PyObject* arguments = PyTuple_Pack(2, specifier, referrer);
    if (arguments == nullptr)
    {
        reject_text(context, resolver, caught, python_error_message());
        return;
    }
    PyOwnedRef keep_arguments(arguments);
    Py_INCREF(handler);
    PyOwnedRef keep_handler(handler);
    PyObject* result = PyObject_CallObject(handler, arguments);
    if (result == nullptr)
    {
        reject_text(context, resolver, caught, python_error_message());
        return;
    }
    PyOwnedRef keep_result(result);

    Local<Value> loaded = js_from_py(result, context);
    if (loaded.IsEmpty() || !loaded->IsPromise() || PyErr_Occurred())
    {
        std::string message = PyErr_Occurred() ? python_error_message() : "Expected a module loading Promise";
        reject_text(context, resolver, caught, message);
        return;
    }
    caught.Reset();
    bool resolved = false;
    if (resolver->Resolve(context, loaded).To(&resolved) && resolved)
        return;
    if (!caught.CanContinue())
        caught.ReThrow();
    else
        caught.Reset();
}

// import() itself only queues the load. Evaluating a module here would run
// inside script->Run, and the returned Promise would still be pending when
// user code attaches reactions.
MaybeLocal<Promise>
host_import_module_dynamically(Local<Context> context, Local<Data> host_defined_options,
                               Local<Value> resource_name, Local<String> specifier,
                               Local<FixedArray> import_attributes)
{
    (void)host_defined_options;
    Isolate* isolate = Isolate::GetCurrent();
    EscapableHandleScope scope(isolate);
    Context::Scope context_scope(context);

    Local<Promise::Resolver> resolver;
    if (!Promise::Resolver::New(context).ToLocal(&resolver))
        return MaybeLocal<Promise>();
    Local<Promise> promise = resolver->GetPromise();
    if (import_attributes->Length()) {
        auto reason = Exception::TypeError(String::NewFromUtf8Literal(isolate, "Unsupported module import attributes"));
        if (!reject_resolver(context, resolver, reason)) return {};
        return scope.Escape(promise);
    }

    PyObject* handler = nullptr;
    {
        GILAcquireScope gil;
        context_c* owner = context_from_v8(context);
        if (owner != nullptr && context_is_active(owner))
            handler = owner->data()->dynamic_import_handler;
    }
    MicrotaskQueue* queue = context->GetMicrotaskQueue();
    if (handler == nullptr || queue == nullptr)
    {
        if (!reject_resolver(context, resolver, error_message(isolate, "Not supported")))
            return MaybeLocal<Promise>();
        return scope.Escape(promise);
    }

    Local<Array> payload = Array::New(isolate, 3);
    Local<Value> referrer = resource_name->IsString() ? resource_name : Local<Value>(Null(isolate));
    bool stored = false;
    if (!payload->Set(context, 0u, resolver).To(&stored) || !stored ||
        !payload->Set(context, 1u, specifier).To(&stored) || !stored ||
        !payload->Set(context, 2u, referrer).To(&stored) || !stored)
        return MaybeLocal<Promise>();
    queue->EnqueueMicrotask(
        isolate, CallbackBoundary<on_dynamic_import_microtask>::call, payload);
    return scope.Escape(promise);
}

}  // namespace

void
install_dynamic_import_hook(IsolateState* state)
{
    state->isolate()->SetHostImportModuleDynamicallyCallback(host_import_module_dynamically);
}
