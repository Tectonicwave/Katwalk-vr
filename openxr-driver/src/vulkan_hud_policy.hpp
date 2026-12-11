#pragma once

#include <vulkan/vulkan.h>

#include <array>
#include <cstdint>
#include <span>

namespace kat {

// The HUD transports four bytes per pixel, in RGBA or BGRA order only.
inline int64_t select_hud_format(std::span<const int64_t> formats) {
    constexpr std::array<int64_t, 4> preferred = {
        VK_FORMAT_R8G8B8A8_SRGB,
        VK_FORMAT_B8G8R8A8_SRGB,
        VK_FORMAT_R8G8B8A8_UNORM,
        VK_FORMAT_B8G8R8A8_UNORM,
    };

    for (const auto wanted : preferred)
        for (const auto offered : formats)
            if (wanted == offered)
                return wanted;

    return VK_FORMAT_UNDEFINED;
}

enum class HostMemoryPolicy { upload, coherent_readback };

inline int select_host_memory(const VkPhysicalDeviceMemoryProperties& properties,
                              uint32_t type_bits, HostMemoryPolicy policy) {
    if (properties.memoryTypeCount > VK_MAX_MEMORY_TYPES)
        return -1;

    const auto find = [&](VkMemoryPropertyFlags required) {
        for (uint32_t index = 0; index < properties.memoryTypeCount; ++index) {
            if ((type_bits & (1u << index)) &&
                (properties.memoryTypes[index].propertyFlags & required) == required)
                return static_cast<int>(index);
        }

        return -1;
    };

    const int coherent = find(VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                              VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
    if (coherent >= 0 || policy == HostMemoryPolicy::coherent_readback)
        return coherent;

    // Uploads are explicitly flushed; debug readback has no such fallback.
    return find(VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT);
}

// All HUD copies use one tightly packed, single-layer color image.
inline VkBufferImageCopy hud_copy_region(uint32_t width, uint32_t height) {
    VkBufferImageCopy region{};
    region.bufferRowLength = width;
    region.bufferImageHeight = height;
    region.imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
    region.imageExtent = {width, height, 1};
    return region;
}

inline VkImageMemoryBarrier hud_image_barrier(VkImage image, VkAccessFlags source_access,
                                             VkAccessFlags destination_access,
                                             VkImageLayout old_layout, VkImageLayout new_layout) {
    VkImageMemoryBarrier barrier{};
    barrier.sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER;
    barrier.srcAccessMask = source_access;
    barrier.dstAccessMask = destination_access;
    barrier.oldLayout = old_layout;
    barrier.newLayout = new_layout;
    barrier.srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
    barrier.dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
    barrier.image = image;
    barrier.subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
    return barrier;
}

} // namespace kat
