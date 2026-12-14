#pragma once

#include <cstdint>
#include <utility>
#include <vector>

namespace kat {

enum class SwapchainEnumeration { complete, count_failed, values_failed };

// Query capacity, then read into exactly that storage. Never trust a returned
// count beyond capacity or expose partially returned data to the caller.
template <typename Value, typename Enumerate>
SwapchainEnumeration enumerate_swapchain_values(Enumerate enumerate, const Value& initial,
                                                std::vector<Value>& output) {
    uint32_t capacity = 0;
    if (!enumerate(0, &capacity, nullptr) || capacity == 0)
        return SwapchainEnumeration::count_failed;

    std::vector<Value> values(capacity, initial);
    uint32_t count = capacity;
    if (!enumerate(capacity, &count, values.data()) || count == 0 || count > capacity)
        return SwapchainEnumeration::values_failed;

    values.resize(count);
    output = std::move(values);
    return SwapchainEnumeration::complete;
}

} // namespace kat
