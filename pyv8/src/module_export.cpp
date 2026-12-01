#include <Python.h>

extern PyMethodDef v8_methods[];
int pyv8_module_exec(PyObject* module);

#ifdef Py_TARGET_ABI3T
PyMODEXPORT_FUNC PyModExport__pyv8()
{
    PyABIInfo_VAR(abi);
    static PySlot slots[] = {
        PySlot_STATIC_DATA(Py_mod_abi, &abi),
        PySlot_DATA(Py_mod_name, "_pyv8"),
        PySlot_DATA(Py_mod_doc, "V8 bindings for the main CPython interpreter."),
        PySlot_STATIC_DATA(Py_mod_methods, v8_methods),
        PySlot_DATA(Py_mod_multiple_interpreters, Py_MOD_MULTIPLE_INTERPRETERS_NOT_SUPPORTED),
        PySlot_DATA(Py_mod_gil, Py_MOD_GIL_NOT_USED),
        PySlot_FUNC(Py_mod_exec, pyv8_module_exec),
        PySlot_END,
    };
    return slots;
}
#else
static PyModuleDef_Slot v8_module_slots[] = {
#ifdef Py_GIL_DISABLED
    {Py_mod_gil, Py_MOD_GIL_NOT_USED},
#endif
    {Py_mod_exec, (void*)pyv8_module_exec},
    {0, NULL},
};

static PyModuleDef v8_module_def = {
    PyModuleDef_HEAD_INIT,
    "_pyv8",
    "V8 bindings for the main CPython interpreter.",
    0,
    v8_methods,
    v8_module_slots,
    NULL,
    NULL,
    NULL,
};

PyMODINIT_FUNC PyInit__pyv8()
{
    // Multi-phase initialization runs pyv8_module_exec in every interpreter,
    // allowing the process-global RuntimeManager policy to be enforced.
    return PyModuleDef_Init(&v8_module_def);
}
#endif
