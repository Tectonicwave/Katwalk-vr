#include "swapchain_enumeration.hpp"

#include <cassert>
#include <cstdio>
#include <limits>

namespace {

void test_enumeration(uint32_t capacity, uint32_t returned_count, bool count_success,
                      bool values_success, kat::SwapchainEnumeration expected) {
    constexpr int initial_value = -1;
    std::vector<int> output{99};
    unsigned calls = 0;
    const auto enumerate = [&](uint32_t supplied_capacity, uint32_t* count, int* values) {
        ++calls;
        if (calls == 1) {
            assert(supplied_capacity == 0 && !values && *count == 0);
            *count = capacity;
            return count_success;
        }

        assert(calls == 2 && supplied_capacity == capacity && values && *count == capacity);
        for (uint32_t i = 0; i < supplied_capacity; ++i) {
            assert(values[i] == initial_value);
            values[i] = static_cast<int>(i);
        }
        *count = returned_count;
        return values_success;
    };

    assert(kat::enumerate_swapchain_values(enumerate, initial_value, output) == expected);
    if (expected == kat::SwapchainEnumeration::complete) {
        assert(output.size() == returned_count);
        for (uint32_t i = 0; i < returned_count; ++i)
            assert(output[i] == static_cast<int>(i));
    } else {
        assert(output == std::vector<int>{99});
    }

    assert(calls == (expected == kat::SwapchainEnumeration::count_failed ? 1u : 2u));
}

} // namespace

int main() {
    using kat::SwapchainEnumeration;
    test_enumeration(3, 3, true, true, SwapchainEnumeration::complete);
    test_enumeration(3, 1, true, true, SwapchainEnumeration::complete);
    test_enumeration(0, 0, true, true, SwapchainEnumeration::count_failed);
    test_enumeration(3, 3, false, true, SwapchainEnumeration::count_failed);
    test_enumeration(3, 3, true, false, SwapchainEnumeration::values_failed);
    test_enumeration(3, 0, true, true, SwapchainEnumeration::values_failed);
    test_enumeration(3, 4, true, true, SwapchainEnumeration::values_failed);
    test_enumeration(3, std::numeric_limits<uint32_t>::max(), true, true,
                     SwapchainEnumeration::values_failed);
    std::puts("OpenXR swapchain enumeration: count and capacity validation PASS");
}
