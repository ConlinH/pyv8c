#include "bridge_base.h"
#include "context.h"
#include "convert.h"
#include "crossing.h"
#include "execution.h"
#include "gil_scope.h"
#include "watchdog.h"
#include "js_exception.h"

using namespace v8;

namespace {
void initialize_import_meta(Local<Context> context, Local<Module> module, Local<Object> meta)
{
    GILAcquireScope gil;
    auto* owner = context_from_v8(context);
    if (!owner || !owner->data()->resources) return;
    auto* isolate = Isolate::GetCurrent();
    auto& resources = *owner->data()->resources;
    for (size_t i = 0; i < resources.modules.size(); ++i) {
        if (resources.modules[i]->Get(isolate) != module) continue;
        Local<String> url;
        if (String::NewFromUtf8(isolate, resources.module_urls[i].c_str()).ToLocal(&url))
            (void)meta->CreateDataProperty(context, String::NewFromUtf8Literal(isolate, "url"), url);
        return;
    }
}

struct LinkScope {
    static thread_local LinkScope* active;
    context_c* owner;
    PyObject* edges;
    LinkScope* previous = active;
    LinkScope(context_c* owner, PyObject* edges) : owner(owner), edges(edges) { active = this; }
    ~LinkScope() { active = previous; }
};
thread_local LinkScope* LinkScope::active = nullptr;

PyObject* dict_entry_ref(PyObject* dict, PyObject* key)
{
#if defined(Py_TARGET_ABI3T) || defined(Py_GIL_DISABLED)
    PyObject* result = nullptr;
    return PyDict_GetItemRef(dict, key, &result) == 1 ? result : nullptr;
#else
    auto* result = PyDict_GetItemWithError(dict, key);
    return result ? PyV8_NewRef(result) : nullptr;
#endif
}

MaybeLocal<Module> resolve_module(Local<Context> context, Local<String> specifier,
                                  Local<FixedArray>, Local<Module> referrer)
{
    auto* scope = LinkScope::active;
    auto* isolate = Isolate::GetCurrent();
    auto& modules = scope->owner->data()->resources->modules;
    for (size_t i = 0; i < modules.size(); ++i) {
        if (modules[i]->Get(isolate) != referrer) continue;
        PyOwnedRef index(PyLong_FromSize_t(i));
        PyOwnedRef name(py_from_js(specifier, context));
        PyOwnedRef imports(index.get() ? dict_entry_ref(scope->edges, index.get()) : nullptr);
        PyOwnedRef target(imports.get() && PyDict_Check(imports.get()) && name.get()
            ? dict_entry_ref(imports.get(), name.get()) : nullptr);
        if (target.get() && PyLong_Check(target.get())) {
            auto id = PyLong_AsSize_t(target.get());
            if (!PyErr_Occurred() && id < modules.size()) return modules[id]->Get(isolate);
        }
        break;
    }
    PyErr_Clear();
    isolate->ThrowException(Exception::TypeError(String::NewFromUtf8Literal(isolate, "Unresolved module dependency")));
    return {};
}
}

PyObject* context_compile_module(context_c* self, PyObject* args)
{
    PyObject *source, *filename;
    if (!PyArg_ParseTuple(args, "UU", &source, &filename)) return nullptr;
    ExecutionScope execution(self);
    if (!execution) return nullptr;
    auto* isolate = execution.isolate();
    auto context = execution.context();
    JS_TRY
    Local<Value> text = js_from_py(source, context);
    Local<Value> name = js_from_py(filename, context);
    if (text.IsEmpty() || name.IsEmpty()) return nullptr;
    ScriptOrigin origin(name, 0, 0, false, -1, {}, false, false, true);
    ScriptCompiler::Source input(text.As<String>(), origin);
    Local<Module> module;
    bool compiled = without_gil([&] {
        return ScriptCompiler::CompileModule(isolate, &input).ToLocal(&module);
    });
    PY_PROPAGATE_JS;
    if (!compiled) {
        PyErr_SetString(PyExc_RuntimeError, "module compilation failed");
        return nullptr;
    }
    auto requests = module->GetModuleRequests();
    PyOwnedRef dependencies(PyTuple_New(requests->Length()));
    if (!dependencies.get()) return nullptr;
    for (int i = 0; i < requests->Length(); ++i) {
        auto request = requests->Get(i).As<ModuleRequest>();
        if (request->GetImportAttributes()->Length()) {
            PyErr_SetString(PyExc_TypeError, "module import attributes are unsupported");
            return nullptr;
        }
        auto* specifier = py_from_js(request->GetSpecifier(), context);
        if (!specifier || PyTuple_SetItem(dependencies.get(), i, specifier) < 0) return nullptr;
    }
    auto& modules = self->data()->resources->modules;
    auto slot = std::make_unique<V8HandleSlot<Module>>();
    slot->Set(self->data()->isolate_state, isolate, module);
    auto id = modules.size();
    String::Utf8Value url(isolate, name);
    if (!*url) return PyErr_NoMemory();
    self->data()->resources->module_urls.emplace_back(*url, url.length());
    modules.push_back(std::move(slot));
    isolate->SetHostInitializeImportMetaObjectCallback(initialize_import_meta);
    return Py_BuildValue("nO", static_cast<Py_ssize_t>(id), dependencies.get());
}

PyObject* context_evaluate_module(context_c* self, PyObject* args)
{
    Py_ssize_t id;
    PyObject* edges;
    if (!PyArg_ParseTuple(args, "nO!", &id, &PyDict_Type, &edges)) return nullptr;
    ExecutionScope execution(self);
    if (!execution) return nullptr;
    auto* isolate = execution.isolate();
    auto context = execution.context();
    auto& modules = self->data()->resources->modules;
    if (id < 0 || static_cast<size_t>(id) >= modules.size()) {
        PyErr_SetString(PyExc_ValueError, "unknown module record");
        return nullptr;
    }
    JS_TRY
    auto module = modules[id]->Get(isolate);
    if (module->GetStatus() == Module::kUninstantiated) {
        LinkScope linking(self, edges);
        if (!module->InstantiateModule(context, resolve_module).FromMaybe(false)) {
            PY_PROPAGATE_JS;
            PyErr_SetString(PyExc_RuntimeError, "module linking failed");
            return nullptr;
        }
    }
    Local<Value> evaluation;
    DeadlineScope budget(self->data()->timeout, isolate);
    budget.start();
    bool evaluated = without_gil([&] { return module->Evaluate(context).ToLocal(&evaluation); });
    budget.stop();
    PY_PROPAGATE_JS;
    if (budget.terminated()) {
        PyErr_SetNone((PyObject*)js_terminated_type);
        return nullptr;
    }
    if (!evaluated) {
        PyErr_SetString(PyExc_RuntimeError, "module evaluation failed");
        return nullptr;
    }
    PyOwnedRef promise(py_from_js(evaluation, context));
    if (!promise.get()) return nullptr;
    PyOwnedRef ns(py_from_js(module->GetModuleNamespace(), context));
    if (!ns.get()) return nullptr;
    return PyTuple_Pack(2, promise.get(), ns.get());
}
