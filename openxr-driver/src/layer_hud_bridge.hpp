#pragma once

enum class QueueOperationResult { complete, safe_failure, pending_failure };

bool beginHudCommands() {
    if (g_h.vk.ResetCommandBuffer(g_h.cmd, 0) != VK_SUCCESS)
        return false;

    VkCommandBufferBeginInfo bi{VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
    bi.flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT;
    if (g_h.vk.BeginCommandBuffer(g_h.cmd, &bi) != VK_SUCCESS)
        return false;

    return true;
}

bool submitHudCommands() {
    if (g_h.vk.EndCommandBuffer(g_h.cmd) != VK_SUCCESS)
        return false;

    VkSubmitInfo su{VK_STRUCTURE_TYPE_SUBMIT_INFO};
    su.commandBufferCount = 1;
    su.pCommandBuffers = &g_h.cmd;
    if (g_h.vk.QueueSubmit(g_h.queue, 1, &su, VK_NULL_HANDLE) != VK_SUCCESS)
        return false;

    return true;
}

// Copy the staging buffer into one swapchain image, transitioning its layout around the copy.
QueueOperationResult uploadTo(VkImage img) {
    if (!beginHudCommands())
        return QueueOperationResult::safe_failure;

    const auto toDst =
        kat::hud_image_barrier(img, 0, VK_ACCESS_TRANSFER_WRITE_BIT, VK_IMAGE_LAYOUT_UNDEFINED,
                               VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL);
    g_h.vk.CmdPipelineBarrier(g_h.cmd, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT,
                              VK_PIPELINE_STAGE_TRANSFER_BIT, 0, 0, nullptr, 0, nullptr, 1, &toDst);

    const auto region = kat::hud_copy_region(KATWALK_HUD_W, KATWALK_HUD_H);
    g_h.vk.CmdCopyBufferToImage(g_h.cmd, g_h.staging, img, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1,
                                &region);

    const auto toRead = kat::hud_image_barrier(
        img, VK_ACCESS_TRANSFER_WRITE_BIT, VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
        VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL);
    g_h.vk.CmdPipelineBarrier(g_h.cmd, VK_PIPELINE_STAGE_TRANSFER_BIT,
                              VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT, 0, 0, nullptr, 0,
                              nullptr, 1, &toRead);

    if (!submitHudCommands())
        return QueueOperationResult::safe_failure;

    const VkResult idle = g_h.vk.QueueWaitIdle(g_h.queue);
    if (idle == VK_SUCCESS)
        return QueueOperationResult::complete;

    if (idle == VK_ERROR_DEVICE_LOST)
        return QueueOperationResult::safe_failure;

    layer_logf(128, "HUD: upload queue did not reach idle (%d); staging use is not yet safe",
                  static_cast<int>(idle));
    return QueueOperationResult::pending_failure;
}

kat::HudFrameReader g_hudReader{"/tmp/katwalk/hud"};
kat::FrameOutput<KatLaser> g_laser_output{"/tmp/katwalk", "laser"};
uint32_t g_laserSeq = 0;

void openLaserShm() {
    if (g_laser_output.open())
        layer_log("HUD: laser output ready (katwalk/laser)");
}

bool g_laser_write_failed = false;

void laserEvent(uint32_t event, uint32_t button, float px, float py, uint32_t onPanel) {
    if (++g_laserSeq == 0)
        ++g_laserSeq;

    const KatLaser frame{g_laserSeq, event, button, px, py, onPanel};
    const bool written = g_laser_output.publish(frame);

    if (!written && !g_laser_write_failed)
        layer_log("HUD: laser output unavailable");
    else if (written && g_laser_write_failed)
        layer_log("HUD: laser output recovered");

    g_laser_write_failed = !written;
}

// Publish OpenXR head pose and yaw for the locomotion daemon.
kat::FrameOutput<KatPoses> g_poses_output{"/tmp/katwalk", "poses"};
KatPoses g_pose_frame{};
uint32_t g_posesSeq = 0;
bool g_pose_write_failed = false;

void openPosesShm() {
    if (g_poses_output.open())
        layer_log("HUD: poses output ready (katwalk/poses)");
}

void writeRow34(float* dst, const XrPosef& p) { // 3x4 [R|t], row-major
    float x = p.orientation.x;
    float y = p.orientation.y;
    float z = p.orientation.z;
    float w = p.orientation.w;
    dst[0] = 1 - 2 * (y * y + z * z);
    dst[1] = 2 * (x * y - w * z);
    dst[2] = 2 * (x * z + w * y);
    dst[3] = p.position.x;
    dst[4] = 2 * (x * y + w * z);
    dst[5] = 1 - 2 * (x * x + z * z);
    dst[6] = 2 * (y * z - w * x);
    dst[7] = p.position.y;
    dst[8] = 2 * (x * z - w * y);
    dst[9] = 2 * (y * z + w * x);
    dst[10] = 1 - 2 * (x * x + y * y);
    dst[11] = p.position.z;
}

void publishPoses(XrTime displayTime) {
    if (!g.nextLocateSpace || g_h.viewSpace == XR_NULL_HANDLE)
        return;

    XrSpaceLocation lv{XR_TYPE_SPACE_LOCATION};
    if (XR_FAILED(g.nextLocateSpace(g_h.viewSpace, g_h.localSpace, displayTime, &lv)))
        return;

    bool ok = (lv.locationFlags & required_pose_flags) == required_pose_flags;
    g_pose_frame.hmd_valid = ok ? 1u : 0u;
    if (ok) {
        writeRow34(g_pose_frame.hmd, lv.pose);
        // yaw with the same convention the OpenVR reader used: atan2(R02, R22)
        float x = lv.pose.orientation.x;
        float y = lv.pose.orientation.y;
        float z = lv.pose.orientation.z;
        float w = lv.pose.orientation.w;
        g_pose_frame.hmd_yaw_deg =
            std::atan2(2 * (x * z + w * y), 1 - 2 * (x * x + y * y)) * 180.f / 3.14159265f;
    }

    g_pose_frame.lctrl_valid = 0; // controller slots reserved; the daemon only needs yaw today
    g_pose_frame.rctrl_valid = 0;
    g_pose_frame.recenter_seq = g_recenterSeq.load(std::memory_order_relaxed);
    if (++g_posesSeq == 0)
        ++g_posesSeq;

    g_pose_frame.seq = g_posesSeq;
    const bool written = g_poses_output.publish(g_pose_frame);

    if (!written && !g_pose_write_failed)
        layer_log("HUD: pose output unavailable");
    else if (written && g_pose_write_failed)
        layer_log("HUD: pose output recovered");

    g_pose_write_failed = !written;
}

// Write an RGBA buffer to a binary PPM (P6, RGB) so it can be inspected off-headset.
bool writePPM(const std::string& path, const uint8_t* rgba, int w, int h, bool bgra) {
    kat::safety::UniqueFile f(std::fopen(path.c_str(), "wb"));
    if (!f || !rgba || w <= 0 || h <= 0)
        return false;

    const auto pixels =
        kat::safety::checked_mul(static_cast<std::size_t>(w), static_cast<std::size_t>(h));
    const auto bytes = kat::safety::checked_mul(pixels, std::size_t{4});
    (void)bytes;
    if (std::fprintf(f.get(), "P6\n%d %d\n255\n", w, h) < 0)
        return false;

    for (std::size_t i = 0; i < pixels; ++i) {
        const uint8_t* p = rgba + i * 4;
        uint8_t rgb[3];
        if (bgra) {
            rgb[0] = p[2];
            rgb[1] = p[1];
            rgb[2] = p[0];
        } else {
            rgb[0] = p[0];
            rgb[1] = p[1];
            rgb[2] = p[2];
        }

        if (std::fwrite(rgb, 1, 3, f.get()) != 3)
            return false;
    }

    if (std::fflush(f.get()) != 0)
        return false;

    return f.close() == 0;
}

QueueOperationResult saveReadbackPixels() {
    void* map = nullptr;
    if (g_h.vk.MapMemory(g_h.vkDevice, g_h.readbackMem, 0, KATWALK_HUD_BYTES, 0, &map) !=
        VK_SUCCESS)
        return QueueOperationResult::safe_failure;

    if (!map) {
        g_h.vk.UnmapMemory(g_h.vkDevice, g_h.readbackMem);
        return QueueOperationResult::safe_failure;
    }

    bool written = false;
    try {
        (void)kat::safety::ensure_owned_directory("/tmp/katwalk");
        written = writePPM("/tmp/katwalk/hud-gpu.ppm", static_cast<const uint8_t*>(map),
                           KATWALK_HUD_W, KATWALK_HUD_H, g_h.bgra);
    } catch (...) {
        g_h.vk.UnmapMemory(g_h.vkDevice, g_h.readbackMem);
        return QueueOperationResult::safe_failure;
    }

    g_h.vk.UnmapMemory(g_h.vkDevice, g_h.readbackMem);
    if (written) {
        g_h.dumped = true;
        layer_log("HUD: wrote GPU readback dump hud-gpu.ppm");
    } else {
        layer_log("HUD: GPU readback dump could not be written");
    }

    return QueueOperationResult::complete;
}

// One-shot: copy the just-composited image back to the readback buffer and dump it to
// <katwalk>/hud-gpu.ppm, so the ACTUAL on-GPU result (not just our source pattern) can be
// inspected. img is in COLOR_ATTACHMENT_OPTIMAL on entry; we restore that layout for release.
QueueOperationResult readbackDump(VkImage img) {
    if (g_h.dumped || !g_h.readback || !g_h.vk.CmdCopyImageToBuffer) {
        g_h.dumped = true;
        return QueueOperationResult::complete;
    }

    if (!beginHudCommands())
        return QueueOperationResult::safe_failure;

    const auto toSrc = kat::hud_image_barrier(
        img, VK_ACCESS_TRANSFER_WRITE_BIT | VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
        VK_ACCESS_TRANSFER_READ_BIT, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL,
        VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL);
    g_h.vk.CmdPipelineBarrier(
        g_h.cmd, VK_PIPELINE_STAGE_TRANSFER_BIT | VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT,
        VK_PIPELINE_STAGE_TRANSFER_BIT, 0, 0, nullptr, 0, nullptr, 1, &toSrc);

    const auto region = kat::hud_copy_region(KATWALK_HUD_W, KATWALK_HUD_H);
    g_h.vk.CmdCopyImageToBuffer(g_h.cmd, img, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, g_h.readback, 1,
                                &region);

    // Coherent memory needs no invalidate, but GPU writes must be visible to host reads.
    VkBufferMemoryBarrier hostRead{VK_STRUCTURE_TYPE_BUFFER_MEMORY_BARRIER};
    hostRead.srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT;
    hostRead.dstAccessMask = VK_ACCESS_HOST_READ_BIT;
    hostRead.srcQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
    hostRead.dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
    hostRead.buffer = g_h.readback;
    hostRead.offset = 0;
    hostRead.size = VK_WHOLE_SIZE;
    g_h.vk.CmdPipelineBarrier(g_h.cmd, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_HOST_BIT,
                              0, 0, nullptr, 1, &hostRead, 0, nullptr);

    const auto back = kat::hud_image_barrier(
        img, VK_ACCESS_TRANSFER_READ_BIT, VK_ACCESS_COLOR_ATTACHMENT_WRITE_BIT,
        VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL);
    g_h.vk.CmdPipelineBarrier(g_h.cmd, VK_PIPELINE_STAGE_TRANSFER_BIT,
                              VK_PIPELINE_STAGE_COLOR_ATTACHMENT_OUTPUT_BIT, 0, 0, nullptr, 0,
                              nullptr, 1, &back);

    if (!submitHudCommands())
        return QueueOperationResult::safe_failure;

    const VkResult idle = g_h.vk.QueueWaitIdle(g_h.queue);
    if (idle == VK_ERROR_DEVICE_LOST)
        return QueueOperationResult::safe_failure;

    if (idle != VK_SUCCESS) {
        layer_logf(128, "HUD: readback queue did not reach idle (%d); retaining acquired image",
                      static_cast<int>(idle));
        return QueueOperationResult::pending_failure;
    }

    return saveReadbackPixels();
}

// Called with g_hmtx held; preserve acquired/waited flags for cleanup on failure.
bool acquireHudImage(uint32_t& image_index) {
    if (!g.nextAcquireImage || !g.nextWaitImage || !g.nextReleaseImage) {
        g_h.failed = true;
        layer_log("HUD: swapchain image dispatch is incomplete; disabling HUD");
        return false;
    }

    XrSwapchainImageAcquireInfo acquire_info{XR_TYPE_SWAPCHAIN_IMAGE_ACQUIRE_INFO};
    if (XR_FAILED(g.nextAcquireImage(g_h.swapchain, &acquire_info, &image_index))) {
        layer_log("HUD: acquireImage FAILED");
        return false;
    }

    g_h.swapchainImageAcquired = true;
    g_h.swapchainImageWaited = false;
    g_h.acquiredImageIndex = image_index;
    if (image_index >= g_h.images.size()) {
        g_h.failed = true;
        layer_log("HUD: runtime returned an out-of-range swapchain image index");
        return false;
    }

    XrSwapchainImageWaitInfo wait_info{XR_TYPE_SWAPCHAIN_IMAGE_WAIT_INFO};
    wait_info.timeout = XR_INFINITE_DURATION;
    if (XR_FAILED(g.nextWaitImage(g_h.swapchain, &wait_info))) {
        g_h.failed = true;
        layer_log("HUD: waitImage FAILED - HUD disabled");
        return false;
    }

    g_h.swapchainImageWaited = true;

    return true;
}

bool refreshHudStaging(bool& needs_upload) {
    // Upload only when the content changes. The HUD is a regular-file ABI; use
    // positioned reads plus the seq_start/seq_end consistency check rather than
    // mmap so an overlay restart or file truncation cannot SIGBUS the render thread.
    // The reader keeps its descriptor and checks path identity periodically.
    needs_upload = !g_h.uploaded || g_h.pending_upload;
    if (g_h.stagingMap) {
        std::uint32_t sequence = 0;
        const std::span<std::byte> staging(reinterpret_cast<std::byte*>(g_h.stagingMap),
                                           KATWALK_HUD_BYTES);
        if (g_hudReader.read_new_frame(staging, sequence)) {
            if (g_h.bgra)
                for (size_t i = 0; i < KATWALK_HUD_BYTES; i += 4)
                    std::swap(g_h.stagingMap[i], g_h.stagingMap[i + 2]);
            if (!flushHudStaging()) {
                g_h.failed = true;
                layer_log("HUD: staging flush failed; disabling HUD uploads");
                return false;
            }

            g_h.pending_upload = true;
            needs_upload = true;
        }
    }

    return true;
}

// Called with g_hmtx held. A false result skips the HUD for this frame.
bool updateHudImage() {
    bool needs_upload = false;
    if (!refreshHudStaging(needs_upload))
        return false;

    if (!needs_upload)
        return true;

    uint32_t image_index = 0;
    if (!acquireHudImage(image_index))
        return false;

    const QueueOperationResult upload = uploadTo(g_h.images[image_index]);
    if (upload == QueueOperationResult::pending_failure) {
        g_h.failed = true;
        layer_log("HUD: upload completion is unconfirmed; retaining image and disabling HUD");
        return false;
    }

    if (upload == QueueOperationResult::safe_failure) {
        g_h.failed = true;
        layer_log("HUD: upload failed; disabling HUD");
        (void)releaseAcquiredSwapchainImage();
        return false;
    }

    if (std::getenv("KATWALK_HUD_DUMP")) {
        const QueueOperationResult dump = readbackDump(g_h.images[image_index]);
        if (dump == QueueOperationResult::pending_failure) {
            g_h.failed = true;
            layer_log("HUD: readback completion is unconfirmed; retaining image and disabling HUD");
            return false;
        }
        if (dump == QueueOperationResult::safe_failure) {
            g_h.dumped = true;
            layer_log("HUD: debug readback failed; dump disabled");
        }
    }

    if (!releaseAcquiredSwapchainImage()) {
        g_h.failed = true;
        layer_log("HUD: image release failed; disabling HUD and retaining cleanup state");
        return false;
    }

    g_h.uploaded = true;
    g_h.pending_upload = false;

    return true;
}

