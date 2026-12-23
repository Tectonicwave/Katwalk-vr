#pragma once

bool loadDeviceFns() {
    auto gd = [&](const char* n) { return g_h.vk.GetDeviceProcAddr(g_h.vkDevice, n); };
    g_h.vk.GetDeviceQueue = (PFN_vkGetDeviceQueue)gd("vkGetDeviceQueue");
    g_h.vk.CreateCommandPool = (PFN_vkCreateCommandPool)gd("vkCreateCommandPool");
    g_h.vk.DestroyCommandPool = (PFN_vkDestroyCommandPool)gd("vkDestroyCommandPool");
    g_h.vk.AllocateCommandBuffers = (PFN_vkAllocateCommandBuffers)gd("vkAllocateCommandBuffers");
    g_h.vk.CreateBuffer = (PFN_vkCreateBuffer)gd("vkCreateBuffer");
    g_h.vk.DestroyBuffer = (PFN_vkDestroyBuffer)gd("vkDestroyBuffer");
    g_h.vk.GetBufferMemReq = (PFN_vkGetBufferMemoryRequirements)gd("vkGetBufferMemoryRequirements");
    g_h.vk.AllocateMemory = (PFN_vkAllocateMemory)gd("vkAllocateMemory");
    g_h.vk.FreeMemory = (PFN_vkFreeMemory)gd("vkFreeMemory");
    g_h.vk.BindBufferMemory = (PFN_vkBindBufferMemory)gd("vkBindBufferMemory");
    g_h.vk.MapMemory = (PFN_vkMapMemory)gd("vkMapMemory");
    g_h.vk.UnmapMemory = (PFN_vkUnmapMemory)gd("vkUnmapMemory");
    g_h.vk.FlushMappedRanges = (PFN_vkFlushMappedMemoryRanges)gd("vkFlushMappedMemoryRanges");
    g_h.vk.BeginCommandBuffer = (PFN_vkBeginCommandBuffer)gd("vkBeginCommandBuffer");
    g_h.vk.EndCommandBuffer = (PFN_vkEndCommandBuffer)gd("vkEndCommandBuffer");
    g_h.vk.ResetCommandBuffer = (PFN_vkResetCommandBuffer)gd("vkResetCommandBuffer");
    g_h.vk.CmdPipelineBarrier = (PFN_vkCmdPipelineBarrier)gd("vkCmdPipelineBarrier");
    g_h.vk.CmdCopyBufferToImage = (PFN_vkCmdCopyBufferToImage)gd("vkCmdCopyBufferToImage");
    g_h.vk.CmdCopyImageToBuffer = (PFN_vkCmdCopyImageToBuffer)gd("vkCmdCopyImageToBuffer");
    g_h.vk.QueueSubmit = (PFN_vkQueueSubmit)gd("vkQueueSubmit");
    g_h.vk.QueueWaitIdle = (PFN_vkQueueWaitIdle)gd("vkQueueWaitIdle");

    return g_h.vk.GetDeviceQueue && g_h.vk.CreateCommandPool && g_h.vk.DestroyCommandPool &&
           g_h.vk.AllocateCommandBuffers && g_h.vk.CreateBuffer && g_h.vk.DestroyBuffer &&
           g_h.vk.GetBufferMemReq && g_h.vk.AllocateMemory && g_h.vk.FreeMemory &&
           g_h.vk.BindBufferMemory && g_h.vk.MapMemory && g_h.vk.UnmapMemory &&
           g_h.vk.FlushMappedRanges && g_h.vk.BeginCommandBuffer && g_h.vk.EndCommandBuffer &&
           g_h.vk.ResetCommandBuffer && g_h.vk.CmdPipelineBarrier && g_h.vk.CmdCopyBufferToImage &&
           g_h.vk.CmdCopyImageToBuffer && g_h.vk.QueueSubmit && g_h.vk.QueueWaitIdle;
}

// All Vulkan objects below are owned by this layer; the VkDevice, queue,
// physical device and XrSession are borrowed from the application/runtime.
// Call only while g_hmtx is held and after the queue is idle. This also handles
// partially completed init(): every non-null handle is independently released.
void releaseVulkanObjects() noexcept {
    if (g_h.stagingMap && g_h.stagingMem && g_h.vk.UnmapMemory)
        g_h.vk.UnmapMemory(g_h.vkDevice, g_h.stagingMem);
    g_h.stagingMap = nullptr;

    if (g_h.staging && g_h.vk.DestroyBuffer)
        g_h.vk.DestroyBuffer(g_h.vkDevice, g_h.staging, nullptr);
    g_h.staging = VK_NULL_HANDLE;
    if (g_h.readback && g_h.vk.DestroyBuffer)
        g_h.vk.DestroyBuffer(g_h.vkDevice, g_h.readback, nullptr);
    g_h.readback = VK_NULL_HANDLE;

    if (g_h.stagingMem && g_h.vk.FreeMemory)
        g_h.vk.FreeMemory(g_h.vkDevice, g_h.stagingMem, nullptr);
    g_h.stagingMem = VK_NULL_HANDLE;
    if (g_h.readbackMem && g_h.vk.FreeMemory)
        g_h.vk.FreeMemory(g_h.vkDevice, g_h.readbackMem, nullptr);
    g_h.readbackMem = VK_NULL_HANDLE;

    if (g_h.cmdPool && g_h.vk.DestroyCommandPool)
        g_h.vk.DestroyCommandPool(g_h.vkDevice, g_h.cmdPool, nullptr);
    g_h.cmdPool = VK_NULL_HANDLE;
    g_h.cmd = VK_NULL_HANDLE; // command buffer is implicitly freed with its pool
}

bool releaseAcquiredSwapchainImage() noexcept {
    if (!g_h.swapchainImageAcquired)
        return true;

    if (!g_h.swapchain || !g.nextReleaseImage) {
        layer_log("HUD: cannot release acquired swapchain image; retaining session resources");
        return false;
    }

    if (!g_h.swapchainImageWaited) {
        if (!g.nextWaitImage) {
            layer_log("HUD: cannot wait for acquired swapchain image; retaining session resources");
            return false;
        }

        XrSwapchainImageWaitInfo waitInfo{XR_TYPE_SWAPCHAIN_IMAGE_WAIT_INFO};
        waitInfo.timeout = XR_INFINITE_DURATION;
        const XrResult waited = g.nextWaitImage(g_h.swapchain, &waitInfo);
        if (XR_FAILED(waited)) {
            layer_logf(128, "HUD: retry wait for acquired swapchain image failed (%d)",
                          static_cast<int>(waited));
            return false;
        }

        g_h.swapchainImageWaited = true;
    }

    XrSwapchainImageReleaseInfo releaseInfo{XR_TYPE_SWAPCHAIN_IMAGE_RELEASE_INFO};
    const XrResult released = g.nextReleaseImage(g_h.swapchain, &releaseInfo);
    if (XR_FAILED(released)) {
        layer_logf(128, "HUD: release of acquired swapchain image failed (%d)",
                      static_cast<int>(released));
        return false;
    }

    g_h.swapchainImageAcquired = false;
    g_h.swapchainImageWaited = false;
    g_h.acquiredImageIndex = 0;

    return true;
}

void destroySessionState(bool failed) noexcept {
    bool vk_safe = true;
    if (g_h.queue) {
        if (!g_h.vk.QueueWaitIdle) {
            vk_safe = false;
            layer_log(
                "HUD: no vkQueueWaitIdle entry point during cleanup; leaking Vulkan resources");
        } else {
            const VkResult result = g_h.vk.QueueWaitIdle(g_h.queue);
            // Vulkan specifies VK_ERROR_DEVICE_LOST as equivalent to VK_SUCCESS
            // when determining whether submitted work is still pending/in use.
            if (result != VK_SUCCESS && result != VK_ERROR_DEVICE_LOST) {
                vk_safe = false;
                layer_logf(144, "HUD: vkQueueWaitIdle failed during cleanup (%d); leaking owned "
                              "resources",
                              static_cast<int>(result));
            }
        }
    }

    (void)releaseAcquiredSwapchainImage();

    if (g_h.swapchain) {
        if (g.nextDestroySwapchain) {
            const XrResult result = g.nextDestroySwapchain(g_h.swapchain);
            if (XR_FAILED(result)) {
                layer_logf(128, "HUD: xrDestroySwapchain failed (%d)",
                              static_cast<int>(result));
            }
        } else
            layer_log("HUD: xrDestroySwapchain entry point unavailable");
        g_h.swapchain = XR_NULL_HANDLE;
    }

    for (XrSpace* space : {&g_h.viewSpace, &g_h.localSpace}) {
        if (!*space)
            continue;
        if (g.nextDestroySpace) {
            const XrResult result = g.nextDestroySpace(*space);
            if (XR_FAILED(result)) {
                layer_logf(128, "HUD: xrDestroySpace failed (%d)",
                              static_cast<int>(result));
            }
        } else
            layer_log("HUD: xrDestroySpace entry point unavailable");
        *space = XR_NULL_HANDLE;
    }

    if (vk_safe)
        releaseVulkanObjects();
    if (g_h.vkLib) {
        (void)::dlclose(g_h.vkLib);
        g_h.vkLib = nullptr;
    }

    g_h = State{};
    g_h.failed = failed;
}

int64_t chooseFormat(XrSession s) {
    if (!g.nextEnumFormats)
        return VK_FORMAT_UNDEFINED;

    std::vector<int64_t> formats;
    const auto enumerate = [&](uint32_t capacity, uint32_t* count, int64_t* values) {
        return XR_SUCCEEDED(g.nextEnumFormats(s, capacity, count, values));
    };
    if (kat::enumerate_swapchain_values(enumerate, int64_t{0}, formats) !=
        kat::SwapchainEnumeration::complete)
        return VK_FORMAT_UNDEFINED;

    return kat::select_hud_format(formats);
}

void openLaserShm(); // defined with the shm bridge below
void publishPoses(XrTime displayTime);

bool createHudBuffer(VkBufferUsageFlags usage, VkBuffer& buffer) {
    VkBufferCreateInfo info{VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO};
    info.size = KATWALK_HUD_BYTES;
    info.usage = usage;
    info.sharingMode = VK_SHARING_MODE_EXCLUSIVE;
    return g_h.vk.CreateBuffer(g_h.vkDevice, &info, nullptr, &buffer) == VK_SUCCESS;
}

enum class HostBufferMemoryResult { complete, no_memory, allocation_failed, binding_failed };

HostBufferMemoryResult allocateHudBufferMemory(VkBuffer buffer, VkDeviceMemory& memory,
                                               kat::HostMemoryPolicy policy) {
    VkMemoryRequirements requirements{};
    g_h.vk.GetBufferMemReq(g_h.vkDevice, buffer, &requirements);
    const int memory_type = findHostMemory(requirements.memoryTypeBits, policy);
    if (memory_type < 0 || requirements.size < KATWALK_HUD_BYTES)
        return HostBufferMemoryResult::no_memory;

    VkMemoryAllocateInfo info{VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO};
    info.allocationSize = requirements.size;
    info.memoryTypeIndex = static_cast<uint32_t>(memory_type);
    if (g_h.vk.AllocateMemory(g_h.vkDevice, &info, nullptr, &memory) != VK_SUCCESS)
        return HostBufferMemoryResult::allocation_failed;

    if (g_h.vk.BindBufferMemory(g_h.vkDevice, buffer, memory, 0) != VK_SUCCESS)
        return HostBufferMemoryResult::binding_failed;

    return HostBufferMemoryResult::complete;
}

void initDebugReadback() {
    // Debug readback buffer (host-visible, TRANSFER_DST): one-shot GPU->CPU copy of the
    // composited image so the actual on-GPU result can be dumped to disk and inspected.
    if (createHudBuffer(VK_BUFFER_USAGE_TRANSFER_DST_BIT, g_h.readback)) {
        if (allocateHudBufferMemory(g_h.readback, g_h.readbackMem,
                                    kat::HostMemoryPolicy::coherent_readback) !=
            HostBufferMemoryResult::complete) {
            if (g_h.readback && g_h.vk.DestroyBuffer)
                g_h.vk.DestroyBuffer(g_h.vkDevice, g_h.readback, nullptr);
            g_h.readback = VK_NULL_HANDLE;
            if (g_h.readbackMem && g_h.vk.FreeMemory)
                g_h.vk.FreeMemory(g_h.vkDevice, g_h.readbackMem, nullptr);
            g_h.readbackMem = VK_NULL_HANDLE; // optional debug readback; HUD still works
            layer_log("HUD: coherent debug readback allocation unavailable; dump disabled");
        }
    } else {
        layer_log("HUD: debug readback buffer creation failed; dump disabled");
    }
}

bool ensurePoseSpaces(XrSession s) {
    if (!g.nextCreateRefSpace)
        return false;
    if (g_h.viewSpace == XR_NULL_HANDLE) {
        XrReferenceSpaceCreateInfo si{XR_TYPE_REFERENCE_SPACE_CREATE_INFO};
        si.referenceSpaceType = XR_REFERENCE_SPACE_TYPE_VIEW;
        si.poseInReferenceSpace.orientation.w = 1.0f;
        if (XR_FAILED(g.nextCreateRefSpace(s, &si, &g_h.viewSpace))) {
            layer_log("HUD: view space failed");
            return false;
        }
    }
    if (g_h.localSpace == XR_NULL_HANDLE) {
        XrReferenceSpaceCreateInfo si{XR_TYPE_REFERENCE_SPACE_CREATE_INFO};
        si.referenceSpaceType = XR_REFERENCE_SPACE_TYPE_LOCAL;
        si.poseInReferenceSpace.orientation.w = 1.0f;
        if (XR_FAILED(g.nextCreateRefSpace(s, &si, &g_h.localSpace))) {
            layer_log("HUD: local space failed");
            return false;
        }
    }
    openPosesShm();

    return true;
}

bool createHudSwapchain(XrSession s, bool& debug_readback) {
    int64_t fmt = chooseFormat(s);
    if (!fmt) {
        layer_log("HUD: no supported RGBA8/BGRA8 swapchain format; HUD disabled");
        return false;
    }

    g_h.bgra = (fmt == VK_FORMAT_B8G8R8A8_SRGB || fmt == VK_FORMAT_B8G8R8A8_UNORM);
    {
        layer_logf(160, "HUD: chosen swapchain format=%lld bgra=%d requested %dx%d",
                      (long long)fmt, (int)g_h.bgra, KATWALK_HUD_W, KATWALK_HUD_H);
    }

    XrSwapchainCreateInfo sci{XR_TYPE_SWAPCHAIN_CREATE_INFO};
    sci.usageFlags = XR_SWAPCHAIN_USAGE_TRANSFER_DST_BIT | XR_SWAPCHAIN_USAGE_SAMPLED_BIT |
                     XR_SWAPCHAIN_USAGE_COLOR_ATTACHMENT_BIT;
    debug_readback = std::getenv("KATWALK_HUD_DUMP") != nullptr;
    if (debug_readback)
        sci.usageFlags |= XR_SWAPCHAIN_USAGE_TRANSFER_SRC_BIT;
    sci.format = fmt;
    sci.sampleCount = 1;
    sci.width = KATWALK_HUD_W;
    sci.height = KATWALK_HUD_H;
    sci.faceCount = 1;
    sci.arraySize = 1;
    sci.mipCount = 1;
    XrResult swapchain_result = g.nextCreateSwapchain(s, &sci, &g_h.swapchain);
    if (debug_readback && !g_h.swapchain &&
        (swapchain_result == XR_ERROR_FEATURE_UNSUPPORTED ||
         swapchain_result == XR_ERROR_SWAPCHAIN_FORMAT_UNSUPPORTED)) {
        layer_log("HUD: debug transfer-source swapchain unsupported; retrying without dump");
        debug_readback = false;
        sci.usageFlags &= ~XR_SWAPCHAIN_USAGE_TRANSFER_SRC_BIT;
        swapchain_result = g.nextCreateSwapchain(s, &sci, &g_h.swapchain);
    }

    if (XR_FAILED(swapchain_result) || !g_h.swapchain) {
        layer_log("HUD: create swapchain failed");
        return false;
    }

    std::vector<XrSwapchainImageVulkanKHR> images;
    const auto enumerate = [&](uint32_t capacity, uint32_t* count,
                               XrSwapchainImageVulkanKHR* values) {
        return g.nextEnumSwImages && XR_SUCCEEDED(g.nextEnumSwImages(
                                         g_h.swapchain, capacity, count,
                                         reinterpret_cast<XrSwapchainImageBaseHeader*>(values)));
    };
    const auto result = kat::enumerate_swapchain_values(
        enumerate, XrSwapchainImageVulkanKHR{XR_TYPE_SWAPCHAIN_IMAGE_VULKAN_KHR}, images);
    if (result == kat::SwapchainEnumeration::count_failed) {
        layer_log("HUD: enum images failed");
        return false;
    }

    if (result != kat::SwapchainEnumeration::complete) {
        layer_log("HUD: get images failed or returned an invalid count");
        return false;
    }

    g_h.images.resize(images.size());
    for (size_t i = 0; i < images.size(); ++i)
        g_h.images[i] = images[i].image;
    {
        layer_logf(96, "HUD: swapchain image count=%zu", images.size());
    }

    return true;
}

bool createHudCommandResources() {
    VkCommandPoolCreateInfo pci{VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO};
    pci.flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT;
    pci.queueFamilyIndex = g_h.queueFamily;
    if (g_h.vk.CreateCommandPool(g_h.vkDevice, &pci, nullptr, &g_h.cmdPool) != VK_SUCCESS)
        return false;

    VkCommandBufferAllocateInfo cbi{VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO};
    cbi.commandPool = g_h.cmdPool;
    cbi.level = VK_COMMAND_BUFFER_LEVEL_PRIMARY;
    cbi.commandBufferCount = 1;
    if (g_h.vk.AllocateCommandBuffers(g_h.vkDevice, &cbi, &g_h.cmd) != VK_SUCCESS)
        return false;

    return true;
}

bool flushHudStaging() {
    VkMappedMemoryRange range{VK_STRUCTURE_TYPE_MAPPED_MEMORY_RANGE};
    range.memory = g_h.stagingMem;
    range.offset = 0;
    range.size = VK_WHOLE_SIZE;
    return g_h.vk.FlushMappedRanges(g_h.vkDevice, 1, &range) == VK_SUCCESS;
}

bool createHudStaging() {
    if (!createHudBuffer(VK_BUFFER_USAGE_TRANSFER_SRC_BIT, g_h.staging))
        return false;

    const auto memory =
        allocateHudBufferMemory(g_h.staging, g_h.stagingMem, kat::HostMemoryPolicy::upload);
    if (memory == HostBufferMemoryResult::no_memory)
        layer_log("HUD: no host-visible memory");
    if (memory != HostBufferMemoryResult::complete)
        return false;

    // Map the entire allocation, including any padding, for whole-size flushes.
    void* map = nullptr;
    if (g_h.vk.MapMemory(g_h.vkDevice, g_h.stagingMem, 0, VK_WHOLE_SIZE, 0, &map) != VK_SUCCESS)
        return false;

    if (!map) {
        g_h.vk.UnmapMemory(g_h.vkDevice, g_h.stagingMem);
        return false;
    }

    g_h.stagingMap = (uint8_t*)map;
    makeTestPattern(g_h.stagingMap, g_h.bgra);
    if (!flushHudStaging()) {
        layer_log("HUD: flush of initial staging pattern failed");
        return false;
    }

    return true;
}

bool init(XrSession s) {
    if (!loadDeviceFns()) {
        layer_log("HUD: device proc load failed");
        return false;
    }

    g_h.vk.GetDeviceQueue(g_h.vkDevice, g_h.queueFamily, g_h.queueIndex, &g_h.queue);
    if (!g_h.queue) {
        layer_log("HUD: vkGetDeviceQueue returned a null queue");
        return false;
    }

    if (!ensurePoseSpaces(s))
        return false;

    bool debug_readback = false;
    if (!createHudSwapchain(s, debug_readback))
        return false;

    if (!createHudCommandResources())
        return false;

    if (!createHudStaging())
        return false;

    openLaserShm(); // interaction channel out (we own it)

    if (debug_readback)
        initDebugReadback();

    g_h.inited = true;
    layer_log("HUD: initialized (swapchain + Vulkan staging ready)");

    return true;
}

