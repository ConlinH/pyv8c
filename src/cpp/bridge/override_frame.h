#pragma once
#include "bridge/state.h"

namespace pyv8c::bridge {
// A sink runs inside a Rust extern call. Report allocation failure only
// after the foreign stack has unwound.
struct OverrideReply {
  std::string data;
  bool failed = false;
  static void Write(void* out, const char* bytes, size_t count) noexcept {
    auto& reply = *static_cast<OverrideReply*>(out);
    try { reply.data.assign(bytes, count); }
    catch (...) { reply.failed = true; }
  }
};

// Values live in the outer V8 handle scope. Only indices go to the host.
// No handle or pointer into this table may survive the synchronous call.
class OverrideFrame {
 public:
  OverrideFrame(State& state, Id slot, const Info& info, v8::Local<v8::Context> ctx,
                v8::Local<v8::Object> receiver)
      : state_(state), slot_(slot), info_(info), ctx_(ctx), receiver_(receiver) {}
  v8::MaybeLocal<v8::Value> Run(const State::Override&, bool& failed);

 private:
  State& state_;
  Id slot_;
  const Info& info_;
  v8::Local<v8::Context> ctx_;
  v8::Local<v8::Object> receiver_;
  std::vector<v8::Local<v8::Value>> refs_;
  v8::Local<v8::Map> index_;
  size_t Reference(v8::Local<v8::Value>);
  std::string Encode(v8::Local<v8::Value>);
  v8::Local<v8::Value> Decode(v8::Local<v8::Value>);
  v8::Local<v8::Value> Execute(v8::Local<v8::Array>);
  static int Access(void*, const char*, std::size_t, Sink, void*) noexcept;
};
}  // namespace pyv8c::bridge
