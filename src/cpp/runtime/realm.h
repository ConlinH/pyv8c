#pragma once

#include "embedder/platform.h"
#include <cstdint>
#include <functional>
#include <string>
#include <string_view>

namespace pyv8c {
class ScriptCache;
class Engine final {
 public:
  explicit Engine(std::shared_ptr<v8::Platform> platform);
  ~Engine();
  Engine(const Engine&) = delete;
  Engine& operator=(const Engine&) = delete;
  [[nodiscard]] v8::Isolate* isolate() const;

 private:
  std::thread::id owner_ = std::this_thread::get_id();
  std::shared_ptr<v8::Platform> platform_;
  std::unique_ptr<v8::ArrayBuffer::Allocator> allocator_;
  v8::Isolate* isolate_;
};

// The caller shares one agent between synchronously connected realms.
class Agent final {
 public:
  explicit Agent(Engine& engine);
  ~Agent();
  Agent(const Agent&) = delete;
  Agent& operator=(const Agent&) = delete;
  [[nodiscard]] v8::MicrotaskQueue* queue() const;
  [[nodiscard]] v8::Isolate* isolate() const { return engine_.isolate(); }

 private:
  struct Storage;
  Engine& engine_;
  std::unique_ptr<Storage> storage_;
};

enum class EvalMode : std::uint8_t { Discard = 0, String = 1, Boolean = 2, Json = 3, WorkerEntry = 4 };

struct Result {
  enum Status { Ok, Exception, Terminated } status;
  std::string text;
};

// Compile and run in the current Context. The entry boundary owns the
// checkpoint; nested invocations must leave the outer JS stack intact.
Result RunScript(v8::Local<v8::Context>, std::string_view source, std::string_view filename,
                 EvalMode mode, ScriptCache* cache = nullptr);

class Realm final {
 public:
  // The installer runs under an isolate and handle scope, on the owner thread.
  struct Installation {
    v8::Local<v8::Context> context;
    std::uint32_t id = 0;
    void (*retire)(v8::Local<v8::Context>) noexcept = nullptr;
  };
  using Installer = std::function<Installation(v8::Isolate*, v8::MicrotaskQueue*)>;
  Realm(Agent& agent, const Installer& install);
  ~Realm();
  Realm(const Realm&) = delete;
  Realm& operator=(const Realm&) = delete;
  [[nodiscard]] std::uint32_t id() const { return id_; }
  [[nodiscard]] v8::Local<v8::Context> context() const;
  [[nodiscard]] Result Evaluate(std::string_view source, std::string_view filename = {},
                                EvalMode mode = EvalMode::String);
  [[nodiscard]] Result Execute(std::string_view source, std::string_view filename = {});

 private:
  Result Run(std::string_view source, std::string_view filename, EvalMode mode);
  Agent& agent_;
  v8::Global<v8::Context> context_;
  std::unique_ptr<ScriptCache> scripts_;
  std::uint32_t id_;
  decltype(Installation::retire) retire_;
};
}  // namespace pyv8c
