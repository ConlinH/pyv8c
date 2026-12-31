#pragma once
#include <cstdint>
#include <cstddef>

// Immutable installation data borrowed from the Rust session. No Web API opcodes.
namespace pyv8c::bridge {
using Id = std::uint32_t;
constexpr Id absent = UINT32_MAX;
enum class Site : Id { Interface, Prototype, Instance };
enum class Kind : Id {
  Accessor,
  Method,
  Constant,
  Constructor,
  ArrayIntrinsic,
  Alias,
  Unscopables,
  ToStringTag,
  ObjectIntrinsic,
  Undefined
};
enum class Route : Id { Stub, Illegal, Global, Native, Dictionary, Effect, Service, Data, Script };
enum class Shape : Id { Constructor, Callback, Namespace, Prototype };
struct PropertyPolicy {
  enum Flag : std::uint8_t {
    ReadOnly = 1, DontEnum = 2, DontDelete = 4, CheckOwn = 8, CheckPrototype = 16,
    AllKeys = 32, ThrowStrict = 64, SilentSuccess = 128
  };
  std::uint8_t actions[6];  // TraceProperty::Kind; zero means no interception.
  explicit operator bool() const {
    for (auto action : actions) if (action) return true;
    return false;
  }
};
struct Interface {
  Id name, parent, first, count, slot, flags, length, prototype_flags;
  Shape shape;
  Id call_slot;
  enum Flag : std::uint8_t { Undetectable = 1, CheckAccess = 2 };
  std::uint8_t deferred, error_prototype, named_non_masking, instance_flags;
  PropertyPolicy indexed, named;
};
struct Member {
  Id name;
  Site site;
  Kind kind;
  Id flags, length, slot, setter, value, unscopable;
};
enum class ShapeIn : std::uint16_t {
  Empty, TextOptions, CallbackOptions, Wrapped, Function, Timer, TimerId, RealmFunction,
  NodeOptions, Flag, Handler, Value, NativeSequence, Scalar, Positional,
  RegisterClass, SuperConstruct, RegistryText, RegistryLookup, RegistryNode
};
struct Slot {
  Id owner, member;
  // Service cache: 0 none, positive Context slot, absent private receiver value.
  Route route;
  Id first, count, required, cache;
  std::uint8_t returns_promise;
  enum Access : std::uint8_t { Ordinary, SameOrigin, CrossOrigin } access;
  ShapeIn input;
};
// Immutable Web IDL conversions. Slot.first/count select a contiguous argument list.
// Composite parameters point at their children via reserved_field and flags >> 16.
// For leaves reserved_field may hold an interned default or interface name.
struct Parameter {
  enum Kind : Id {
    Text, Boolean, Node, NodeOrText, Index, NullToEmpty,
    Number, Sequence, Record, Dictionary, Union, Enumeration, ArrayBuffer, View, Native,
    WriteBack, Callable, Serialize, Object, AnyNull, Json, ByteString, ArrayIndexOrText, Overloads, Overload, Promise
  } kind;
  enum Flag : Id { Optional = 1, Nullable = 2, Variadic = 4, SkipNull = 8, Resizable = 16, Missing = 32, ShortOverload = 64, External = 128,
                   FiniteFloat = 256, FiniteDouble = 512, Permissive = 1024, MutableView = 2048,
                   CaptureView = 4096, ReadInternalView = 8192 };
  Id flags;
  Id name, reserved_field;
};
struct Arg {
  Id name, index;
  double fallback;
};
struct View {
  Id version, size, global, count;
  const Interface* interfaces;
  const Member* members;
  const Slot* slots;
  const Arg* args;
  const Parameter* parameters;
  const char* strings;
};
struct Field {
  const char* name;
  std::size_t len;
  double value;
};
struct Reply {
  enum Type : Id { Undefined, Number, Object, Record } type;
  Id interface_id;
  std::uint64_t object;
  double number;
  const Field* fields;
  std::size_t count;
};
static_assert(sizeof(View) == 64 && sizeof(Interface) == 56 && offsetof(Interface, call_slot) == 36 &&
              offsetof(Interface, named) == 50 && sizeof(Member) == 36 && sizeof(Slot) == 32 &&
              offsetof(Slot, input) == 30);
static_assert(sizeof(Parameter) == 16 && offsetof(View, parameters) == 48);
static_assert(sizeof(Reply) == 40 && sizeof(Arg) == 16 && sizeof(Field) == 24);
struct ServiceInput {
  enum Tag : Id { Missing, Null, Text, Boolean, Node, Index, BooleanField, TextField } tag;
  Id size;
  std::uint64_t payload;
  const std::uint16_t* data;
};
// Rust decides which JS handles must stay reachable together. Only V8 holds
// these edges, so unreachable components (including callback cycles) can die.
struct ObjectLink {
  std::uint64_t handle, anchor, document;
  Id brand;
  enum : Id { Member, Retain, Release, SameObject, Create, Notify, Enqueue } kind;
};
struct ServiceReply {
  enum : Id { Undefined, Null, Boolean, Number, String, Object, Singleton, Strings, Throw, Bind, Window, Document, Construct } kind;
  Id brand;
  std::uint64_t handle;
  double number;
  const std::uint16_t* data;
  std::size_t size;
  const ObjectLink* links;
  std::size_t link_count;
  bool pending;
  bool external_changed;
  bool reactions;
};
static_assert(sizeof(ObjectLink) == 32 && sizeof(ServiceReply) == 64 && sizeof(ServiceInput) == 24 && offsetof(ServiceInput, data) == 16);
// One owner-local instruction. Pointers are borrowed until reentry, never
// retained across a JS invocation. Targets are native IDs, not handles.
struct LoadStep {
  enum : Id {
    Done,
    Create,
    Drop,
    Script,
    Lifecycle,
    Dispatch,
    Links,
    Retain,
    Release,
    RejectTypeError,
    CompileModule,  // result.brand = module type, result.handle = opaque credentials tag
    EvaluateModule,
    SettleImport,
    Effect
  } kind;
  Id realm;
  std::uint64_t target;
  const char* data;
  std::size_t len;
  const char* url;
  union {
    std::size_t url_len;   // Script, CompileModule, EvaluateModule
    std::uint64_t ticket;  // Retain, Release, SettleImport
    std::size_t checkpoint;  // RejectTypeError: end of a rejection batch
  };
  ServiceReply result;
};
static_assert(sizeof(LoadStep) == 112 && offsetof(LoadStep, result) == 48);
struct ModuleAttr {
  const char* key;
  std::size_t key_len;
  const char* value;
  std::size_t value_len;
};
struct ModuleRequestInput {
  const char* specifier;
  std::size_t specifier_len;
  const ModuleAttr* attrs;
  std::size_t attrs_len;
  std::uint32_t phase;  // 0 = evaluation, non-zero = unsupported phase
  std::uint32_t reserved;
};
static_assert(sizeof(ModuleAttr) == 32 && sizeof(ModuleRequestInput) == 40);
struct Session;
extern "C" {
std::uint64_t bindings_begin_load(Session*, Id origin, bool nested) noexcept;
bool bindings_load_step(Session*, std::uint64_t run, LoadStep*) noexcept;
void bindings_end_load(Session*, std::uint64_t run) noexcept;
void bindings_finish_script(Session*, Id realm) noexcept;
bool bindings_module_compiled(Session*, Id realm, std::uint64_t module_id, bool ok,
                              const ModuleRequestInput* requests, std::size_t count) noexcept;
std::uint64_t bindings_module_dep(const Session*, Id realm, std::uint64_t module_id,
                                  std::size_t index) noexcept;
bool bindings_module_meta_url(const Session*, Id realm, std::uint64_t module_id,
                              const char** url, std::size_t* len) noexcept;
bool bindings_module_resolve(Session*, Id realm, const char* base, std::size_t base_len,
                             const char* specifier, std::size_t spec_len,
                             const char** out, std::size_t* out_len, bool* is_error) noexcept;
bool bindings_dynamic_import(Session*, Id realm, Id credential_tag,
                             const char* referrer, std::size_t referrer_len,
                             const char* specifier, std::size_t spec_len,
                             const ModuleAttr* attrs, std::size_t attrs_len,
                             std::uint64_t* ticket, const char** error,
                             std::size_t* error_len) noexcept;
Id bindings_global_realm(const Session*, Id origin, Id slot) noexcept;
Id bindings_origin_token(const Session*, Id realm) noexcept;
Id bindings_child(const Session*, Id realm, Id index) noexcept;
Id bindings_retire_child(const Session*, Id root) noexcept;
struct RemoteProperty {
  Id name;
  enum SymbolKey : Id { StringKey, Tag, HasInstance, Spreadable, Unknown } symbol;
  Id getter, setter, method, length, target, flags;
};
static_assert(sizeof(RemoteProperty) == 32 && offsetof(Slot, access) == 29);
const RemoteProperty* bindings_remote_keys(const Session*, Id brand, std::size_t* count) noexcept;
bool bindings_remote(const Session*, Id target, Id brand, Id operation, Id symbol,
                     const std::uint16_t* name, size_t len, RemoteProperty*) noexcept;
bool bindings_access_error(Session*, ServiceReply*) noexcept;
// Queries (read=false) report exceptions without materializing the value.
bool bindings_index(Session*, std::uint64_t, Id, bool read, ServiceReply*) noexcept;
bool bindings_named(Session*, std::uint64_t, const std::uint16_t*, std::size_t, bool read, ServiceReply*) noexcept;
// Virtual properties take converted text, null, or Missing for deletion.
// AllKeys permits writes to new names after the shadowing checks.
bool bindings_set_named(Session*, std::uint64_t, const std::uint16_t*, std::size_t,
                        const ServiceInput*, ServiceReply*) noexcept;
bool bindings_keys(Session*, std::uint64_t, bool, ServiceReply*) noexcept;
bool bindings_mount(Session*, Id realm, std::uint64_t global, const char*, size_t, ServiceReply*) noexcept;
bool bindings_document_meta(const Session*, Id realm,
                            void (*sink)(void*, const char*, std::size_t),
                            void* data) noexcept;
std::int32_t bindings_selector_matches(const Session*, Id realm, const char* selector,
                                       std::size_t len,
                                       void (*sink)(void*, const char*, std::size_t),
                                       void* data) noexcept;
bool bindings_environment(Session*, const char*, size_t, const void*) noexcept;
bool bindings_service(Session*, Id, std::uint64_t, Id, Id caller, const ServiceInput*, size_t, ServiceReply*) noexcept;
using Wake = void (*)(void*);
using LogSink = bool (*)(void*, std::uint8_t, const char*, std::size_t);
Session* bindings_open(const std::uint8_t*, std::size_t, std::uint64_t, const char*, Wake, void*,
                       LogSink, void*, View*, char*, std::size_t) noexcept;
// Validate and record a placeholder. Only a constructor returns a new handle.
bool bindings_stub(Session*, Id, std::uint64_t, bool, std::uint64_t* handle) noexcept;
const char* bindings_report(Session*, bool, std::size_t*) noexcept;
void bindings_close(Session*) noexcept;
// 0 rejects recursion, 1 invokes normally, 2 retains a SameObject result.
std::uint8_t bindings_enter_override(Session*, Id, Id, std::uint64_t, bool instance_call) noexcept;
void bindings_leave_override(Session*) noexcept;
Id bindings_override(const Session*, const char*, const char*, const char*, const char*, bool, std::uint8_t*) noexcept;
std::uint64_t bindings_extension_id(Session*, Id, std::uint64_t) noexcept;
void bindings_drain_extensions(Session*, void (*)(void*, const char*, std::size_t), void*) noexcept;
Id bindings_original_slot(const Session*, Id, std::uint64_t, const char*, std::uint8_t) noexcept;
std::uint64_t bindings_extension_object(Session*, Id, Id, const char*, std::uint64_t, Id*) noexcept;
bool bindings_receiver(const Session*, Id, std::uint64_t, bool) noexcept;
bool bindings_is_node(const Session*, std::uint64_t handle) noexcept;
bool bindings_is_native(const Session*, std::uint64_t, Id interface_name) noexcept;
bool bindings_accepts(const Session*, Id slot, std::uint64_t object) noexcept;
bool bindings_call(Session*, Id slot, std::uint64_t object, const double*, std::size_t, Reply*) noexcept;
void bindings_release(Session*, std::uint64_t object) noexcept;
std::size_t bindings_external_bytes(const Session*) noexcept;
}
}  // namespace pyv8c::bridge
