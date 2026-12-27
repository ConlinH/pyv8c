#include "runtime/realm.h"
#include <iostream>
#include <stdexcept>

namespace {
// Test-only global. The engine takes its real template from the IDL installer.
pyv8c::Realm::Installation TestContext(v8::Isolate* vm, v8::MicrotaskQueue* queue) {
  auto global = v8::FunctionTemplate::New(vm);
  auto name = v8::String::NewFromUtf8Literal(vm, "Window");
  global->SetClassName(name);
  global->PrototypeTemplate()->Set(v8::Symbol::GetToStringTag(vm), name,
      static_cast<v8::PropertyAttribute>(v8::ReadOnly | v8::DontEnum));
  auto context = v8::Context::New(vm, nullptr, global->InstanceTemplate(), {}, {}, queue);
  if (context.IsEmpty()) return {};
  v8::Context::Scope scope(context);
  if (!context->Global()->DefineOwnProperty(context, v8::String::NewFromUtf8Literal(vm, "window"),
          context->Global(), static_cast<v8::PropertyAttribute>(v8::ReadOnly | v8::DontDelete))
          .FromMaybe(false)) return {};
  return {context};
}
void Expect(pyv8c::Realm& realm, std::string_view source, std::string_view expected) {
  const auto result = realm.Evaluate(source);
  if (result.status != pyv8c::Result::Ok || result.text != expected)
    throw std::runtime_error(std::string(source) + " -> " + result.text);
}
}  // namespace

int main(int argc, char** argv) {
  if (argc != 2) return 2;
  try {
    pyv8c::Platform platform(argv[1]);
    pyv8c::Engine engine(platform.Acquire());
    pyv8c::Agent agent(engine);
    pyv8c::Realm first(agent, TestContext), second(agent, TestContext);
    Expect(first, "1 + 1", "2");
    Expect(first, "window", "[object Window]");
    Expect(second, "window === globalThis && this === window", "true");
    Expect(first, "window.count = 1; Promise.resolve().then(() => count++); count", "1");
    Expect(second, "typeof count", "undefined");
    Expect(first, "count", "2");
    if (first.Evaluate("throw new TypeError('failed')").status != pyv8c::Result::Exception)
      throw std::runtime_error("Expected exception");
    Expect(first, "count", "2");
    // Reusing compiled code must still instantiate declarations, run side
    // effects and finish each top-level microtask checkpoint.
    for (int i = 0; i < 4; ++i) {
      Expect(first, "window.count++; Promise.resolve().then(() => count++); count",
             std::to_string(3 + i * 2));
    }
    Expect(second, "typeof count", "undefined");
    Expect(first, "let cachedLexical = 1; cachedLexical", "1");
    if (first.Evaluate("let cachedLexical = 1; cachedLexical").status != pyv8c::Result::Exception)
      throw std::runtime_error("Cached script bypassed lexical redeclaration");
    for (const auto* filename : {"first.js", "second.js", "first.js"}) {
      const auto result = first.Evaluate(
          "try { throw new Error('location'); } catch (e) { e.stack; }", filename);
      if (result.status != pyv8c::Result::Ok || result.text.find(filename) == std::string::npos)
        throw std::runtime_error("Cached script lost its origin");
    }
    Expect(first, "'a\\0b'", std::string("a\0b", 3));
    Expect(first, "'\\ud800'", "\xef\xbf\xbd");
    Expect(first, "'\\u6c49\\ud83d\\ude00'", "\xe6\xb1\x89\xf0\x9f\x98\x80");
    Expect(first, "'x'.repeat(1048576)", std::string(1048576, 'x'));
    for (int i = 0; i < 80; ++i) Expect(first, std::to_string(i), std::to_string(i));
    Expect(first, "count", "10");
    auto expect_mode = [&](std::string_view source, pyv8c::EvalMode mode,
                           pyv8c::Result::Status status, std::string_view expected = {}) {
      const auto result = first.Evaluate(source, {}, mode);
      if (result.status != status || (!expected.empty() && result.text != expected))
        throw std::runtime_error(std::string(source) + " -> " + result.text);
    };
    expect_mode("globalThis.Boolean = () => false; globalThis.JSON = null; true",
                pyv8c::EvalMode::Boolean, pyv8c::Result::Ok, "1");
    for (const auto* falsy : {"false", "0", "-0", "''", "null", "undefined", "NaN"})
      expect_mode(falsy, pyv8c::EvalMode::Boolean, pyv8c::Result::Ok, "0");
    for (const auto* truthy : {"'false'", "1", "({})", "({toString(){throw 1}})"})
      expect_mode(truthy, pyv8c::EvalMode::Boolean, pyv8c::Result::Ok, "1");
    expect_mode("null", pyv8c::EvalMode::Json, pyv8c::Result::Ok, "null");
    expect_mode("false", pyv8c::EvalMode::Json, pyv8c::Result::Ok, "false");
    expect_mode("'undefined'", pyv8c::EvalMode::Json, pyv8c::Result::Ok, "\"undefined\"");
    expect_mode("globalThis.evalCount = 0; const v = (++evalCount, {n: 1, s: 'ok', u: undefined}); v",
                pyv8c::EvalMode::Json, pyv8c::Result::Ok, R"({"n":1,"s":"ok"})");
    Expect(first, "evalCount", "1");
    for (const auto* bad : {"undefined", "() => 1", "Symbol('x')",
                            "({toJSON(){return undefined}})",
                            "({toJSON(){return () => 1}})",
                            "(() => { const a = {}; a.self = a; return a; })()", "1n"})
      expect_mode(bad, pyv8c::EvalMode::Json, pyv8c::Result::Exception);
    return 0;
  } catch (const std::exception& error) {
    std::cerr << error.what() << '\n';
    return 1;
  }
}
