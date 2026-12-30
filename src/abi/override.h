#pragma once
#include <cstddef>

using Sink = void (*)(void*, const char*, std::size_t);
using OverrideAccess = int (*)(void*, const char*, std::size_t, Sink, void*);
// Only class handlers borrow access and frame on the owner stack.
// SDK callbacks receive JSON arguments and null access/frame.
using Extension = int (*)(void*, const char*, std::size_t, Sink, void*, OverrideAccess, void*);
struct OverrideEntry {
  // No target denotes environment provenance only (trace).
  const char *interface_name, *member, *kind, *fixed;
  Extension callback;
  void* data;
  const char* script;
};
static_assert(sizeof(OverrideEntry) == 56 && offsetof(OverrideEntry, script) == 48);
