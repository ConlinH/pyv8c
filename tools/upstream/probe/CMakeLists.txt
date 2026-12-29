cmake_minimum_required(VERSION 3.22)
project(V8CacheProbe LANGUAGES CXX)
set(CMAKE_MSVC_RUNTIME_LIBRARY MultiThreaded)
get_filename_component(src "${CMAKE_CURRENT_SOURCE_DIR}/../../../src" ABSOLUTE)
include("${src}/cmake/v8.cmake")

# Link the real Realm test into a shared library so a non-PIC cache fails here.
add_library(probe SHARED
  "${src}/cpp/embedder/platform.cpp"
  "${src}/cpp/runtime/realm.cpp"
  "${src}/cpp/runtime/scripts.cpp"
  "${src}/tests/realm.cpp")
set_source_files_properties("${src}/tests/realm.cpp" PROPERTIES COMPILE_DEFINITIONS main=run_probe)
target_include_directories(probe PRIVATE "${src}/cpp")
target_link_libraries(probe PRIVATE v8_sdk)
if(WIN32)
  set_target_properties(probe PROPERTIES WINDOWS_EXPORT_ALL_SYMBOLS ON)
elseif(NOT APPLE)
  target_link_options(probe PRIVATE -Wl,-z,defs)
endif()
file(WRITE "${CMAKE_CURRENT_BINARY_DIR}/main.cpp"
  "int run_probe(int, char**);\nint main(int n, char** args) { return run_probe(n, args); }\n")
add_executable(check_sdk "${CMAKE_CURRENT_BINARY_DIR}/main.cpp")
target_link_libraries(check_sdk PRIVATE probe)
enable_testing()
add_test(NAME realm COMMAND check_sdk "${V8_ICU}")
set_tests_properties(realm PROPERTIES TIMEOUT 20)
