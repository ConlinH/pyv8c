#include "bridge/clone.h"
#include "bridge/data.h"
#include "bridge/effects.h"
#include <data.h>
#include <algorithm>
#include <string_view>
#include <utility>
#include <cstring>
#include <limits>
#include <optional>

namespace pyv8c::bridge {
namespace {
using namespace v8;

// Only V8 can inspect identity and backing stores. The Rust policy selects
// the permitted phase and exception; no borrow is held while JS executes.
bool Step(State& state, CloneStage stage, Id facts = 0, std::string_view reason = {}) {
  auto* vm = state.vm;
  if (vm->IsExecutionTerminating()) return false;
  DataResult result;
  if (!bindings_clone_step(state.session, stage, facts, reason.data(), reason.size(), &result)) {
    vm->ThrowException(Exception::Error(String::NewFromUtf8Literal(vm, "Clone policy failed")));
    return false;
  }
  if (result.kind == DataReply::Undefined) return true;
  if (result.kind == DataReply::Throw) {
    auto error = state.Wrap(vm->GetCurrentContext(), result.brand, result.handle);
    if (!error.IsEmpty()) vm->ThrowException(error);
  } else {
    Local<String> message;
    if (String::NewFromUtf8(vm, static_cast<const char*>(result.data), NewStringType::kNormal,
                            static_cast<int>(result.size)).ToLocal(&message))
      vm->ThrowException(Exception::TypeError(message));
  }
  return false;
}

Id BufferFacts(const LocalVector<ArrayBuffer>& buffers) {
  Id facts = 0;
  for (auto buffer : buffers) {
    if (buffer->WasDetached()) facts |= TransferFact::Detached;
    if (!buffer->IsDetachable() || buffer->IsImmutable()) facts |= TransferFact::NotDetachable;
  }
  return facts;
}

bool Prepare(State& state, const LocalVector<Value>& transfer, LocalVector<ArrayBuffer>& buffers) {
  auto ctx = state.vm->GetCurrentContext();
  auto seen = Set::New(state.vm);
  Id facts = 0;
  buffers.reserve(transfer.size());
  for (auto item : transfer) {
    if (seen->Add(ctx, item).IsEmpty()) return false;
    if (item->IsArrayBuffer()) buffers.push_back(item.As<ArrayBuffer>());
    else if (item->IsObject()) {
      const auto handle = state.Unwrap(item.As<Object>());
      if (handle && bindings_transferable(state.session, handle)) continue;
      facts |= TransferFact::Other;
    } else facts |= TransferFact::Other;
  }
  if (seen->Size() != transfer.size()) facts |= TransferFact::Duplicate;
  return Step(state, CloneStage::Prepare, facts | BufferFacts(buffers));
}

// The two V8 delegates and the native snapshots belong to this call only.
// Nested structuredClone calls from getters have independent transfer lists.
class Message final : public ValueSerializer::Delegate, public ValueDeserializer::Delegate {
 public:
  explicit Message(State& state, bool allow_host = true)
      : state_(state), writer_(state.vm, this), allow_host_(allow_host) {}
  ~Message() override {
    for (auto object : objects_)
      if (object.handle) bindings_release(state_.session, object.handle);
    if (port_commit_.empty() && owns_ports_) {
      for (auto object : port_targets_)
        if (object.handle) bindings_release(state_.session, object.handle);
    } else {
      for (auto object : port_commit_)
        if (object.handle && state_.Lookup(object.handle).IsEmpty())
          bindings_release(state_.session, object.handle);
    }
  }

  MaybeLocal<Value> Copy(Local<Context> ctx, Local<Value> source, const LocalVector<ArrayBuffer>& buffers) {
    auto bytes = Encode(ctx, source, buffers, false);
    if (!bytes) return {};
    return Decode(ctx, *bytes, objects_, port_commit_);
  }

  std::optional<std::vector<std::uint8_t>> Encode(Local<Context> ctx, Local<Value> source,
      const LocalVector<ArrayBuffer>& buffers, bool cross_owner) {
    cross_owner_ = cross_owner;
    for (Id i = 0; i < buffers.size(); ++i) writer_.TransferArrayBuffer(i, buffers[i]);
    writer_.WriteHeader();
    if (!writer_.WriteValue(ctx, source).FromMaybe(false)) return {};
    if (!buffers.empty() && !Step(state_, CloneStage::Serialized, BufferFacts(buffers))) return {};
    auto [raw, size] = writer_.Release();
    auto free = [this](std::uint8_t* bytes) { FreeBufferMemory(bytes); };
    std::unique_ptr<std::uint8_t, decltype(free)> payload(raw, free);
    std::vector<std::uint8_t> out;
    constexpr std::uint32_t magic = 0x31433850;  // P8C1
    Append(out, magic); Append(out, static_cast<std::uint64_t>(size));
    Append(out, static_cast<std::uint32_t>(buffers.size()));
    for (auto buffer : buffers) {
      auto store = buffer->GetBackingStore();
      const auto length = buffer->ByteLength();
      const auto resizable = buffer->IsResizableByUserJavaScript();
      const auto maximum = resizable ? buffer->MaxByteLength() : length;
      Append(out, static_cast<std::uint64_t>(length));
      Append(out, static_cast<std::uint64_t>(maximum));
      Append(out, static_cast<std::uint32_t>(resizable));
      if (length) {
        if (!store || !store->Data()) { Step(state_, CloneStage::Failed, 0, "Detached ArrayBuffer"); return {}; }
        auto* begin = static_cast<const std::uint8_t*>(store->Data());
        out.insert(out.end(), begin, begin + length);
      }
    }
    if (size) out.insert(out.end(), raw, raw + size);
    return out;
  }

  MaybeLocal<Value> Decode(Local<Context> ctx, std::span<const std::uint8_t> input,
      std::span<const DataObject> objects, std::span<const DataObject> ports, bool own_ports = true) {
    std::size_t cursor = 0;
    std::uint32_t magic, count;
    std::uint64_t payload_size;
    if (!Read(input, cursor, magic) || magic != 0x31433850 || !Read(input, cursor, payload_size) ||
        !Read(input, cursor, count) ||
        count > (input.size() - cursor) / (sizeof(std::uint64_t) * 2 + sizeof(std::uint32_t))) {
      Step(state_, CloneStage::Failed, 0, "Invalid structured clone packet"); return {};
    }
    LocalVector<ArrayBuffer> buffers(state_.vm);
    buffers.reserve(count);
    for (Id i = 0; i < count; ++i) {
      std::uint64_t length, maximum; std::uint32_t resizable;
      if (!Read(input,cursor,length) || !Read(input,cursor,maximum) || !Read(input,cursor,resizable) ||
          length > input.size()-cursor || maximum < length || maximum > ArrayBuffer::kMaxByteLength ||
          resizable > 1 || (!resizable && maximum != length)) {
        Step(state_, CloneStage::Failed, 0, "Invalid transferred ArrayBuffer"); return {};
      }
      std::unique_ptr<BackingStore> store;
      if (resizable) store = ArrayBuffer::NewResizableBackingStore(static_cast<size_t>(length), static_cast<size_t>(maximum));
      else store = ArrayBuffer::NewBackingStore(state_.vm, static_cast<size_t>(length));
      if (!store) { Step(state_, CloneStage::Failed, 0, "Could not allocate transferred ArrayBuffer"); return {}; }
      if (length) std::memcpy(store->Data(), input.data()+cursor, static_cast<size_t>(length));
      cursor += static_cast<size_t>(length);
      buffers.push_back(ArrayBuffer::New(state_.vm, std::shared_ptr<BackingStore>(std::move(store))));
    }
    if (payload_size != input.size()-cursor) { Step(state_, CloneStage::Failed, 0, "Invalid structured clone payload size"); return {}; }
    ValueDeserializer reader(state_.vm, input.data()+cursor, static_cast<size_t>(payload_size), this);
    if (!reader.ReadHeader(ctx).FromMaybe(false)) return {};
    for (Id i=0;i<buffers.size();++i) reader.TransferArrayBuffer(i,buffers[i]);
    if (objects.data() != objects_.data()) objects_.assign(objects.begin(),objects.end());
    if (ports.data() != port_targets_.data()) port_targets_.assign(ports.begin(),ports.end());
    owns_ports_ = own_ports;
    reader_ = &reader;
    auto value = reader.ReadValue(ctx);
    reader_ = nullptr;
    return value;
  }

  void Ports(std::vector<std::uint64_t> handles, std::vector<DataObject> targets) {
    port_sources_ = std::move(handles); port_targets_ = targets; port_commit_ = std::move(targets);
  }
  std::vector<DataObject>& Objects() { return objects_; }
  std::vector<DataObject>& PortTargets() { return port_commit_; }
  void CommitPorts() {
    for (auto& port : port_commit_) {
      if (port.handle && state_.Lookup(port.handle).IsEmpty()) bindings_release(state_.session, port.handle);
      port.handle = 0;
    }
  }

 private:
  void ThrowDataCloneError(Local<String> message) override {
    String::Utf8Value reason(state_.vm, message);
    Step(state_, CloneStage::Failed, 0, *reason ? std::string_view(*reason, reason.length())
                                               : std::string_view{});
  }

  Maybe<bool> WriteHostObject(Isolate*, Local<Object> source) override {
    if (!allow_host_) {
      Step(state_, CloneStage::Failed, 0, "Native object could not be cloned");
      return Nothing<bool>();
    }
    const auto handle = state_.Unwrap(source);
    auto port = std::find(port_sources_.begin(), port_sources_.end(), handle);
    if (port != port_sources_.end()) {
      writer_.WriteUint32(0x80000000u | static_cast<Id>(port-port_sources_.begin()));
      return Just(true);
    }
    // Rust decides which brands can be cloned. Acquire a snapshot here, not
    // after subsequent getters have run or the original wrapper has died.
    objects_.emplace_back();
    if (!bindings_clone_object(state_.session, state_.Unwrap(source), &objects_.back())) {
      Step(state_, CloneStage::Failed, 0, "Native object could not be cloned");
      return Nothing<bool>();
    }
    writer_.WriteUint32(static_cast<Id>(objects_.size() - 1));
    return Just(true);
  }

  MaybeLocal<Object> ReadHostObject(Isolate* vm) override {
    Id index;
    if (!reader_->ReadUint32(&index)) {
      Step(state_, CloneStage::Failed, 0, "Invalid native object reference"); return {};
    }
    if (index & 0x80000000u) {
      index &= 0x7fffffffu;
      if (index >= port_targets_.size() || !port_targets_[index].handle) {
        Step(state_, CloneStage::Failed, 0, "Invalid transferred port reference"); return {};
      }
      auto& port = port_targets_[index];
      auto result = state_.Wrap(state_.vm->GetCurrentContext(), port.brand, port.handle);
      port.handle = 0;
      return result;
    }
    if (index >= objects_.size() || !objects_[index].handle) {
      Step(state_, CloneStage::Failed, 0, "Invalid native object reference");
      return {};
    }
    auto& object = objects_[index];
    return state_.Wrap(vm->GetCurrentContext(), object.brand, std::exchange(object.handle, 0));
  }

  Maybe<Id> GetSharedArrayBufferId(Isolate*, Local<SharedArrayBuffer>) override {
    Step(state_, CloneStage::Shared);
    return Nothing<Id>();
  }

  Maybe<Id> GetWasmModuleTransferId(Isolate*, Local<WasmModuleObject> module) override {
    if (!Step(state_, CloneStage::Wasm, cross_owner_ ? TransferFact::CrossOwner : 0)) return Nothing<Id>();
    modules_.push_back(module->GetCompiledModule());
    return Just(static_cast<Id>(modules_.size() - 1));
  }

  MaybeLocal<WasmModuleObject> GetWasmModuleFromId(Isolate* vm, Id index) override {
    if (index >= modules_.size()) return {};
    return WasmModuleObject::FromCompiledModule(vm, modules_[index]);
  }

  State& state_;
  ValueSerializer writer_;
  ValueDeserializer* reader_ = nullptr;
  std::vector<DataObject> objects_;
  std::vector<std::uint64_t> port_sources_;
  std::vector<DataObject> port_targets_;
  std::vector<DataObject> port_commit_;
  std::vector<CompiledWasmModule> modules_;
  bool cross_owner_ = false;
  bool owns_ports_ = true;
  bool allow_host_ = true;

  template<class T> static void Append(std::vector<std::uint8_t>& out, T value) {
    for (std::size_t i=0;i<sizeof(T);++i) out.push_back(static_cast<std::uint8_t>(value >> (i*8)));
  }
  template<class T> static bool Read(std::span<const std::uint8_t> in,std::size_t& cursor,T& value) {
    if (cursor > in.size() || sizeof(T)>in.size()-cursor) return false;
    value=0; for(std::size_t i=0;i<sizeof(T);++i) value |= static_cast<T>(in[cursor++]) << (i*8);
    return true;
  }
};
}  // namespace

namespace {
bool ApplyReply(State& state, const DataReply& result) {
  auto* vm = state.vm;
  if (result.kind == DataReply::Undefined) return true;
  if (result.kind == DataReply::Throw) {
    auto error = state.Wrap(vm->GetCurrentContext(), result.brand, result.handle);
    if (!error.IsEmpty()) vm->ThrowException(error);
  } else {
    Local<String> message;
    if (String::NewFromUtf8(vm, static_cast<const char*>(result.data), NewStringType::kNormal,
                            static_cast<int>(result.size)).ToLocal(&message)) {
      if (result.kind == DataReply::TypeError) vm->ThrowException(Exception::TypeError(message));
      else if (result.kind == DataReply::RangeError) vm->ThrowException(Exception::RangeError(message));
      else vm->ThrowException(Exception::Error(message));
    }
  }
  return false;
}

bool Detach(const LocalVector<ArrayBuffer>& buffers) {
  for (auto buffer : buffers) if (!buffer->Detach({}).FromMaybe(false)) return false;
  return true;
}
}  // namespace

void Serialize(State& state, Id slot, Id realm, const Info& info, std::span<const DataArg> args,
               const LocalVector<Value>& transfer) {
  auto* vm = state.vm;
  LocalVector<ArrayBuffer> buffers(vm);
  if (!transfer.empty() && !Prepare(state, transfer, buffers)) return;
  std::vector<std::uint64_t> source_ports;
  for (auto item : transfer) if (!item->IsArrayBuffer()) {
    auto id = state.Unwrap(item.As<Object>());
    if (id) source_ports.push_back(id);
  }

  const bool publish = (state.view.parameters[state.view.slots[slot].first].flags & Parameter::External) != 0;
  Message message(state);
  if (publish) {
    message.Ports(source_ports, {});
    auto bytes = message.Encode(vm->GetCurrentContext(), info[0], buffers, true);
    if (!bytes) return;
    ClonePacket packet{};
    packet.receiver = info.This() == vm->GetCurrentContext()->Global()
        ? GlobalId(state, vm->GetCurrentContext()) : state.Unwrap(info.This());
    packet.slot = slot;
    packet.realm = realm;
    auto incumbent = vm->GetIncumbentContext();
    packet.caller = incumbent.IsEmpty() ? packet.realm : state.RealmId(incumbent);
    packet.args = args.data(); packet.arg_count = args.size();
    packet.ports = source_ports.data(); packet.port_count = source_ports.size();
    packet.objects = message.Objects().data(); packet.object_count = message.Objects().size();
    packet.bytes = bytes->data(); packet.byte_count = bytes->size();
    DataResult result;
    if (!bindings_publish_graph(state.session, &packet, &result)) {
      vm->ThrowException(Exception::Error(String::NewFromUtf8Literal(vm, "Message publication failed")));
      return;
    }
    if (!ApplyReply(state, result)) return;
    if (vm->IsExecutionTerminating() || !Detach(buffers)) return;
    return;
  }

  std::vector<DataObject> targets;
  targets.reserve(source_ports.size());
  for (std::size_t i=0;i<source_ports.size();++i) {
    DataObject target{};
    if (!bindings_reserve_transfer(state.session, state.RealmId(vm->GetCurrentContext()), &target)) {
      for (const auto& reserved : targets)
        if (reserved.handle) bindings_release(state.session, reserved.handle);
      return;
    }
    targets.push_back(target);
  }
  message.Ports(source_ports, targets);
  Local<Value> copy;
  if (!message.Copy(vm->GetCurrentContext(), info[0], buffers).ToLocal(&copy)) return;
  if (!source_ports.empty()) {
    DataResult result;
    if (!bindings_commit_transfer(state.session, state.RealmId(vm->GetCurrentContext()), source_ports.data(),
                                  message.PortTargets().data(), source_ports.size(), &result)) {
      vm->ThrowException(Exception::Error(String::NewFromUtf8Literal(vm, "Port transfer commit failed")));
      return;
    }
    if (!ApplyReply(state, result)) return;
    message.CommitPorts();
  }
  if (vm->IsExecutionTerminating()) return;
  if (!Detach(buffers)) return;
  info.GetReturnValue().Set(copy);
}

MaybeLocal<Value> Deserialize(State& state, Local<Context> ctx, std::span<const std::uint8_t> bytes,
                              std::span<const DataObject> objects, std::span<const DataObject> ports,
                              bool own_ports) {
  Message message(state);
  return message.Decode(ctx, bytes, objects, ports, own_ports);
}

std::optional<std::vector<std::uint8_t>> CloneEncode(State& state, Local<Context> ctx, Local<Value> value) {
  Message message(state, false);
  LocalVector<ArrayBuffer> empty(state.vm);
  return message.Encode(ctx, value, empty, false);
}

MaybeLocal<Value> CloneDecode(State& state, Local<Context> ctx, std::span<const std::uint8_t> bytes) {
  Message message(state, false);
  return message.Decode(ctx, bytes, {}, {});
}

const char* DeliverMessage(State& state, Local<Context> ctx, std::uint64_t target,
                           const Delivery& delivery, bool top_level) {
  struct Finish {
    State& state;
    Local<Context> ctx;
    const Delivery& delivery;
    std::uint64_t target;
    ~Finish() {
      auto release_if_unwrapped = [&](const DataObject& object) {
        if (object.handle && state.Lookup(object.handle).IsEmpty()) bindings_release(state.session, object.handle);
      };
      release_if_unwrapped(delivery.event);
      if (delivery.objects) for (const auto& object : std::span(delivery.objects, delivery.object_count)) release_if_unwrapped(object);
      if (delivery.ports) for (const auto& object : std::span(delivery.ports, delivery.port_count)) release_if_unwrapped(object);
      if ((delivery.flags & Delivery::ReleaseHold) && !state.vm->IsExecutionTerminating()) {
        auto table = ctx->GetEmbedderData(state.TimerKey());
        if (table->IsMap()) {
          table.As<Map>()->Delete(ctx, BigInt::NewFromUnsigned(state.vm, target)).IsNothing();
        }
      }
      bindings_finish_message(state.session, delivery.event.handle);
    }
  } finish{state, ctx, delivery, target};
  if (!delivery.event.handle ||
      (!delivery.bytes && delivery.byte_count) || (!delivery.objects && delivery.object_count) ||
      (!delivery.ports && delivery.port_count)) return "invalid message delivery record";

  LocalVector<Value> values(state.vm);
  values.reserve(delivery.port_count);
  for (const auto& port : std::span(delivery.ports, delivery.port_count)) {
    auto value = state.Wrap(ctx, port.brand, port.handle);
    if (value.IsEmpty()) return "could not wrap transferred MessagePort";
    values.push_back(value);
  }
  auto ports = Array::New(state.vm, values.data(), values.size());
  if (!ports->SetIntegrityLevel(ctx, IntegrityLevel::kFrozen).FromMaybe(false))
    return "could not freeze transferred ports";
  auto event = state.Wrap(ctx, delivery.event.brand, delivery.event.handle);
  if (event.IsEmpty() || event->InternalFieldCount() < 2) return "could not wrap MessageEvent";
  if (delivery.flags & Delivery::Utf8Text) {
    Local<String> str;
    if (delivery.byte_count == 0) {
      str = String::Empty(state.vm);
    } else if (!String::NewFromUtf8(state.vm, reinterpret_cast<const char*>(delivery.bytes),
                                    NewStringType::kNormal, static_cast<int>(delivery.byte_count))
                    .ToLocal(&str)) {
      return "could not decode UTF-8 payload";
    }
    Local<Value> details[]{str, ports};
    event->SetInternalField(1, Array::New(state.vm, details, 2));
  } else if (delivery.flags & Delivery::ArrayBuffer) {
    auto store = ArrayBuffer::NewBackingStore(state.vm, delivery.byte_count);
    if (!store) return "could not allocate ArrayBuffer";
    if (delivery.byte_count) std::memcpy(store->Data(), delivery.bytes, delivery.byte_count);
    auto buf = ArrayBuffer::New(state.vm, std::shared_ptr<BackingStore>(std::move(store)));
    Local<Value> details[]{buf, ports};
    event->SetInternalField(1, Array::New(state.vm, details, 2));
  } else if (delivery.flags & Delivery::NativeObject) {
    if (delivery.object_count != 1) return "invalid native payload count";
    auto obj = state.Wrap(ctx, delivery.objects[0].brand, delivery.objects[0].handle);
    if (obj.IsEmpty()) return "could not wrap native payload";
    Local<Value> details[]{obj, ports};
    event->SetInternalField(1, Array::New(state.vm, details, 2));
  } else if (!(delivery.flags & Delivery::Failed)) {
    Local<Value> data;
    if (!Deserialize(state, ctx, {delivery.bytes, delivery.byte_count},
                     {delivery.objects, delivery.object_count},
                     {delivery.ports, delivery.port_count}, false).ToLocal(&data))
      return "could not deserialize message data";
    Local<Value> details[]{data, ports};
    event->SetInternalField(1, Array::New(state.vm, details, 2));
  } else if (event->InternalFieldCount() > 1) {
    event->SetInternalField(1, Null(state.vm));
  }
  // The Rust event dispatcher marks browser-scheduled message events trusted.
  return DispatchNativeEvent(state, target, event, top_level) ? nullptr : "could not initialize MessageEvent dispatch";
}
}  // namespace pyv8c::bridge
