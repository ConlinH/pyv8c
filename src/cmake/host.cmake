add_library(pyv8c_engine SHARED cpp/runtime/host.cpp)
target_include_directories(pyv8c_engine PRIVATE abi)
target_link_libraries(pyv8c_engine PRIVATE pyv8c_bindings)
# The opaque profile lease is implemented directly by Rust, with no V8 entry.
if(WIN32)
  target_link_options(pyv8c_engine PRIVATE /EXPORT:nr_engine_catalog_idl /EXPORT:nr_engine_profile_create /EXPORT:nr_engine_profile_destroy /EXPORT:nr_engine_profile_storage_load /EXPORT:nr_engine_profile_storage_export)
elseif(APPLE)
  target_link_options(pyv8c_engine PRIVATE -Wl,-u,_nr_engine_catalog_idl -Wl,-u,_nr_engine_profile_create -Wl,-u,_nr_engine_profile_destroy -Wl,-u,_nr_engine_profile_storage_load -Wl,-u,_nr_engine_profile_storage_export)
elseif(CMAKE_SYSTEM_NAME STREQUAL "Linux")
  target_link_options(pyv8c_engine PRIVATE -Wl,-z,defs
    -Wl,-u,nr_engine_catalog_idl -Wl,-u,nr_engine_profile_create -Wl,-u,nr_engine_profile_destroy
    -Wl,-u,nr_engine_profile_storage_load -Wl,-u,nr_engine_profile_storage_export)
  set(exports "${CMAKE_CURRENT_SOURCE_DIR}/cmake/engine.map")
  set_property(TARGET pyv8c_engine APPEND PROPERTY LINK_DEPENDS "${exports}")
  target_link_options(pyv8c_engine PRIVATE "-Wl,--version-script=${exports}")
endif()
if(PYV8C_NAVIGATION)
  target_compile_definitions(pyv8c_engine PRIVATE PYV8C_NAVIGATION)
endif()
set_target_properties(pyv8c_engine PROPERTIES
  RUNTIME_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/sdk"
  LIBRARY_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/sdk"
  ARCHIVE_OUTPUT_DIRECTORY "${CMAKE_BINARY_DIR}/sdk"
  BUILD_WITH_INSTALL_NAME_DIR ON INSTALL_NAME_DIR "@rpath")
add_custom_command(TARGET pyv8c_engine POST_BUILD
  COMMAND "${CMAKE_COMMAND}" -E copy_if_different "${V8_ICU}" "$<TARGET_FILE_DIR:pyv8c_engine>/icudtl.dat"
  VERBATIM)
