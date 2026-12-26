find_program(CARGO cargo REQUIRED)
find_program(LLVM_AR llvm-ar REQUIRED)
find_program(LLVM_OBJCOPY llvm-objcopy REQUIRED)
set(rust_target "${CMAKE_CURRENT_BINARY_DIR}/rust")
set(rust_lib "${CMAKE_CURRENT_BINARY_DIR}/bindings.lib")
file(GLOB_RECURSE rust_inputs CONFIGURE_DEPENDS
  abi/*.rs rust/idl/*.rs rust/web/*.rs rust/web-macros/*.rs rust/bindings/*.rs rust/*/Cargo.toml)
add_custom_command(OUTPUT "${rust_lib}"
  COMMAND "${CMAKE_COMMAND}" -E env "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS=-Ctarget-feature=+crt-static"
    "${CARGO}" build --locked --offline --target x86_64-pc-windows-msvc -p pyv8c-bindings
    --release --target-dir "${rust_target}" --manifest-path "${CMAKE_CURRENT_SOURCE_DIR}/../Cargo.toml"
  COMMAND "${CMAKE_COMMAND}" "-DINPUT=${rust_target}/x86_64-pc-windows-msvc/release/pyv8c_bindings.lib"
    "-DOUTPUT=${rust_lib}" "-DAR=${LLVM_AR}" "-DOBJCOPY=${LLVM_OBJCOPY}"
    -P "${CMAKE_CURRENT_SOURCE_DIR}/../tools/isolate_std.cmake"
  DEPENDS ${rust_inputs} ../Cargo.lock ../Cargo.toml ../rust-toolchain.toml ../tools/isolate_std.cmake
    ../envs/145.0.7632.162.json ../envs/154.0.8030.0.json
  WORKING_DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}" VERBATIM)
add_custom_target(bindings_archive DEPENDS "${rust_lib}")
add_library(pyv8c_bindings STATIC cpp/bridge/bindings.cpp cpp/bridge/installer.cpp cpp/bridge/trace.cpp
  cpp/bridge/indexed.cpp cpp/bridge/access.cpp cpp/bridge/links.cpp cpp/bridge/realms.cpp
  cpp/bridge/data.cpp cpp/bridge/data_inputs.cpp cpp/bridge/clone.cpp
  cpp/bridge/effects.cpp cpp/bridge/observers.cpp cpp/bridge/tasks.cpp cpp/bridge/overrides.cpp cpp/bridge/collections.cpp cpp/bridge/service.cpp)
add_dependencies(pyv8c_bindings bindings_archive)
target_include_directories(pyv8c_bindings PRIVATE abi)
target_link_libraries(pyv8c_bindings PUBLIC "${rust_lib}" pyv8c_v8)
