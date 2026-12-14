// A fake loader for offline Vulkan dispatch tests. No system Vulkan calls.
#define VK_NO_PROTOTYPES
#include <vulkan/vulkan.h>
#include "mock_vulkan.hpp"
#include "hud_record.hpp"
#include <array>
#include <cstdlib>
#include <cstring>

namespace {
#define CHECK(x)                                                                                   \
    do {                                                                                           \
        if (!(x))                                                                                  \
            std::abort();                                                                          \
    } while (false)
MockVulkanState state;
int handles[5];

template <class T> T handle(size_t n) {
    return reinterpret_cast<T>(&handles[n]);
}

std::array<unsigned char, hud::pixel_bytes> staging{};
int phase = 0;
bool mapped = false;

VKAPI_ATTR void VKAPI_CALL families(VkPhysicalDevice, uint32_t* count, VkQueueFamilyProperties* p) {
    *count = 1;
    if (p) {
        p[0] = {};
        p[0].queueFlags = VK_QUEUE_GRAPHICS_BIT;
        p[0].queueCount = 1;
    }
}

VKAPI_ATTR void VKAPI_CALL properties(VkPhysicalDevice, VkPhysicalDeviceMemoryProperties* p) {
    *p = {};
    p->memoryTypeCount = 1;
    p->memoryTypes[0].propertyFlags =
        VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
}

VKAPI_ATTR void VKAPI_CALL queue(VkDevice, uint32_t family, uint32_t index, VkQueue* out) {
    CHECK(family == 0 && index == 0);
    *out = handle<VkQueue>(0);
}

VKAPI_ATTR VkResult VKAPI_CALL buffer(VkDevice, const VkBufferCreateInfo* info,
                                      const VkAllocationCallbacks*, VkBuffer* out) {
    CHECK(info->size == hud::pixel_bytes && info->usage == VK_BUFFER_USAGE_TRANSFER_SRC_BIT);
    *out = handle<VkBuffer>(1);
    return VK_SUCCESS;
}

VKAPI_ATTR void VKAPI_CALL destroy_buffer(VkDevice, VkBuffer b, const VkAllocationCallbacks*) {
    CHECK(b == handle<VkBuffer>(1) && !mapped);
    ++state.destroyed;
}

VKAPI_ATTR void VKAPI_CALL requirements(VkDevice, VkBuffer b, VkMemoryRequirements* out) {
    CHECK(b == handle<VkBuffer>(1));
    *out = {hud::pixel_bytes, 4, 1};
}

VKAPI_ATTR VkResult VKAPI_CALL allocate(VkDevice, const VkMemoryAllocateInfo* info,
                                        const VkAllocationCallbacks*, VkDeviceMemory* out) {
    CHECK(info->allocationSize == hud::pixel_bytes && info->memoryTypeIndex == 0);
    if (state.fail_allocation)
        return VK_ERROR_OUT_OF_DEVICE_MEMORY;
    *out = handle<VkDeviceMemory>(2);
    return VK_SUCCESS;
}

VKAPI_ATTR void VKAPI_CALL free_memory(VkDevice, VkDeviceMemory m, const VkAllocationCallbacks*) {
    CHECK(m == handle<VkDeviceMemory>(2) && !mapped);
    ++state.destroyed;
}

VKAPI_ATTR VkResult VKAPI_CALL bind(VkDevice, VkBuffer b, VkDeviceMemory m, VkDeviceSize offset) {
    CHECK(b == handle<VkBuffer>(1) && m == handle<VkDeviceMemory>(2) && offset == 0);
    return VK_SUCCESS;
}

VKAPI_ATTR VkResult VKAPI_CALL map(VkDevice, VkDeviceMemory m, VkDeviceSize offset,
                                   VkDeviceSize size, VkMemoryMapFlags, void** out) {
    CHECK(m == handle<VkDeviceMemory>(2) && offset == 0 && size == staging.size() && !mapped);
    mapped = true;
    *out = staging.data();
    return VK_SUCCESS;
}

VKAPI_ATTR void VKAPI_CALL unmap(VkDevice, VkDeviceMemory m) {
    CHECK(m == handle<VkDeviceMemory>(2) && mapped && state.fence_ready);
    mapped = false;
}

VKAPI_ATTR VkResult VKAPI_CALL pool(VkDevice, const VkCommandPoolCreateInfo* info,
                                    const VkAllocationCallbacks*, VkCommandPool* out) {
    CHECK(info->queueFamilyIndex == 0 &&
          info->flags == VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT);
    *out = handle<VkCommandPool>(3);
    return VK_SUCCESS;
}

VKAPI_ATTR void VKAPI_CALL destroy_pool(VkDevice, VkCommandPool p, const VkAllocationCallbacks*) {
    CHECK(p == handle<VkCommandPool>(3) && state.fence_ready);
    ++state.destroyed;
}

VKAPI_ATTR VkResult VKAPI_CALL commands(VkDevice, const VkCommandBufferAllocateInfo* info,
                                        VkCommandBuffer* out) {
    CHECK(info->commandPool == handle<VkCommandPool>(3) && info->commandBufferCount == 1);
    *out = handle<VkCommandBuffer>(4);
    return VK_SUCCESS;
}

VKAPI_ATTR VkResult VKAPI_CALL fence(VkDevice, const VkFenceCreateInfo*,
                                     const VkAllocationCallbacks*, VkFence* out) {
    *out = handle<VkFence>(4);
    return VK_SUCCESS;
}

VKAPI_ATTR void VKAPI_CALL destroy_fence(VkDevice, VkFence f, const VkAllocationCallbacks*) {
    CHECK(f == handle<VkFence>(4) && state.fence_ready);
    ++state.destroyed;
}

VKAPI_ATTR VkResult VKAPI_CALL fence_status(VkDevice, VkFence f) {
    CHECK(f == handle<VkFence>(4));
    return state.fence_ready ? VK_SUCCESS : VK_NOT_READY;
}

VKAPI_ATTR VkResult VKAPI_CALL wait_fences(VkDevice, uint32_t count, const VkFence* f, VkBool32 all,
                                           uint64_t) {
    CHECK(count == 1 && *f == handle<VkFence>(4) && all);
    ++state.fence_waits;
    state.fence_ready = true;
    return VK_SUCCESS;
}

VKAPI_ATTR VkResult VKAPI_CALL reset_fences(VkDevice, uint32_t count, const VkFence* f) {
    CHECK(count == 1 && *f == handle<VkFence>(4) && state.fence_ready);
    return VK_SUCCESS;
}

VKAPI_ATTR VkResult VKAPI_CALL reset_command(VkCommandBuffer c, VkCommandBufferResetFlags) {
    CHECK(c == handle<VkCommandBuffer>(4) && state.fence_ready);
    phase = 0;
    return VK_SUCCESS;
}

VKAPI_ATTR VkResult VKAPI_CALL begin(VkCommandBuffer c, const VkCommandBufferBeginInfo* info) {
    CHECK(c == handle<VkCommandBuffer>(4) &&
          info->flags == VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT && phase == 0);
    phase = 1;
    return VK_SUCCESS;
}

VKAPI_ATTR void VKAPI_CALL barrier(VkCommandBuffer c, VkPipelineStageFlags src,
                                   VkPipelineStageFlags dst, VkDependencyFlags,
                                   uint32_t memory_count, const VkMemoryBarrier*,
                                   uint32_t buffer_count, const VkBufferMemoryBarrier*,
                                   uint32_t image_count, const VkImageMemoryBarrier* image) {
    CHECK(c == handle<VkCommandBuffer>(4) && !memory_count && !buffer_count && image_count == 1);
    CHECK(image->image && image->srcQueueFamilyIndex == VK_QUEUE_FAMILY_IGNORED &&
          image->dstQueueFamilyIndex == VK_QUEUE_FAMILY_IGNORED);
    CHECK(image->subresourceRange.aspectMask == VK_IMAGE_ASPECT_COLOR_BIT &&
          image->subresourceRange.layerCount == 1);
    if (phase == 1) {
        CHECK(image->oldLayout == VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL &&
              image->newLayout == VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL);
        CHECK(src == VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT &&
              dst == VK_PIPELINE_STAGE_TRANSFER_BIT);
        phase = 2;
    } else {
        CHECK(phase == 3 && image->oldLayout == VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL &&
              image->newLayout == VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL);
        CHECK(src == VK_PIPELINE_STAGE_TRANSFER_BIT &&
              dst == VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT);
        phase = 4;
    }
}

VKAPI_ATTR void VKAPI_CALL copy(VkCommandBuffer c, VkBuffer b, VkImage image, VkImageLayout layout,
                                uint32_t count, const VkBufferImageCopy* region) {
    CHECK(c == handle<VkCommandBuffer>(4) && b == handle<VkBuffer>(1) && image &&
          layout == VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL);
    CHECK(phase == 2 && count == 1 && region->imageExtent.width == 512 &&
          region->imageExtent.height == 304);
    CHECK(region->bufferRowLength == 0 && region->bufferImageHeight == 0 &&
          region->imageSubresource.layerCount == 1);
    CHECK(staging.front() == 0x9a && staging.back() == 0x7b);
    ++state.copies;
    phase = 3;
}

VKAPI_ATTR VkResult VKAPI_CALL end(VkCommandBuffer c) {
    CHECK(c == handle<VkCommandBuffer>(4) && phase == 4);
    phase = 5;
    return VK_SUCCESS;
}

VKAPI_ATTR VkResult VKAPI_CALL submit(VkQueue q, uint32_t count, const VkSubmitInfo* info,
                                      VkFence f) {
    CHECK(q == handle<VkQueue>(0) && count == 1 && info->commandBufferCount == 1);
    CHECK(*info->pCommandBuffers == handle<VkCommandBuffer>(4) && f == handle<VkFence>(4) &&
          phase == 5);
    if (state.fail_submit)
        return VK_ERROR_OUT_OF_DEVICE_MEMORY;
    ++state.submissions;
    state.fence_ready = false;
    return VK_SUCCESS;
}

VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL device_proc(VkDevice, const char* name) {
#define MAP(command, fn)                                                                           \
    if (std::strcmp(name, #command) == 0)                                                          \
        return reinterpret_cast<PFN_vkVoidFunction>(fn);
    MAP(vkGetDeviceQueue, queue)
    MAP(vkCreateBuffer, buffer)
    MAP(vkDestroyBuffer, destroy_buffer)
    MAP(vkGetBufferMemoryRequirements, requirements)
    MAP(vkAllocateMemory, allocate)
    MAP(vkFreeMemory, free_memory)
    MAP(vkBindBufferMemory, bind)
    MAP(vkMapMemory, map)
    MAP(vkUnmapMemory, unmap)
    MAP(vkCreateCommandPool, pool)
    MAP(vkDestroyCommandPool, destroy_pool)
    MAP(vkAllocateCommandBuffers, commands)
    MAP(vkCreateFence, fence)
    MAP(vkDestroyFence, destroy_fence)
    MAP(vkGetFenceStatus, fence_status)
    MAP(vkWaitForFences, wait_fences)
    MAP(vkResetFences, reset_fences)
    MAP(vkResetCommandBuffer, reset_command)
    MAP(vkBeginCommandBuffer, begin)
    MAP(vkEndCommandBuffer, end)
    MAP(vkCmdPipelineBarrier, barrier)
    MAP(vkCmdCopyBufferToImage, copy)
    MAP(vkQueueSubmit, submit)
#undef MAP
    return nullptr;
}
} // namespace

extern "C" VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL vkGetInstanceProcAddr(VkInstance,
                                                                          const char* name) {
    if (std::strcmp(name, "vkGetDeviceProcAddr") == 0)
        return reinterpret_cast<PFN_vkVoidFunction>(device_proc);
    if (std::strcmp(name, "vkGetPhysicalDeviceMemoryProperties") == 0)
        return reinterpret_cast<PFN_vkVoidFunction>(properties);
    if (std::strcmp(name, "vkGetPhysicalDeviceQueueFamilyProperties") == 0)
        return reinterpret_cast<PFN_vkVoidFunction>(families);
    return nullptr;
}

extern "C" MockVulkanState* mock_vulkan_state() {
    return &state;
}
