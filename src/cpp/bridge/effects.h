#pragma once
#include <cstdint>
#include <string_view>
#include <v8.h>

namespace pyv8c::bridge {
struct State;
struct Effect;
std::uint64_t GlobalId(State&, v8::Local<v8::Context>);
void CancelLoad(v8::Local<v8::Context>) noexcept;
void ResetDelivery(v8::Local<v8::Context>) noexcept;
void RetireRealm(v8::Local<v8::Context>) noexcept;
bool DispatchLifecycle(v8::Local<v8::Context>, bool window, const char* name, bool bubbles, bool top_level);
bool DispatchTrusted(State&, std::uint64_t target, const char* name, bool top_level);
bool DispatchTrustedBubbles(State&, std::uint64_t target, const char* name, bool bubbles, bool top_level);
bool DispatchNativeEvent(State&, std::uint64_t target, v8::Local<v8::Object> event,
                         bool top_level, bool* accepted_out = nullptr);
void ReportRawError(State&, v8::Local<v8::Context>, v8::Local<v8::Value> thrown,
                    const std::uint16_t* message, std::size_t message_len,
                    const std::uint16_t* filename, std::size_t filename_len,
                    std::uint32_t lineno, std::uint32_t colno, bool top_level = true);
void ReportUncaughtValue(State&, v8::Local<v8::Context>, v8::Local<v8::Value> thrown,
                         v8::Local<v8::Message> msg, std::string_view fallback_url,
                         bool top_level = true);
void ReportUncaughtError(State&, v8::Local<v8::Context>, v8::TryCatch&,
                         std::string_view fallback_url, bool top_level = true);
bool StorePendingResolver(State&, v8::Local<v8::Context>, std::uint64_t ticket,
                          v8::Local<v8::Promise::Resolver>);
v8::Local<v8::Promise::Resolver> TakePendingResolver(State&, v8::Local<v8::Context>,
                                                     std::uint64_t ticket);
bool RetainRelated(State&, v8::Local<v8::Object> owner, std::uint64_t id);
v8::Local<v8::Value> RetainedValue(State&, std::uint64_t id);
bool DeliverDeadline(State&, std::uint64_t id);
bool DeliverEffect(State&, std::uint64_t id);
void OnPromiseReject(v8::PromiseRejectMessage);
void OnMicrotasksCompleted(v8::Isolate*, void*);
bool DeliverRejection(State&, v8::Local<v8::Context>, std::uint64_t id, bool handled);
bool RunCommands(State&, const Effect&, bool top_level);
void ExecuteEffect(State&, std::uint32_t slot, const v8::FunctionCallbackInfo<v8::Value>&);
void ExecuteRegister(State&, std::uint32_t slot, const v8::FunctionCallbackInfo<v8::Value>&);
}  // namespace pyv8c::bridge
