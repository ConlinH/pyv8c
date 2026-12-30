#include "bridge/override_frame.h"
#include <charconv>
#include <cmath>
#include <stdexcept>

namespace pyv8c::bridge {
namespace {
using namespace v8;
using ValueRef = Local<Value>;

Local<String> StringOf(Isolate* vm, std::string_view data) {
  Local<String> result;
  if (data.size() > String::kMaxLength ||
      !String::NewFromUtf8(vm, data.data(), NewStringType::kNormal,
                           static_cast<int>(data.size())).ToLocal(&result))
    throw std::runtime_error("Invalid override text");
  return result;
}

std::string Utf8(Isolate* vm, ValueRef value) {
  if (!value->IsString()) throw std::invalid_argument("Expected text");
  String::Utf8Value text(vm, value);
  if (!*text) throw std::bad_alloc();
  return {*text, static_cast<size_t>(text.length())};
}

ValueRef At(Local<Context> ctx, Local<Array> array, uint32_t i) {
  ValueRef value;
  if (i >= array->Length() || !array->Get(ctx, i).ToLocal(&value))
    throw std::invalid_argument("Missing override field");
  return value;
}

uint32_t Index(ValueRef value) {
  if (!value->IsUint32()) throw std::invalid_argument("Invalid override reference");
  return value.As<Uint32>()->Value();
}

ValueRef Parse(Isolate* vm, Local<Context> ctx, const char* data, size_t size) {
  ValueRef value;
  if (!JSON::Parse(ctx, StringOf(vm, {data, size})).ToLocal(&value))
    throw std::invalid_argument("Invalid override envelope");
  return value;
}
}  // namespace

size_t OverrideFrame::Reference(ValueRef value) {
  // Keep short calls allocation-light and bound the cost of large argument lists.
  if (refs_.size() < 32) {
    for (size_t i = 0; i < refs_.size(); ++i)
      if (refs_[i] == value) return i;
  } else {
    auto remember = [&](ValueRef key, size_t i) {
      if (index_->Set(ctx_, key, Integer::NewFromUnsigned(state_.vm, static_cast<uint32_t>(i))).IsEmpty())
        throw std::runtime_error("Cannot index override object");
    };
    if (index_.IsEmpty()) {
      index_ = Map::New(state_.vm);
      for (size_t i = 0; i < refs_.size(); ++i) remember(refs_[i], i);
    }
    ValueRef known;
    if (!index_->Get(ctx_, value).ToLocal(&known)) throw std::runtime_error("Invalid reference");
    if (!known->IsUndefined()) return Index(known);
    remember(value, refs_.size());
  }
  refs_.push_back(value);
  return refs_.size() - 1;
}

// Only primitives are stringified. Object references never run toJSON,
// enumerate properties or pass through an object-shaped magic marker.
std::string OverrideFrame::Encode(ValueRef value) {
  auto* vm = state_.vm;
  if (value->IsUndefined()) return "[\"u\"]";
  if (value->IsNumber()) {
    double n = value.As<Number>()->Value();
    if (n == 0 && std::signbit(n)) return "[\"n\",\"-0\"]";
    if (!std::isfinite(n))
      return std::isnan(n) ? "[\"n\",\"NaN\"]" : n < 0 ? "[\"n\",\"-Infinity\"]" : "[\"n\",\"Infinity\"]";
  }
  if (value->IsBigInt()) {
    // Hexadecimal limbs avoid decimal digit limits in the host interpreter.
    auto integer = value.As<BigInt>();
    int sign = 0, count = integer->WordCount();
    std::vector<std::uint64_t> words(count ? count : 1);
    integer->ToWordsArray(&sign, &count, words.data());
    std::string hex = sign ? "-" : "";
    hex.reserve(1 + 16 * static_cast<size_t>(count));
    if (!count) hex = "0";
    while (count) {
      char buffer[16];
      const auto end = std::to_chars(buffer, buffer + sizeof(buffer), words[--count], 16).ptr;
      hex.append(sizeof(buffer) - (end - buffer), '0').append(buffer, end);
    }
    return "[\"b\",\"" + hex + "\"]";
  }
  if (!value->IsObject() && !value->IsSymbol()) {
    Local<String> text;
    if (!JSON::Stringify(ctx_, value).ToLocal(&text)) throw std::runtime_error("Invalid scalar");
    return "[\"v\"," + Utf8(vm, text) + "]";
  }
  const size_t i = Reference(value);
  Id brand = absent;
  if (value == ctx_->Global()) brand = state_.view.global;
  else if (value->IsObject()) {
    const auto id = state_.Unwrap(value.As<Object>());
    auto it = state_.wrappers.find(id);
    if (it != state_.wrappers.end()) brand = it->second->brand;
  }
  Local<String> name = brand < state_.view.count
      ? state_.Text(state_.view.interfaces[brand].name)
      : StringOf(vm, value->IsFunction() ? "Function" : value->IsSymbol() ? "Symbol" : "Object");
  Local<String> quoted;
  if (!JSON::Stringify(ctx_, name).ToLocal(&quoted)) throw std::runtime_error("Invalid brand");
  return "[\"r\"," + std::to_string(i) + "," + Utf8(vm, quoted) + "]";
}

ValueRef OverrideFrame::Decode(ValueRef input) {
  if (!input->IsArray()) throw std::invalid_argument("Expected tagged value");
  auto row = input.As<Array>();
  const auto tag = Utf8(state_.vm, At(ctx_, row, 0));
  if (tag == "u") return Undefined(state_.vm);
  auto value = At(ctx_, row, 1);
  if (tag == "v") return value;
  if (tag == "r") return refs_.at(Index(value));
  if (tag == "n" && value->IsString()) {
    Local<Number> number;
    if (value->ToNumber(ctx_).ToLocal(&number)) return number;
  }
  if (tag == "b" && value->IsString()) {
    const auto text = Utf8(state_.vm, value);
    std::string_view hex(text);
    const bool negative = hex.starts_with('-');
    if (negative) hex.remove_prefix(1);
    if (hex.empty()) throw std::invalid_argument("Empty BigInt");
    std::vector<std::uint64_t> words;
    words.reserve((hex.size() + 15) / 16);
    while (!hex.empty()) {
      auto digits = hex.substr(hex.size() > 16 ? hex.size() - 16 : 0);
      const auto end = digits.data() + digits.size();
      auto parsed = std::from_chars(digits.data(), end, words.emplace_back(), 16);
      if (parsed.ec != std::errc{} || parsed.ptr != end) throw std::invalid_argument("Invalid BigInt");
      hex.remove_suffix(digits.size());
    }
    Local<BigInt> integer;
    if (BigInt::NewFromWords(ctx_, negative, static_cast<int>(words.size()), words.data()).ToLocal(&integer))
      return integer;
  }
  throw std::invalid_argument("Invalid override value");
}

ValueRef OverrideFrame::Execute(Local<Array> request) {
  auto at = [&](uint32_t i) { return At(ctx_, request, i); };
  const auto op = Utf8(state_.vm, at(0));
  if (op == "original") {
    if (info_.IsConstructCall()) throw std::invalid_argument("Constructor already initialized");
    state_.Invoke(slot_, info_);
    auto value = info_.GetReturnValue().Get();
    info_.GetReturnValue().SetUndefined();
    return value;
  }
  if (op == "factory") {
    auto name = Utf8(state_.vm, at(1));
    if (name.find(char(0)) != std::string::npos || !at(2)->IsString())
      throw std::invalid_argument("Invalid class");
    Id brand = absent;
    bool lossless = false;
    Local<BigInt> ref;
    if (!at(2)->ToBigInt(ctx_).ToLocal(&ref)) return {};
    auto existing = ref->Uint64Value(&lossless);
    if (!lossless) throw std::invalid_argument("Invalid identity");
    auto id = bindings_extension_object(state_.session, slot_, state_.RealmId(ctx_),
                                        name.c_str(), existing, &brand);
    if (!id) {
      state_.vm->ThrowException(Exception::TypeError(StringOf(state_.vm,
          "Incompatible return type or missing native factory for " + name)));
      return {};
    }
    if (existing) return state_.Lookup(id);
    return state_.Wrap(ctx_, brand, id);
  }
  if (op == "native_get" || op == "native_set") {
    auto name = Utf8(state_.vm, at(1));
    if (name.find(char(0)) != std::string::npos) throw std::invalid_argument("Invalid member");
    const auto receiver = state_.Unwrap(receiver_);
    auto resolve = [&](uint8_t kind) {
      return bindings_original_slot(state_.session, slot_, receiver, name.c_str(), kind);
    };
    const bool setter = op == "native_set";
    auto slot = resolve(setter ? 1 : 0);
    const bool method = slot == absent && !setter;
    if (method) slot = resolve(2);
    if (slot == absent) {
      state_.vm->ThrowException(Exception::TypeError(StringOf(state_.vm, "No native member: " + name)));
      return {};
    }
    // A private V8 function bypasses overrides for this one call only. Its
    // receiver and arguments still go through the normal native IDL adapter.
    Local<Function> fn;
    if (!Function::New(ctx_, State::Call, Integer::NewFromUnsigned(state_.vm, slot),
                       setter ? 1 : 0, ConstructorBehavior::kThrow).ToLocal(&fn)) return {};
    if (method) return fn;
    ValueRef result, arg;
    if (setter) arg = Decode(at(2));
    if (!fn->Call(ctx_, receiver_, setter ? 1 : 0, setter ? &arg : nullptr).ToLocal(&result)) return {};
    return result;
  }
  auto target = refs_.at(Index(at(1)));
  if (!target->IsObject()) throw std::invalid_argument("Expected object");
  auto object = target.As<Object>();
  ValueRef result;
  if (op == "call" && request->Length() >= 3) {
    if (!object->IsCallable()) {
      state_.vm->ThrowException(Exception::TypeError(StringOf(state_.vm, "Expected a callable")));
      return {};
    }
    ValueRef receiver = Undefined(state_.vm);
    auto base = at(2);
    if (!base->IsNull()) receiver = refs_.at(Index(base));
    std::vector<ValueRef> args;
    args.reserve(request->Length() - 3);
    for (uint32_t i = 3; i < request->Length(); ++i) args.push_back(Decode(at(i)));
    if (!object->CallAsFunction(ctx_, receiver, static_cast<int>(args.size()), args.data())
             .ToLocal(&result)) return {};
    return result;
  }
  auto key = at(2);
  if (!key->IsString()) throw std::invalid_argument("Expected property name");
  if (op == "get") {
    if (!object->Get(ctx_, key).ToLocal(&result)) return {};
    return result;
  }
  if (op == "set") {
    if (!object->Set(ctx_, key, Decode(at(3))).FromMaybe(false)) return {};
    return Undefined(state_.vm);
  }
  throw std::invalid_argument("Unknown override operation");
}

int OverrideFrame::Access(void* frame, const char* data, size_t size, Sink sink, void* out) noexcept try {
  auto& self = *static_cast<OverrideFrame*>(frame);
  auto& state = self.state_;
  if (state.vm->IsExecutionTerminating() || state.FindContext(state.RealmId(self.ctx_)) != self.ctx_)
    return 1;
  TryCatch caught(state.vm);
  auto request = Parse(state.vm, self.ctx_, data, size);
  if (!request->IsArray()) return 1;
  auto value = self.Execute(request.As<Array>());
  if (caught.HasTerminated()) {
    caught.ReThrow();
    return 1;
  }
  if (state.vm->IsExecutionTerminating()) return 1;
  std::string reply;
  if (caught.HasCaught()) {
    reply = "[\"x\"," + std::to_string(self.Reference(caught.Exception())) + "]";
  } else {
    if (value.IsEmpty()) return 1;
    reply = self.Encode(value);
    if (value->IsObject() && Utf8(state.vm, At(self.ctx_, request.As<Array>(), 0)) == "factory") {
      const auto id = state.Unwrap(value.As<Object>());
      reply = "[" + std::to_string(id) + "," + reply + "]";
    }
  }
  sink(out, reply.data(), reply.size());
  return 0;
} catch (...) { return 1; }

MaybeLocal<Value> OverrideFrame::Run(const State::Override& entry, bool& failed) {
  const auto id = entry.flags & State::Override::Static ? 0 :
      bindings_extension_id(state_.session, state_.RealmId(ctx_), state_.Unwrap(receiver_));
  if (!id && !(entry.flags & State::Override::Static)) throw std::runtime_error("Inactive receiver");
  std::string input = "[" + std::to_string(id) + ",";
  input += Encode(receiver_);
  input += "," + Encode(ctx_->Global());
  for (int i = 0; i < info_.Length(); ++i) input += "," + Encode(info_[i]);
  input += "]";
  OverrideReply buffer;
  failed = entry.callback(entry.data, input.data(), input.size(), OverrideReply::Write,
      &buffer, Access, this) != 0;
  if (buffer.failed) throw std::bad_alloc();
  const auto& reply = buffer.data;
  if (state_.vm->IsExecutionTerminating()) return {};
  if (failed) return Exception::Error(StringOf(state_.vm, reply));
  if (state_.FindContext(state_.RealmId(ctx_)) != ctx_) throw std::runtime_error("Expired Realm");
  auto result = Parse(state_.vm, ctx_, reply.data(), reply.size());
  if (result->IsArray()) {
    auto row = result.As<Array>();
    if (Utf8(state_.vm, At(ctx_, row, 0)) == "x") {
      failed = true;
      return refs_.at(Index(At(ctx_, row, 1)));
    }
  }
  return Decode(result);
}
}  // namespace pyv8c::bridge
