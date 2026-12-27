#include "bridge/modules.h"
#include "bridge/effects.h"
#include <string>
#include <unordered_map>
#include <vector>

namespace pyv8c::bridge {
struct RealmModules {
  struct SavedError {
    v8::Global<v8::Value> exception;
    std::vector<std::uint16_t> message;
    std::vector<std::uint16_t> filename;
    Id lineno = 0;
    Id colno = 0;
  };
  std::unordered_map<std::uint64_t, v8::Global<v8::Module>> modules;
  std::unordered_multimap<int, std::uint64_t> hash_to_id;
  std::unordered_map<std::uint64_t, SavedError> errors;
  std::unordered_map<std::uint64_t, v8::Global<v8::Value>> json_values;
  std::unordered_map<std::uint64_t, v8::Global<v8::Promise>> eval_promises;
};

namespace {
using namespace v8;

State* StateFromContext(Local<Context> ctx) {
  if (ctx.IsEmpty()) return nullptr;
  auto data = ctx->GetEmbedderData(State::kState);
  if (data.IsEmpty() || !data->IsExternal()) return nullptr;
  return static_cast<State*>(
      data.As<External>()->Value(kExternalPointerTypeTagDefault));
}

RealmModules& EnsureRealmModules(State& state, Id realm) {
  auto& slot = state.realm_modules[realm];
  if (!slot) slot = new RealmModules();
  return *slot;
}

RealmModules* FindRealmModules(State& state, Id realm) {
  auto it = state.realm_modules.find(realm);
  return it == state.realm_modules.end() ? nullptr : it->second;
}

std::uint64_t FindModuleId(const RealmModules& rm, Isolate* vm, Local<Module> module) {
  const auto range = rm.hash_to_id.equal_range(module->GetIdentityHash());
  for (auto it = range.first; it != range.second; ++it) {
    auto found = rm.modules.find(it->second);
    if (found != rm.modules.end() && found->second.Get(vm) == module) return it->second;
  }
  return 0;
}

std::string ToUtf8(Isolate* vm, Local<String> text) {
  std::string out(text->Utf8Length(vm), '\0');
  if (!out.empty()) {
    const auto written = text->WriteUtf8(vm, out.data(), out.size(), String::WriteFlags::kReplaceInvalidUtf8);
    out.resize(written);
  }
  return out;
}

std::vector<std::uint16_t> ToUtf16(Isolate* vm, Local<String> text) {
  std::vector<std::uint16_t> out(text->Length());
  if (!out.empty()) text->Write(vm, 0, static_cast<uint32_t>(out.size()), out.data());
  return out;
}

void SaveCompileError(RealmModules& rm, std::uint64_t id, Isolate* vm, Local<Context> ctx,
                      TryCatch& caught, Local<String> fallback_url) {
  RealmModules::SavedError err;
  err.exception.Reset(vm, caught.Exception());
  auto msg = caught.Message();
  Local<String> msg_text = msg.IsEmpty()
                               ? String::NewFromUtf8Literal(vm, "Syntax error")
                               : msg->Get();
  Local<String> file_text = fallback_url;
  if (!msg.IsEmpty()) {
    auto res = msg->GetScriptOrigin().ResourceName();
    if (!res.IsEmpty() && res->IsString() && res.As<String>()->Length() > 0) {
      file_text = res.As<String>();
    }
    err.lineno = static_cast<Id>(msg->GetLineNumber(ctx).FromMaybe(0));
    const int col = msg->GetStartColumn(ctx).FromMaybe(-1);
    err.colno = col >= 0 ? static_cast<Id>(col + 1) : 0;
  }
  err.message = ToUtf16(vm, msg_text);
  err.filename = ToUtf16(vm, file_text);
  rm.errors[id] = std::move(err);
}

MaybeLocal<Promise> JsonModuleEvaluate(Local<Context> ctx, Local<Module> module) {
  auto* vm = v8::Isolate::GetCurrent();
  auto* state = StateFromContext(ctx);
  if (!state) return {};
  auto* rm = FindRealmModules(*state, state->RealmId(ctx));
  if (!rm) return {};
  const auto id = FindModuleId(*rm, vm, module);
  auto val_it = rm->json_values.find(id);
  if (val_it == rm->json_values.end()) return {};
  auto default_key = String::NewFromUtf8Literal(vm, "default");
  if (!module->SetSyntheticModuleExport(vm, default_key, val_it->second.Get(vm)).FromMaybe(false)) {
    return {};
  }
  Local<Promise::Resolver> resolver;
  if (!Promise::Resolver::New(ctx).ToLocal(&resolver)) return {};
  if (!resolver->Resolve(ctx, Undefined(vm)).FromMaybe(false)) return {};
  return resolver->GetPromise();
}

MaybeLocal<Module> ResolveModuleByIndex(Local<Context> ctx, std::size_t index,
                                        Local<Module> referrer) {
  auto* vm = v8::Isolate::GetCurrent();
  auto* state = StateFromContext(ctx);
  if (!state) return {};
  const auto realm = state->RealmId(ctx);
  auto* rm = FindRealmModules(*state, realm);
  if (!rm) return {};
  const auto referrer_id = FindModuleId(*rm, vm, referrer);
  if (!referrer_id) return {};
  const auto dep_id = bindings_module_dep(state->session, realm, referrer_id, index);
  if (!dep_id) return {};
  auto it = rm->modules.find(dep_id);
  if (it == rm->modules.end()) return {};
  return it->second.Get(vm);
}

void ReportAsyncRejection(const Info& info) {
  auto* vm = info.GetIsolate();
  auto ctx = vm->GetCurrentContext();
  auto* state = StateFromContext(ctx);
  if (!state) return;
  std::string url;
  if (info.Data()->IsString()) url = ToUtf8(vm, info.Data().As<String>());
  auto reason = info[0];
  ReportUncaughtValue(*state, ctx, reason, Exception::CreateMessage(vm, reason), url, false);
}

void OnImportFulfilled(const Info& info) {
  auto* vm = info.GetIsolate();
  auto ctx = vm->GetCurrentContext();
  auto pair = info.Data().As<Array>();
  Local<Value> resolver_val, ns_val;
  if (pair->Get(ctx, 0).ToLocal(&resolver_val) && pair->Get(ctx, 1).ToLocal(&ns_val)) {
    (void)resolver_val.As<Promise::Resolver>()->Resolve(ctx, ns_val);
  }
}

void OnImportRejected(const Info& info) {
  auto* vm = info.GetIsolate();
  auto ctx = vm->GetCurrentContext();
  auto pair = info.Data().As<Array>();
  Local<Value> resolver_val;
  if (pair->Get(ctx, 0).ToLocal(&resolver_val)) {
    (void)resolver_val.As<Promise::Resolver>()->Reject(ctx, info[0]);
  }
}

void ImportMetaResolve(const Info& info) {
  auto* vm = info.GetIsolate();
  auto ctx = vm->GetCurrentContext();
  auto* state = StateFromContext(ctx);
  if (!state) return;
  Local<String> spec_str;
  if (!info[0]->ToString(ctx).ToLocal(&spec_str)) return;
  const std::string base = info.Data()->IsString() ? ToUtf8(vm, info.Data().As<String>()) : std::string{};
  const std::string spec = ToUtf8(vm, spec_str);
  const char* out = nullptr;
  std::size_t out_len = 0;
  bool is_error = false;
  if (!bindings_module_resolve(state->session, state->RealmId(ctx),
                               base.data(), base.size(),
                               spec.data(), spec.size(),
                               &out, &out_len, &is_error)) {
    vm->ThrowException(Exception::TypeError(String::NewFromUtf8Literal(vm, "Failed to resolve module specifier.")));
    return;
  }
  Local<String> text;
  if (!String::NewFromUtf8(vm, out_len ? out : "", NewStringType::kNormal,
                           static_cast<int>(out_len)).ToLocal(&text)) return;
  if (is_error) {
    vm->ThrowException(Exception::TypeError(text));
    return;
  }
  info.GetReturnValue().Set(text);
}

void HostInitializeImportMetaObject(Local<Context> ctx, Local<Module> module, Local<Object> meta) {
  auto* vm = v8::Isolate::GetCurrent();
  auto* state = StateFromContext(ctx);
  if (!state) return;
  const auto realm = state->RealmId(ctx);
  auto* rm = FindRealmModules(*state, realm);
  if (!rm) return;
  const auto id = FindModuleId(*rm, vm, module);
  if (!id) return;
  const char* url_ptr = nullptr;
  std::size_t url_len = 0;
  if (!bindings_module_meta_url(state->session, realm, id, &url_ptr, &url_len)) return;
  Local<String> url_str;
  if (!String::NewFromUtf8(vm, url_len ? url_ptr : "", NewStringType::kNormal,
                           static_cast<int>(url_len)).ToLocal(&url_str)) return;
  (void)meta->CreateDataProperty(ctx, String::NewFromUtf8Literal(vm, "url"), url_str);
  Local<Function> resolve_fn;
  if (Function::New(ctx, ImportMetaResolve, url_str, 1, ConstructorBehavior::kThrow).ToLocal(&resolve_fn)) {
    resolve_fn->SetName(String::NewFromUtf8Literal(vm, "resolve"));
    (void)meta->CreateDataProperty(ctx, String::NewFromUtf8Literal(vm, "resolve"), resolve_fn);
  }
}

MaybeLocal<Promise> HostImportModuleDynamically(Local<Context> ctx, Local<Data> host_defined_options,
                                                Local<Value>, Local<String> specifier,
                                                Local<FixedArray> import_attributes) {
  auto* vm = v8::Isolate::GetCurrent();
  Local<Promise::Resolver> resolver;
  if (!Promise::Resolver::New(ctx).ToLocal(&resolver)) return {};
  auto* state = StateFromContext(ctx);
  if (!state) {
    (void)resolver->Reject(ctx, Exception::TypeError(String::NewFromUtf8Literal(vm, "Dynamic import unavailable.")));
    return resolver->GetPromise();
  }
  std::string referrer;
  if (!host_defined_options.IsEmpty() && host_defined_options->IsFixedArray()) {
    auto opts = host_defined_options.As<FixedArray>();
    if (opts->Length() >= 1) {
      auto first = opts->Get(0);
      if (!first.IsEmpty() && first->IsValue() && first.As<Value>()->IsString()) {
        referrer = ToUtf8(vm, first.As<String>());
      }
    }
  }
  const std::string spec = ToUtf8(vm, specifier);
  // Dynamic import attribute FixedArray has stride 2: [key, value, ...].
  const int attr_count = import_attributes->Length() / 2;
  std::vector<std::string> attr_strings;
  attr_strings.reserve(static_cast<std::size_t>(attr_count) * 2);
  std::vector<ModuleAttr> attrs;
  attrs.reserve(static_cast<std::size_t>(attr_count));
  for (int i = 0; i < attr_count; ++i) {
    auto k = import_attributes->Get(i * 2).As<String>();
    auto v = import_attributes->Get(i * 2 + 1).As<String>();
    attr_strings.push_back(ToUtf8(vm, k));
    attr_strings.push_back(ToUtf8(vm, v));
  }
  for (int i = 0; i < attr_count; ++i) {
    const auto& k = attr_strings[static_cast<std::size_t>(i) * 2];
    const auto& v = attr_strings[static_cast<std::size_t>(i) * 2 + 1];
    attrs.push_back({k.data(), k.size(), v.data(), v.size()});
  }
  std::uint64_t ticket = 0;
  const char* err_ptr = nullptr;
  std::size_t err_len = 0;
  if (!bindings_dynamic_import(state->session, state->RealmId(ctx),
                               referrer.data(), referrer.size(),
                               spec.data(), spec.size(),
                               attrs.empty() ? nullptr : attrs.data(), attrs.size(),
                               &ticket, &err_ptr, &err_len)) {
    Local<String> msg;
    if (!String::NewFromUtf8(vm, err_len ? err_ptr : "Failed to import module.", NewStringType::kNormal,
                             static_cast<int>(err_len)).ToLocal(&msg)) return {};
    (void)resolver->Reject(ctx, Exception::TypeError(msg));
    return resolver->GetPromise();
  }
  if (!StorePendingResolver(*state, ctx, ticket, resolver)) {
    (void)resolver->Reject(ctx, Exception::TypeError(String::NewFromUtf8Literal(vm, "Failed to schedule import.")));
  }
  return resolver->GetPromise();
}

Local<Value> MakeError(Isolate* vm, Id brand, const char* data, std::size_t len) {
  Local<String> msg;
  if (!String::NewFromUtf8(vm, len ? data : "Module error", NewStringType::kNormal,
                           static_cast<int>(len)).ToLocal(&msg)) {
    return Exception::TypeError(String::NewFromUtf8Literal(vm, "Module error"));
  }
  return brand == 2 ? Exception::SyntaxError(msg) : Exception::TypeError(msg);
}

bool AttachPendingHandlers(Local<Context> ctx, Local<Promise> eval_promise, Local<Module> mod,
                           Local<Promise::Resolver> resolver) {
  auto* vm = v8::Isolate::GetCurrent();
  Local<Value> elems[] = {resolver, mod->GetModuleNamespace()};
  auto pair = Array::New(vm, elems, 2);
  Local<Function> on_ok, on_err;
  if (!Function::New(ctx, OnImportFulfilled, pair, 1, ConstructorBehavior::kThrow).ToLocal(&on_ok) ||
      !Function::New(ctx, OnImportRejected, pair, 1, ConstructorBehavior::kThrow).ToLocal(&on_err)) {
    return false;
  }
  return !eval_promise->Then(ctx, on_ok, on_err).IsEmpty();
}
}  // namespace

void RegisterModuleCallbacks(State& state) {
  state.vm->SetHostImportModuleDynamicallyCallback(HostImportModuleDynamically);
  state.vm->SetHostInitializeImportMetaObjectCallback(HostInitializeImportMetaObject);
}

void UnregisterModuleCallbacks(State& state) noexcept {
  state.vm->SetHostImportModuleDynamicallyCallback(nullptr);
  state.vm->SetHostInitializeImportMetaObjectCallback(nullptr);
}

void ClearRealmModules(State& state, Id realm) noexcept {
  auto it = state.realm_modules.find(realm);
  if (it != state.realm_modules.end()) {
    delete it->second;
    state.realm_modules.erase(it);
  }
}

void ClearAllRealmModules(State& state) noexcept {
  for (auto& [_, ptr] : state.realm_modules) {
    delete ptr;
  }
  state.realm_modules.clear();
}

Result CompileModuleStep(State& state, Local<Context> ctx, const LoadStep& step) {
  auto* vm = state.vm;
  auto& rm = EnsureRealmModules(state, step.realm);
  if (step.len > String::kMaxLength || step.url_len > String::kMaxLength) {
    bindings_module_compiled(state.session, step.realm, step.target, false, nullptr, 0);
    return {Result::Ok, {}};
  }
  TryCatch caught(vm);
  Local<String> src_str, url_str;
  if (!String::NewFromUtf8(vm, step.len ? step.data : "", NewStringType::kNormal,
                           static_cast<int>(step.len)).ToLocal(&src_str) ||
      !String::NewFromUtf8(vm, step.url_len ? step.url : "", NewStringType::kNormal,
                           static_cast<int>(step.url_len)).ToLocal(&url_str)) {
    if (caught.HasTerminated() || vm->IsExecutionTerminating()) return {Result::Terminated, {}};
    bindings_module_compiled(state.session, step.realm, step.target, false, nullptr, 0);
    return {Result::Ok, {}};
  }
  auto host_opts = PrimitiveArray::New(vm, 1);
  host_opts->Set(vm, 0, url_str);

  if (step.result.brand == 1) {
    Local<Value> parsed;
    if (!JSON::Parse(ctx, src_str).ToLocal(&parsed)) {
      if (caught.HasTerminated() || vm->IsExecutionTerminating()) return {Result::Terminated, {}};
      SaveCompileError(rm, step.target, vm, ctx, caught, url_str);
      bindings_module_compiled(state.session, step.realm, step.target, false, nullptr, 0);
      return {Result::Ok, {}};
    }
    rm.json_values[step.target].Reset(vm, parsed);
    Local<String> exports[] = {String::NewFromUtf8Literal(vm, "default")};
    auto mod = Module::CreateSyntheticModule(vm, url_str, std::span<const Local<String>>(exports, 1),
                                             JsonModuleEvaluate, host_opts);
    rm.hash_to_id.emplace(mod->GetIdentityHash(), step.target);
    rm.modules[step.target].Reset(vm, mod);
    bindings_module_compiled(state.session, step.realm, step.target, true, nullptr, 0);
    return {Result::Ok, {}};
  }

  ScriptOrigin origin(url_str, 0, 0, true, -1, Local<Value>(), false, false, true, host_opts);
  ScriptCompiler::Source source(src_str, origin);
  Local<Module> mod;
  if (!ScriptCompiler::CompileModule(vm, &source).ToLocal(&mod)) {
    if (caught.HasTerminated() || vm->IsExecutionTerminating()) return {Result::Terminated, {}};
    SaveCompileError(rm, step.target, vm, ctx, caught, url_str);
    bindings_module_compiled(state.session, step.realm, step.target, false, nullptr, 0);
    return {Result::Ok, {}};
  }
  rm.hash_to_id.emplace(mod->GetIdentityHash(), step.target);
  rm.modules[step.target].Reset(vm, mod);

  // Static ModuleRequest::GetImportAttributes() has stride 3: [key, value, source_offset, ...].
  auto requests = mod->GetModuleRequests();
  const int req_count = requests->Length();
  struct StoredReq {
    std::string specifier;
    std::vector<std::string> attr_strings;
    std::vector<ModuleAttr> attrs;
    std::uint32_t phase = 0;
  };
  std::vector<StoredReq> stored;
  stored.reserve(static_cast<std::size_t>(req_count));
  for (int i = 0; i < req_count; ++i) {
    auto req = ModuleRequest::Cast(*requests->Get(i));
    StoredReq item;
    item.specifier = ToUtf8(vm, req->GetSpecifier());
    item.phase = req->GetPhase() == ModuleImportPhase::kEvaluation ? 0U : 1U;
    auto attrs = req->GetImportAttributes();
    const int attr_count = attrs->Length() / 3;
    item.attr_strings.reserve(static_cast<std::size_t>(attr_count) * 2);
    for (int j = 0; j < attr_count; ++j) {
      item.attr_strings.push_back(ToUtf8(vm, attrs->Get(j * 3).As<String>()));
      item.attr_strings.push_back(ToUtf8(vm, attrs->Get(j * 3 + 1).As<String>()));
    }
    stored.push_back(std::move(item));
  }
  std::vector<ModuleRequestInput> inputs;
  inputs.reserve(stored.size());
  for (auto& item : stored) {
    item.attrs.reserve(item.attr_strings.size() / 2);
    for (std::size_t j = 0; j + 1 < item.attr_strings.size(); j += 2) {
      item.attrs.push_back({item.attr_strings[j].data(), item.attr_strings[j].size(),
                            item.attr_strings[j + 1].data(), item.attr_strings[j + 1].size()});
    }
    inputs.push_back({item.specifier.data(), item.specifier.size(),
                      item.attrs.empty() ? nullptr : item.attrs.data(), item.attrs.size(),
                      item.phase, 0});
  }
  bindings_module_compiled(state.session, step.realm, step.target, true,
                           inputs.empty() ? nullptr : inputs.data(), inputs.size());
  return {Result::Ok, {}};
}

Result EvaluateModuleStep(State& state, Local<Context> ctx, const LoadStep& step, bool nested) {
  auto* vm = state.vm;
  TryCatch caught(vm);
  const std::string_view fallback_url =
      step.url_len ? std::string_view(step.url, step.url_len) : std::string_view{};
  if (step.len > 0) {
    auto err = MakeError(vm, step.result.brand, step.data, step.len);
    ReportUncaughtValue(state, ctx, err, Exception::CreateMessage(vm, err), fallback_url, !nested);
    if (caught.HasTerminated() || vm->IsExecutionTerminating()) return {Result::Terminated, {}};
    state.DrainReactions();
    return {Result::Ok, {}};
  }
  auto* rm = FindRealmModules(state, step.realm);
  if (!rm) return {Result::Ok, {}};
  if (auto err_it = rm->errors.find(step.target); err_it != rm->errors.end()) {
    const auto& err = err_it->second;
    ReportRawError(state, ctx, err.exception.Get(vm),
                   err.message.data(), err.message.size(),
                   err.filename.data(), err.filename.size(),
                   err.lineno, err.colno, !nested);
    if (caught.HasTerminated() || vm->IsExecutionTerminating()) return {Result::Terminated, {}};
    state.DrainReactions();
    return {Result::Ok, {}};
  }
  auto mod_it = rm->modules.find(step.target);
  if (mod_it == rm->modules.end()) return {Result::Ok, {}};
  auto mod = mod_it->second.Get(vm);
  if (mod->GetStatus() == Module::kUninstantiated) {
    if (!mod->InstantiateModule(ctx, ResolveModuleByIndex).FromMaybe(false)) {
      if (caught.HasTerminated() || vm->IsExecutionTerminating()) return {Result::Terminated, {}};
      if (caught.HasCaught()) ReportUncaughtError(state, ctx, caught, fallback_url, !nested);
      if (!vm->IsExecutionTerminating()) state.DrainReactions();
      return {Result::Ok, {}};
    }
  }
  Local<Promise> eval_promise;
  if (mod->GetStatus() == Module::kInstantiated) {
    if (!mod->Evaluate(ctx).ToLocal(&eval_promise)) {
      if (caught.HasTerminated() || vm->IsExecutionTerminating()) return {Result::Terminated, {}};
      if (caught.HasCaught()) ReportUncaughtError(state, ctx, caught, fallback_url, !nested);
      if (!vm->IsExecutionTerminating()) state.DrainReactions();
      return {Result::Ok, {}};
    }
    rm->eval_promises[step.target].Reset(vm, eval_promise);
  } else if (auto pit = rm->eval_promises.find(step.target); pit != rm->eval_promises.end()) {
    eval_promise = pit->second.Get(vm);
  }
  if (mod->GetStatus() == Module::kErrored) {
    if (!eval_promise.IsEmpty() && eval_promise->State() == Promise::kRejected) {
      eval_promise->MarkAsHandled();
    }
    auto ex = mod->GetException();
    ReportUncaughtValue(state, ctx, ex, Exception::CreateMessage(vm, ex), fallback_url, !nested);
  } else if (!eval_promise.IsEmpty()) {
    if (eval_promise->State() == Promise::kRejected) {
      eval_promise->MarkAsHandled();
      auto reason = eval_promise->Result();
      ReportUncaughtValue(state, ctx, reason, Exception::CreateMessage(vm, reason), fallback_url, !nested);
    } else if (eval_promise->State() == Promise::kPending) {
      Local<String> url_data = String::Empty(vm);
      const char* meta_ptr = nullptr;
      std::size_t meta_len = 0;
      if (bindings_module_meta_url(state.session, step.realm, step.target, &meta_ptr, &meta_len) && meta_len) {
        (void)String::NewFromUtf8(vm, meta_ptr, NewStringType::kNormal,
                                  static_cast<int>(meta_len)).ToLocal(&url_data);
      }
      Local<Function> reporter;
      if (Function::New(ctx, ReportAsyncRejection, url_data, 1, ConstructorBehavior::kThrow).ToLocal(&reporter)) {
        (void)eval_promise->Catch(ctx, reporter);
      }
    }
  }
  if (caught.HasTerminated() || vm->IsExecutionTerminating()) return {Result::Terminated, {}};
  state.DrainReactions();
  return {Result::Ok, {}};
}

Result SettleImportStep(State& state, Local<Context> ctx, const LoadStep& step) {
  auto* vm = state.vm;
  auto resolver = TakePendingResolver(state, ctx, step.ticket);
  if (resolver.IsEmpty()) return {Result::Ok, {}};
  TryCatch caught(vm);
  if (step.len > 0) {
    (void)resolver->Reject(ctx, MakeError(vm, step.result.brand, step.data, step.len));
    return caught.HasTerminated() || vm->IsExecutionTerminating() ? Result{Result::Terminated, {}} : Result{Result::Ok, {}};
  }
  auto* rm = FindRealmModules(state, step.realm);
  if (!rm) {
    (void)resolver->Reject(ctx, Exception::TypeError(String::NewFromUtf8Literal(vm, "Module realm retired.")));
    return {Result::Ok, {}};
  }
  if (auto err_it = rm->errors.find(step.target); err_it != rm->errors.end()) {
    (void)resolver->Reject(ctx, err_it->second.exception.Get(vm));
    return caught.HasTerminated() || vm->IsExecutionTerminating() ? Result{Result::Terminated, {}} : Result{Result::Ok, {}};
  }
  auto mod_it = rm->modules.find(step.target);
  if (mod_it == rm->modules.end()) {
    (void)resolver->Reject(ctx, Exception::TypeError(String::NewFromUtf8Literal(vm, "Missing compiled module.")));
    return {Result::Ok, {}};
  }
  auto mod = mod_it->second.Get(vm);
  if (mod->GetStatus() == Module::kUninstantiated) {
    if (!mod->InstantiateModule(ctx, ResolveModuleByIndex).FromMaybe(false)) {
      if (caught.HasTerminated() || vm->IsExecutionTerminating()) return {Result::Terminated, {}};
      auto ex = caught.HasCaught() ? caught.Exception()
                                   : Exception::TypeError(String::NewFromUtf8Literal(vm, "Module instantiation failed."));
      caught.Reset();
      (void)resolver->Reject(ctx, ex);
      return {Result::Ok, {}};
    }
  }
  Local<Promise> eval_promise;
  if (mod->GetStatus() == Module::kInstantiated) {
    if (!mod->Evaluate(ctx).ToLocal(&eval_promise)) {
      if (caught.HasTerminated() || vm->IsExecutionTerminating()) return {Result::Terminated, {}};
      auto ex = caught.HasCaught() ? caught.Exception()
                                   : Exception::TypeError(String::NewFromUtf8Literal(vm, "Module evaluation failed."));
      caught.Reset();
      (void)resolver->Reject(ctx, ex);
      return {Result::Ok, {}};
    }
    rm->eval_promises[step.target].Reset(vm, eval_promise);
  } else if (auto pit = rm->eval_promises.find(step.target); pit != rm->eval_promises.end()) {
    eval_promise = pit->second.Get(vm);
  }
  if (!eval_promise.IsEmpty()) {
    if (eval_promise->State() == Promise::kPending) {
      (void)AttachPendingHandlers(ctx, eval_promise, mod, resolver);
    } else if (eval_promise->State() == Promise::kFulfilled) {
      (void)resolver->Resolve(ctx, mod->GetModuleNamespace());
    } else {
      eval_promise->MarkAsHandled();
      (void)resolver->Reject(ctx, eval_promise->Result());
    }
  } else if (mod->GetStatus() == Module::kErrored) {
    (void)resolver->Reject(ctx, mod->GetException());
  } else {
    (void)resolver->Resolve(ctx, mod->GetModuleNamespace());
  }
  if (caught.HasTerminated() || vm->IsExecutionTerminating()) return {Result::Terminated, {}};
  state.DrainReactions();
  return {Result::Ok, {}};
}
}  // namespace pyv8c::bridge
