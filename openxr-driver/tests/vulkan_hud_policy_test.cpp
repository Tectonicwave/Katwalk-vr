#include "vulkan_hud_policy.hpp"

#include <array>
#include <cassert>
#include <cstdio>

namespace {

void test_formats() {
    using kat::select_hud_format;
    assert(select_hud_format({}) == VK_FORMAT_UNDEFINED);

    const std::array<int64_t, 3> unsupported = {
        VK_FORMAT_R16G16B16A16_SFLOAT, VK_FORMAT_D32_SFLOAT, VK_FORMAT_UNDEFINED,
    };
    assert(select_hud_format(unsupported) == VK_FORMAT_UNDEFINED);

    const std::array<int64_t, 5> mixed = {
        VK_FORMAT_R16G16B16A16_SFLOAT, VK_FORMAT_B8G8R8A8_UNORM,
        VK_FORMAT_R8G8B8A8_UNORM, VK_FORMAT_B8G8R8A8_SRGB, VK_FORMAT_R8G8B8A8_SRGB,
    };
    assert(select_hud_format(mixed) == VK_FORMAT_R8G8B8A8_SRGB);
    assert(select_hud_format(std::span(mixed).first(4)) == VK_FORMAT_B8G8R8A8_SRGB);
    assert(select_hud_format(std::span(mixed).first(3)) == VK_FORMAT_R8G8B8A8_UNORM);
    assert(select_hud_format(std::span(mixed).first(2)) == VK_FORMAT_B8G8R8A8_UNORM);
    assert(select_hud_format(std::span(mixed).first(1)) == VK_FORMAT_UNDEFINED);
}

void test_host_memory() {
    using kat::HostMemoryPolicy;
    using kat::select_host_memory;

    VkPhysicalDeviceMemoryProperties properties{};
    properties.memoryTypeCount = 4;
    properties.memoryTypes[0].propertyFlags = VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT;
    properties.memoryTypes[1].propertyFlags = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT;
    properties.memoryTypes[2].propertyFlags = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                                               VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
    properties.memoryTypes[3].propertyFlags = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                                               VK_MEMORY_PROPERTY_HOST_COHERENT_BIT |
                                               VK_MEMORY_PROPERTY_HOST_CACHED_BIT;

    constexpr uint32_t device_only = 1u << 0;
    constexpr uint32_t noncoherent = 1u << 1;
    constexpr uint32_t coherent = 1u << 2;
    constexpr uint32_t cached_coherent = 1u << 3;
    const uint32_t all_types = device_only | noncoherent | coherent | cached_coherent;

    assert(select_host_memory(properties, all_types, HostMemoryPolicy::upload) == 2);
    assert(select_host_memory(properties, all_types, HostMemoryPolicy::coherent_readback) == 2);
    assert(select_host_memory(properties, noncoherent | cached_coherent,
                              HostMemoryPolicy::coherent_readback) == 3);
    assert(select_host_memory(properties, noncoherent, HostMemoryPolicy::upload) == 1);
    assert(select_host_memory(properties, noncoherent, HostMemoryPolicy::coherent_readback) == -1);
    assert(select_host_memory(properties, device_only, HostMemoryPolicy::upload) == -1);
    assert(select_host_memory(properties, 0, HostMemoryPolicy::coherent_readback) == -1);

    properties.memoryTypeCount = VK_MAX_MEMORY_TYPES;
    properties.memoryTypes[VK_MAX_MEMORY_TYPES - 1].propertyFlags =
        VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
    assert(select_host_memory(properties, 1u << (VK_MAX_MEMORY_TYPES - 1),
                              HostMemoryPolicy::coherent_readback) ==
           static_cast<int>(VK_MAX_MEMORY_TYPES - 1));

    properties.memoryTypeCount = 0;
    assert(select_host_memory(properties, all_types, HostMemoryPolicy::upload) == -1);
    properties.memoryTypeCount = VK_MAX_MEMORY_TYPES + 1;
    assert(select_host_memory(properties, all_types, HostMemoryPolicy::upload) == -1);
}

} // namespace

int main() {
    test_formats();
    test_host_memory();
    const auto region = kat::hud_copy_region(320, 180);
    assert(region.bufferOffset == 0 && region.bufferRowLength == 320 &&
           region.bufferImageHeight == 180);
    assert(region.imageSubresource.aspectMask == VK_IMAGE_ASPECT_COLOR_BIT &&
           region.imageSubresource.mipLevel == 0 && region.imageSubresource.baseArrayLayer == 0 &&
           region.imageSubresource.layerCount == 1);
    assert(region.imageOffset.x == 0 && region.imageOffset.y == 0 && region.imageOffset.z == 0);
    assert(region.imageExtent.width == 320 && region.imageExtent.height == 180 &&
           region.imageExtent.depth == 1);
    const auto barrier = kat::hud_image_barrier(VK_NULL_HANDLE, VK_ACCESS_TRANSFER_WRITE_BIT,
        VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
        VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL);
    assert(barrier.sType == VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER && !barrier.pNext);
    assert(barrier.srcAccessMask == VK_ACCESS_TRANSFER_WRITE_BIT &&
           barrier.dstAccessMask == VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT);
    assert(barrier.oldLayout == VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL &&
           barrier.newLayout == VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL);
    assert(barrier.srcQueueFamilyIndex == VK_QUEUE_FAMILY_IGNORED &&
           barrier.dstQueueFamilyIndex == VK_QUEUE_FAMILY_IGNORED && !barrier.image);
    assert(barrier.subresourceRange.aspectMask == VK_IMAGE_ASPECT_COLOR_BIT &&
           barrier.subresourceRange.baseMipLevel == 0 && barrier.subresourceRange.levelCount == 1 &&
           barrier.subresourceRange.baseArrayLayer == 0 && barrier.subresourceRange.layerCount == 1);
    std::puts("OpenXR HUD: supported formats and host-memory selection PASS");
}
