find_program(CARGO cargo REQUIRED)
if(CMAKE_SYSTEM_NAME STREQUAL "Linux")
  find_program(LLVM_AR NAMES llvm-ar ar REQUIRED)
  find_program(LLVM_OBJCOPY NAMES llvm-objcopy objcopy REQUIRED)
else()
  find_program(LLVM_AR llvm-ar HINTS "${V8_ROOT}/third_party/llvm-build/Release+Asserts/bin" REQUIRED)
  find_program(LLVM_OBJCOPY llvm-objcopy HINTS "${V8_ROOT}/third_party/llvm-build/Release+Asserts/bin" REQUIRED)
endif()
set(rust_target "${CMAKE_CURRENT_BINARY_DIR}/rust")
if(WIN32)
  set(rust_triple "x86_64-pc-windows-msvc")
  set(rust_env "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS=-Ctarget-feature=+crt-static")
  set(rust_input "${rust_target}/${rust_triple}/release/pyv8c_bindings.lib")
  set(rust_lib "${CMAKE_CURRENT_BINARY_DIR}/bindings.lib")
  set(rust_macho OFF)
elseif(APPLE)
  if(CMAKE_SYSTEM_PROCESSOR MATCHES "^(arm64|aarch64)$")
    set(rust_triple "aarch64-apple-darwin")
  else()
    set(rust_triple "x86_64-apple-darwin")
  endif()
  set(rust_env "MACOSX_DEPLOYMENT_TARGET=${CMAKE_OSX_DEPLOYMENT_TARGET}")
  set(rust_input "${rust_target}/${rust_triple}/release/libpyv8c_bindings.a")
  set(rust_lib "${CMAKE_CURRENT_BINARY_DIR}/libbindings.a")
  set(rust_macho ON)
elseif(CMAKE_SYSTEM_NAME STREQUAL "Linux")
  set(rust_triple "x86_64-unknown-linux-gnu")
  set(rust_input "${rust_target}/${rust_triple}/release/libpyv8c_bindings.a")
  set(rust_lib "${CMAKE_CURRENT_BINARY_DIR}/libbindings.a")
  set(rust_macho OFF)
else()
  message(FATAL_ERROR "Unsupported platform for bindings archive")
endif()
file(GLOB_RECURSE rust_inputs CONFIGURE_DEPENDS
  abi/*.rs rust/idl/*.rs rust/web/*.rs rust/web-macros/*.rs rust/bindings/*.rs rust/*/Cargo.toml)
add_custom_command(OUTPUT "${rust_lib}"
  COMMAND "${CMAKE_COMMAND}" -E env ${rust_env}
    "${CARGO}" build --locked --offline --target "${rust_triple}" -p pyv8c-bindings
    --release --target-dir "${rust_target}" --manifest-path "${CMAKE_CURRENT_SOURCE_DIR}/../Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" "-DINPUT=${rust_input}"
    "-DOUTPUT=${rust_lib}" "-DAR=${LLVM_AR}" "-DOBJCOPY=${LLVM_OBJCOPY}" "-DMACHO=${rust_macho}"
    -P "${CMAKE_CURRENT_SOURCE_DIR}/../tools/isolate_std.cmake"
  DEPENDS ${rust_inputs} ../Cargo.lock ../Cargo.toml ../rust-toolchain.toml ../tools/isolate_std.cmake
    ../envs/145.0.7632.162.json ../envs/154.0.8030.0.json
  WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}" VERBATIM)
add_custom_target(bindings_archive DEPENDS "${rust_lib}")
add_library(pyv8c_bindings STATIC cpp/bridge/bindings.cpp cpp/bridge/installer.cpp cpp/bridge/trace.cpp
  cpp/bridge/indexed.cpp cpp/bridge/access.cpp cpp/bridge/links.cpp cpp/bridge/realms.cpp
  cpp/bridge/data.cpp cpp/bridge/data_inputs.cpp cpp/bridge/clone.cpp cpp/bridge/script_ops.cpp
  cpp/bridge/effects.cpp cpp/bridge/modules.cpp cpp/bridge/reactions.cpp cpp/bridge/observers.cpp cpp/bridge/tasks.cpp cpp/bridge/overrides.cpp cpp/bridge/override_frame.cpp cpp/bridge/collections.cpp cpp/bridge/service.cpp)
add_dependencies(pyv8c_bindings bindings_archive)
target_include_directories(pyv8c_bindings PRIVATE abi)
target_link_libraries(pyv8c_bindings PUBLIC "${rust_lib}" pyv8c_v8)
