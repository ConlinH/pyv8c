#pragma once
#include <cstdint>

namespace pyv8c::abi {
inline constexpr std::uint64_t kTaskWaitIdle = UINT64_MAX;
inline constexpr std::uint64_t kTaskWaitResources = UINT64_MAX - 1;
inline constexpr std::uint64_t kTaskWaitLoaded = UINT64_MAX - 2;
inline constexpr std::uint64_t kTaskWaitExit = UINT64_MAX - 3;
inline constexpr std::uint64_t kTaskWaitDomContentLoaded = UINT64_MAX - 4;
}
