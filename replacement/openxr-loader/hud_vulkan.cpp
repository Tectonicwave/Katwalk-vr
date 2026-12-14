#include "hud_swapchain.hpp"

#ifdef KATWALK_VULKAN_HUD
#define VK_NO_PROTOTYPES
#include <vulkan/vulkan.h>
#define XR_USE_GRAPHICS_API_VULKAN
#include "openxr_platform.h"
#include <cstring>
#include <cstdlib>
#include <dlfcn.h>
#include <limits>

namespace hud {
namespace {
template <class T> T vk_struct(VkStructureType type) {
    T value{};
    value.sType = type;
    return value;
}

class VulkanUpload final : public Upload {
  public:
    explicit VulkanUpload(const XrGraphicsBindingVulkanKHR& binding)
        : instance_(binding.instance), physical_(binding.physicalDevice), device_(binding.device),
          family_(binding.queueFamilyIndex), queue_index_(binding.queueIndex) {}

    ~VulkanUpload() override {
        // Session teardown normally finishes resources explicitly. In an
        // uncertain GPU state, leave them for device destruction.
        if (library_)
            dlclose(library_);
    }

    int64_t format() const noexcept override {
        return VK_FORMAT_R8G8B8A8_SRGB;
    }

    bool initialize(XrSwapchain swapchain, PFN_xrEnumerateSwapchainImages enumerate) override {
        if (!instance_ || !physical_ || !device_ || !load())
            return false;

        uint32_t count = 0;
        if (enumerate(swapchain, 0, &count, nullptr) != XR_SUCCESS || !count)
            return false;
        std::vector<XrSwapchainImageVulkanKHR> images(count);
        for (auto& image : images)
            image.type = XR_TYPE_SWAPCHAIN_IMAGE_VULKAN_KHR;
        if (enumerate(swapchain, count, &count,
                      reinterpret_cast<XrSwapchainImageBaseHeader*>(images.data())) != XR_SUCCESS ||
            !count || count > images.size())
            return false;
        images.resize(count);
        for (const auto& image : images) {
            if (!image.image)
                return false;
            images_.push_back(image.image);
        }

        uint32_t family_count = 0;
        get_families_(physical_, &family_count, nullptr);
        if (family_ >= family_count)
            return false;
        std::vector<VkQueueFamilyProperties> families(family_count);
        get_families_(physical_, &family_count, families.data());
        if (family_count > families.size() || family_ >= family_count ||
            !(families[family_].queueFlags & VK_QUEUE_GRAPHICS_BIT) ||
            queue_index_ >= families[family_].queueCount)
            return false;
        get_queue_(device_, family_, queue_index_, &queue_);
        if (!queue_)
            return false;

        auto buffer_info = vk_struct<VkBufferCreateInfo>(VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO);
        buffer_info.size = pixel_bytes;
        buffer_info.usage = VK_BUFFER_USAGE_TRANSFER_SRC_BIT;
        buffer_info.sharingMode = VK_SHARING_MODE_EXCLUSIVE;
        if (create_buffer_(device_, &buffer_info, nullptr, &buffer_) != VK_SUCCESS)
            return false;
        VkMemoryRequirements requirements{};
        buffer_requirements_(device_, buffer_, &requirements);
        VkPhysicalDeviceMemoryProperties properties{};
        memory_properties_(physical_, &properties);
        constexpr auto required =
            VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
        uint32_t type = 0;
        for (; type < properties.memoryTypeCount; ++type)
            if ((requirements.memoryTypeBits & (uint32_t(1) << type)) &&
                (properties.memoryTypes[type].propertyFlags & required) == required)
                break;
        if (type == properties.memoryTypeCount)
            return false;
        auto allocation = vk_struct<VkMemoryAllocateInfo>(VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO);
        allocation.allocationSize = requirements.size;
        allocation.memoryTypeIndex = type;
        if (allocate_memory_(device_, &allocation, nullptr, &memory_) != VK_SUCCESS ||
            bind_buffer_(device_, buffer_, memory_, 0) != VK_SUCCESS ||
            map_memory_(device_, memory_, 0, pixel_bytes, 0, &mapped_) != VK_SUCCESS)
            return false;

        auto pool_info =
            vk_struct<VkCommandPoolCreateInfo>(VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO);
        pool_info.flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT;
        pool_info.queueFamilyIndex = family_;
        if (create_pool_(device_, &pool_info, nullptr, &pool_) != VK_SUCCESS)
            return false;
        auto commands =
            vk_struct<VkCommandBufferAllocateInfo>(VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO);
        commands.commandPool = pool_;
        commands.level = VK_COMMAND_BUFFER_LEVEL_PRIMARY;
        commands.commandBufferCount = 1;
        if (allocate_commands_(device_, &commands, &command_) != VK_SUCCESS)
            return false;
        auto fence_info = vk_struct<VkFenceCreateInfo>(VK_STRUCTURE_TYPE_FENCE_CREATE_INFO);
        if (create_fence_(device_, &fence_info, nullptr, &fence_) != VK_SUCCESS)
            return false;
        return true;
    }

    bool ready() noexcept override {
        if (!fence_ || broken_)
            return false;
        if (!in_flight_)
            return true;
        const auto status = fence_status_(device_, fence_);
        if (status == VK_SUCCESS) {
            in_flight_ = false;
            return true;
        }
        if (status != VK_NOT_READY)
            broken_ = true;
        return false;
    }

    bool copy(uint32_t index, const std::vector<unsigned char>& pixels) noexcept override {
        if (index >= images_.size() || pixels.size() != pixel_bytes || !ready())
            return false;
        std::memcpy(mapped_, pixels.data(), pixels.size());
        if (reset_fences_(device_, 1, &fence_) != VK_SUCCESS ||
            reset_command_(command_, 0) != VK_SUCCESS)
            return false;
        auto begin =
            vk_struct<VkCommandBufferBeginInfo>(VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO);
        begin.flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT;
        if (begin_command_(command_, &begin) != VK_SUCCESS)
            return false;
        auto barrier = vk_struct<VkImageMemoryBarrier>(VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER);
        barrier.srcAccessMask =
            VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT | VK_ACCESS_COLOR_ATTACHMENT_READ_BIT;
        barrier.dstAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT;
        barrier.oldLayout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL;
        barrier.newLayout = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL;
        barrier.srcQueueFamilyIndex = barrier.dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
        barrier.image = images_[index];
        barrier.subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
        pipeline_barrier_(command_, VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
                          VK_PIPELINE_STAGE_TRANSFER_BIT, 0, 0, nullptr, 0, nullptr, 1, &barrier);
        VkBufferImageCopy region{};
        region.imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
        region.imageExtent = {width_pixels, height_pixels, 1};
        copy_image_(command_, buffer_, images_[index], VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1,
                    &region);
        barrier.srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT;
        barrier.dstAccessMask =
            VK_ACCESS_COLOR_ATTACHMENT_READ_BIT | VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT;
        barrier.oldLayout = VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL;
        barrier.newLayout = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL;
        pipeline_barrier_(command_, VK_PIPELINE_STAGE_TRANSFER_BIT,
                          VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT, 0, 0, nullptr, 0, nullptr,
                          1, &barrier);
        if (end_command_(command_) != VK_SUCCESS)
            return false;
        auto submit = vk_struct<VkSubmitInfo>(VK_STRUCTURE_TYPE_SUBMIT_INFO);
        submit.commandBufferCount = 1;
        submit.pCommandBuffers = &command_;
        // This is called only inside xrEndFrame, where the application must
        // externally synchronize access to the OpenXR Vulkan queue.
        const auto result = submit_(queue_, 1, &submit, fence_);
        if (result != VK_SUCCESS) {
            broken_ = true;
            // VK_ERROR_DEVICE_LOST permits destruction; other submit failures
            // do not leave pending work under Vulkan's submission contract.
            return false;
        }
        in_flight_ = true;
        return true;
    }

    bool finish() noexcept override {
        if (in_flight_) {
            const auto result =
                wait_fences_(device_, 1, &fence_, VK_TRUE, std::numeric_limits<uint64_t>::max());
            if (result != VK_SUCCESS && result != VK_ERROR_DEVICE_LOST)
                return false;
            in_flight_ = false;
        }
        if (fence_) {
            destroy_fence_(device_, fence_, nullptr);
            fence_ = VK_NULL_HANDLE;
        }
        if (pool_) {
            destroy_pool_(device_, pool_, nullptr);
            pool_ = VK_NULL_HANDLE;
            command_ = VK_NULL_HANDLE;
        }
        if (mapped_) {
            unmap_memory_(device_, memory_);
            mapped_ = nullptr;
        }
        if (buffer_) {
            destroy_buffer_(device_, buffer_, nullptr);
            buffer_ = VK_NULL_HANDLE;
        }
        if (memory_) {
            free_memory_(device_, memory_, nullptr);
            memory_ = VK_NULL_HANDLE;
        }
        images_.clear();
        return true;
    }

  private:
    bool load() noexcept {
#ifdef KATWALK_TEST_IO
        // Never load a real Vulkan loader from the offline test variant.
        const char* path = std::getenv("KATWALK_CANDIDATE_TEST_VULKAN_LIBRARY");
        if (!path)
            return false;
        library_ = dlopen(path, RTLD_NOW | RTLD_LOCAL | RTLD_NOLOAD);
#else
        // Use the application's existing standard loader, not a second loader
        // that may not recognize its device handles.
        library_ = dlopen("libvulkan.so.1", RTLD_NOW | RTLD_LOCAL | RTLD_NOLOAD);
#endif
        if (!library_)
            return false;
        auto instance_proc =
            reinterpret_cast<PFN_vkGetInstanceProcAddr>(dlsym(library_, "vkGetInstanceProcAddr"));
        if (!instance_proc)
            return false;
        auto device_proc = reinterpret_cast<PFN_vkGetDeviceProcAddr>(
            instance_proc(instance_, "vkGetDeviceProcAddr"));
        if (!device_proc)
            return false;
#define INSTANCE(member, name)                                                                     \
    member = reinterpret_cast<PFN_##name>(instance_proc(instance_, #name));                        \
    if (!member)                                                                                   \
        return false;
        INSTANCE(memory_properties_, vkGetPhysicalDeviceMemoryProperties)
        INSTANCE(get_families_, vkGetPhysicalDeviceQueueFamilyProperties)
#undef INSTANCE
#define DEVICE(member, name)                                                                       \
    member = reinterpret_cast<PFN_##name>(device_proc(device_, #name));                            \
    if (!member)                                                                                   \
        return false;
        DEVICE(get_queue_, vkGetDeviceQueue)
        DEVICE(create_buffer_, vkCreateBuffer)
        DEVICE(destroy_buffer_, vkDestroyBuffer)
        DEVICE(buffer_requirements_, vkGetBufferMemoryRequirements)
        DEVICE(allocate_memory_, vkAllocateMemory)
        DEVICE(free_memory_, vkFreeMemory)
        DEVICE(bind_buffer_, vkBindBufferMemory)
        DEVICE(map_memory_, vkMapMemory)
        DEVICE(unmap_memory_, vkUnmapMemory)
        DEVICE(create_pool_, vkCreateCommandPool)
        DEVICE(destroy_pool_, vkDestroyCommandPool)
        DEVICE(allocate_commands_, vkAllocateCommandBuffers)
        DEVICE(create_fence_, vkCreateFence)
        DEVICE(destroy_fence_, vkDestroyFence)
        DEVICE(fence_status_, vkGetFenceStatus)
        DEVICE(wait_fences_, vkWaitForFences)
        DEVICE(reset_fences_, vkResetFences)
        DEVICE(reset_command_, vkResetCommandBuffer)
        DEVICE(begin_command_, vkBeginCommandBuffer)
        DEVICE(end_command_, vkEndCommandBuffer)
        DEVICE(pipeline_barrier_, vkCmdPipelineBarrier)
        DEVICE(copy_image_, vkCmdCopyBufferToImage)
        DEVICE(submit_, vkQueueSubmit)
#undef DEVICE
        return true;
    }

    void* library_ = nullptr;
    VkInstance instance_;
    VkPhysicalDevice physical_;
    VkDevice device_;
    uint32_t family_;
    uint32_t queue_index_;
    VkQueue queue_ = VK_NULL_HANDLE;
    VkBuffer buffer_ = VK_NULL_HANDLE;
    VkDeviceMemory memory_ = VK_NULL_HANDLE;
    void* mapped_ = nullptr;
    VkCommandPool pool_ = VK_NULL_HANDLE;
    VkCommandBuffer command_ = VK_NULL_HANDLE;
    VkFence fence_ = VK_NULL_HANDLE;
    std::vector<VkImage> images_;
    bool in_flight_ = false;
    bool broken_ = false;

    PFN_vkGetPhysicalDeviceMemoryProperties memory_properties_ = nullptr;
    PFN_vkGetPhysicalDeviceQueueFamilyProperties get_families_ = nullptr;
    PFN_vkGetDeviceQueue get_queue_ = nullptr;
    PFN_vkCreateBuffer create_buffer_ = nullptr;
    PFN_vkDestroyBuffer destroy_buffer_ = nullptr;
    PFN_vkGetBufferMemoryRequirements buffer_requirements_ = nullptr;
    PFN_vkAllocateMemory allocate_memory_ = nullptr;
    PFN_vkFreeMemory free_memory_ = nullptr;
    PFN_vkBindBufferMemory bind_buffer_ = nullptr;
    PFN_vkMapMemory map_memory_ = nullptr;
    PFN_vkUnmapMemory unmap_memory_ = nullptr;
    PFN_vkCreateCommandPool create_pool_ = nullptr;
    PFN_vkDestroyCommandPool destroy_pool_ = nullptr;
    PFN_vkAllocateCommandBuffers allocate_commands_ = nullptr;
    PFN_vkCreateFence create_fence_ = nullptr;
    PFN_vkDestroyFence destroy_fence_ = nullptr;
    PFN_vkGetFenceStatus fence_status_ = nullptr;
    PFN_vkWaitForFences wait_fences_ = nullptr;
    PFN_vkResetFences reset_fences_ = nullptr;
    PFN_vkResetCommandBuffer reset_command_ = nullptr;
    PFN_vkBeginCommandBuffer begin_command_ = nullptr;
    PFN_vkEndCommandBuffer end_command_ = nullptr;
    PFN_vkCmdPipelineBarrier pipeline_barrier_ = nullptr;
    PFN_vkCmdCopyBufferToImage copy_image_ = nullptr;
    PFN_vkQueueSubmit submit_ = nullptr;
};
} // namespace

std::unique_ptr<Upload> vulkan_upload(const XrSessionCreateInfo* info) {
    if (!info || info->type != XR_TYPE_SESSION_CREATE_INFO)
        return {};
    auto* extension = static_cast<const XrBaseInStructure*>(info->next);
    while (extension) {
        if (extension->type == XR_TYPE_GRAPHICS_BINDING_VULKAN_KHR) {
            const auto& binding = *reinterpret_cast<const XrGraphicsBindingVulkanKHR*>(extension);
            return std::make_unique<VulkanUpload>(binding);
        }
        extension = extension->next;
    }
    return {};
}
} // namespace hud

#else
namespace hud {
std::unique_ptr<Upload> vulkan_upload(const XrSessionCreateInfo*) {
    return {};
}
} // namespace hud
#endif
