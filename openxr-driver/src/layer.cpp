// OpenXR API layer for treadmill input and the wrist HUD.
// OpenXR has no treadmill device role. This layer merges fresh walk input into
// the game's resolved left-hand movement actions and leaves other inputs alone.
// The Vulkan HUD submits a separate composition quad without drawing into the
// game's render target. DISABLE_KATWALK_XR_LAYER=1 disables the entire layer.

#define XR_USE_GRAPHICS_API_VULKAN
#include <vulkan/vulkan.h>

#include <openxr.h>
#include <openxr_platform.h>
#include <openxr_loader_negotiation.h>

#include "katwalk_shm.h"
#include "hud_frame_reader.hpp"
#include "layer_log.hpp"
#include "frame_output.hpp"
#include "walk_input.hpp"
#include "vr_input_paths.hpp"
#include "walk_merge.hpp"
#include "movement_binding.hpp"
#include "output_status.hpp"
#include "vulkan_hud_policy.hpp"
#include "swapchain_enumeration.hpp"
#include "safety.hpp"

#ifndef KATWALK_VERSION
#define KATWALK_VERSION "0.0.0-dev" // normally injected by the Makefile from VERSION
#endif

// All native producers and consumers must agree on the file ABI.
static_assert(sizeof(KatInput) == 16, "KatInput layout drifted");
static_assert(sizeof(KatHud) == 76, "KatHud layout drifted");
static_assert(sizeof(KatLaser) == 24, "KatLaser layout drifted");
static_assert(sizeof(KatPoses) == 168, "KatPoses layout drifted");

#include <atomic>
#include <cmath>
#include <cstdarg>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <cstdlib>
#include <fstream>
#include <mutex>
#include <optional>
#include <set>
#include <map>
#include <string>
#include <vector>

#include <dlfcn.h>
#include <fcntl.h>
#include <pwd.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>

#if defined(__GNUC__)
#define KAT_EXPORT extern "C" __attribute__((visibility("default")))
#else
#define KAT_EXPORT extern "C"
#endif

namespace {

#include "layer_input.hpp"

// Borrow the application's Vulkan handles to submit a wrist quad in xrEndFrame.
// Non-Vulkan sessions keep locomotion support without the HUD.

namespace hud {
#include "layer_hud_state.hpp"

#include "layer_hud_vulkan.hpp"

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

struct LaserHit {
    float x = -1.f;
    float y = -1.f;
    uint32_t on_panel = 0;
};

LaserHit intersectHudPanel(const XrPosef& panelW, const XrSpaceLocation& la) {
    XrVector3f ax = qrot(panelW.orientation, {1, 0, 0});
    XrVector3f ay = qrot(panelW.orientation, {0, 1, 0});
    XrVector3f an = qrot(panelW.orientation, {0, 0, 1});
    XrVector3f ro = la.pose.position;
    XrVector3f rd = qrot(la.pose.orientation, {0, 0, -1}); // aim ray = -Z
    XrVector3f rel{panelW.position.x - ro.x, panelW.position.y - ro.y, panelW.position.z - ro.z};
    float denom = rd.x * an.x + rd.y * an.y + rd.z * an.z;
    LaserHit hit_result;
    if (std::fabs(denom) > ray_parallel_epsilon) {
        float t = (rel.x * an.x + rel.y * an.y + rel.z * an.z) / denom;
        if (t > min_laser_distance_m && t < max_laser_distance_m) {
            XrVector3f hit{ro.x + rd.x * t - panelW.position.x, ro.y + rd.y * t - panelW.position.y,
                           ro.z + rd.z * t - panelW.position.z};
            float hw = g_cfg.width * 0.5f;
            float hh = hw * (float)KATWALK_HUD_H / (float)KATWALK_HUD_W;
            float u = hit.x * ax.x + hit.y * ax.y + hit.z * ax.z; // meters along panel X
            float v = hit.x * ay.x + hit.y * ay.y + hit.z * ay.z; // meters along panel Y (up)
            if (u >= -hw && u <= hw && v >= -hh && v <= hh) {
                hit_result.on_panel = 1;
                hit_result.x = (u / hw * 0.5f + 0.5f) * KATWALK_HUD_W;
                hit_result.y = (0.5f - v / hh * 0.5f) * KATWALK_HUD_H; // image y grows downward
            }
        }
    }

    return hit_result;
}

void updateHudDrag(bool sqz, uint32_t onPanel, const XrPosef& panelW, const XrSpaceLocation& la,
                   bool anchorOk, const XrSpaceLocation& locW) {
    // Hold grip to move the panel, then release to save its placement.
    if (sqz && !g_hand.lastSqz && onPanel && !g_hand.dragging && !g_cfg.locked) {
        // capture the panel pose relative to the pointing hand: panel = aim o dragOff
        XrQuaternionf qi = qconj(la.pose.orientation);
        XrVector3f d{panelW.position.x - la.pose.position.x, panelW.position.y - la.pose.position.y,
                     panelW.position.z - la.pose.position.z};
        g_hand.dragOff.orientation = qmul(qi, panelW.orientation);
        g_hand.dragOff.position = qrot(qi, d);
        g_hand.dragging = true;
        layer_log("HUD: drag start");
    } else if (!sqz && g_hand.lastSqz && g_hand.dragging) {
        g_hand.dragging = false;
        if (anchorOk) { // re-anchor: panel pose relative to the wrist, persisted to conf
            XrQuaternionf qi = qconj(locW.pose.orientation);
            XrVector3f d{panelW.position.x - locW.pose.position.x,
                         panelW.position.y - locW.pose.position.y,
                         panelW.position.z - locW.pose.position.z};
            XrVector3f off = qrot(qi, d);
            float rx;
            float ry;
            float rz;
            eulerXYZFromQuat(qmul(qi, panelW.orientation), rx, ry, rz);
            writeConfPose(off, rx, ry, rz);
        } else
            layer_log("HUD: drag end but wrist not tracked - placement NOT saved");
    }
}

// Called with g_hmtx held, after the panel's local-space pose is resolved.
void updateLaser(XrSession s, XrTime displayTime, const XrPosef& panelW, bool anchorOk,
                 const XrSpaceLocation& locW) {
    XrSpace aim = g_hand.aimSpace[pointing_hand_index()]; // opposite of the anchor hand
    if (aim == XR_NULL_HANDLE || !g.nextGetBool)
        return;

    XrSpaceLocation la{XR_TYPE_SPACE_LOCATION};
    if (XR_FAILED(g.nextLocateSpace(aim, g_h.localSpace, displayTime, &la)) ||
        (la.locationFlags & required_pose_flags) != required_pose_flags)
        return;
    const LaserHit hit = intersectHudPanel(panelW, la);
    const float px = hit.x;
    const float py = hit.y;
    const uint32_t onPanel = hit.on_panel;
    auto getb = [&](XrAction a) {
        XrActionStateGetInfo gi{XR_TYPE_ACTION_STATE_GET_INFO};
        gi.action = a;
        gi.subactionPath = g_hand.hands[pointing_hand_index()];
        XrActionStateBoolean st{XR_TYPE_ACTION_STATE_BOOLEAN};

        return XR_SUCCEEDED(g.nextGetBool(s, &gi, &st)) && st.isActive && st.currentState;
    };
    bool trig = getb(g_hand.trigBool);
    bool sqz = getb(g_hand.sqzBool);
    if (trig != g_hand.lastTrig)
        laserEvent(trig ? KATWALK_LASER_DOWN : KATWALK_LASER_UP, KATWALK_BTN_TRIGGER, px, py,
                   onPanel);
    else if (sqz != g_hand.lastSqz)
        laserEvent(sqz ? KATWALK_LASER_DOWN : KATWALK_LASER_UP, KATWALK_BTN_GRIP, px, py, onPanel);
    else if (onPanel)
        laserEvent(KATWALK_LASER_MOVE, KATWALK_BTN_TRIGGER, px, py, onPanel);

    updateHudDrag(sqz, onPanel, panelW, la, anchorOk, locW);

    g_hand.lastTrig = trig;
    g_hand.lastSqz = sqz;
    static uint32_t ldbg = 0; // 1/s: is the ray/button pipeline alive at all?
    if ((ldbg++ % diagnostic_interval_frames) == 0) {
        layer_logf(128, "HUD: laser aim_ok=1 on_panel=%u px=%.0f,%.0f trig=%d sqz=%d seq=%u", onPanel,
                      px, py, (int)trig, (int)sqz, g_laserSeq);
    }
}

// Visibility is evaluated under g_hmtx, before resolving the local-space panel.
bool updateHudVisibility(XrSpace grip, XrTime displayTime) {
    XrSpaceLocation loc{XR_TYPE_SPACE_LOCATION};
    if (XR_FAILED(g.nextLocateSpace(grip, g_h.viewSpace, displayTime, &loc)))
        return false;

    bool tracked = (loc.locationFlags & required_pose_flags) == required_pose_flags;

    bool target = g_hand.visible;
    XrPosef panel{};
    if (tracked) {
        // panel pose = grip pose composed with the configured forearm offset (in VIEW space)
        XrQuaternionf qoff = qeulerXYZ(g_cfg.rotdeg[0], g_cfg.rotdeg[1], g_cfg.rotdeg[2]);
        panel.orientation = qmul(loc.pose.orientation, qoff);
        XrVector3f o = qrot(loc.pose.orientation, {g_cfg.off[0], g_cfg.off[1], g_cfg.off[2]});
        panel.position = {loc.pose.position.x + o.x, loc.pose.position.y + o.y,
                          loc.pose.position.z + o.z};

        // facing gate: show when the panel's front (+Z) points at the face (VIEW-space origin)
        float dist =
            std::sqrt(panel.position.x * panel.position.x + panel.position.y * panel.position.y +
                      panel.position.z * panel.position.z);
        XrVector3f n = qrot(panel.orientation, {0, 0, 1});
        float facing = 0.f;
        if (dist > min_facing_distance_m)
            facing =
                -(n.x * panel.position.x + n.y * panel.position.y + n.z * panel.position.z) / dist;
        if (facing > g_cfg.faceShow && dist < g_cfg.maxDist)
            target = true;
        else if (facing < g_cfg.faceHide || dist > g_cfg.maxDist + 0.10f)
            target = false;
        // between the thresholds: keep the current decision (hysteresis)
    }
    // a lost pose keeps the last decision; gate flips only after `hold` consistent frames
    if (target != g_hand.visible) {
        if (++g_hand.holdCnt >= g_cfg.hold) {
            g_hand.visible = target;
            g_hand.holdCnt = 0;
        }
    } else
        g_hand.holdCnt = 0;
    if (g_hand.dragging) {
        g_hand.visible = true;
        g_hand.holdCnt = 0;
    } // never hide mid-drag

    // Periodic visibility diagnostics.
    static uint32_t dbgN = 0;
    if ((dbgN++ % diagnostic_interval_frames) == 0) {
        layer_logf(192,
                   "HUD: gate flags=0x%llx tracked=%d visible=%d always=%d pos=%.2f,%.2f,%.2f "
                   "syncs/s=%u",
                   (unsigned long long)loc.locationFlags, (int)tracked, (int)g_hand.visible,
                   g_cfg.always, panel.position.x, panel.position.y, panel.position.z,
                   g_syncCalls.exchange(0, std::memory_order_relaxed));
    }

    if (!(g_hand.visible || g_cfg.always || g_hand.dragging) || (!tracked && !g_hand.dragging))
        return false;

    return true;
}

bool locateHudPanel(XrSpace grip, XrTime displayTime, XrSpaceLocation& locW, bool& anchorOk,
                    XrPosef& panelW) {
    anchorOk = XR_SUCCEEDED(g.nextLocateSpace(grip, g_h.localSpace, displayTime, &locW)) &&
               (locW.locationFlags & required_pose_flags) == required_pose_flags;
    if (!anchorOk && !g_hand.dragging)
        return false;

    XrQuaternionf qoffW = qeulerXYZ(g_cfg.rotdeg[0], g_cfg.rotdeg[1], g_cfg.rotdeg[2]);
    if (anchorOk) {
        panelW.orientation = qmul(locW.pose.orientation, qoffW);
        XrVector3f oW = qrot(locW.pose.orientation, {g_cfg.off[0], g_cfg.off[1], g_cfg.off[2]});
        panelW.position = {locW.pose.position.x + oW.x, locW.pose.position.y + oW.y,
                           locW.pose.position.z + oW.z};
    }

    if (g_hand.dragging) { // panel rides the pointing hand while grip is held
        XrSpace aimD = g_hand.aimSpace[pointing_hand_index()];
        XrSpaceLocation lad{XR_TYPE_SPACE_LOCATION};
        if (aimD != XR_NULL_HANDLE &&
            XR_SUCCEEDED(g.nextLocateSpace(aimD, g_h.localSpace, displayTime, &lad)) &&
            (lad.locationFlags & required_pose_flags) == required_pose_flags) {
            panelW.orientation = qmul(lad.pose.orientation, g_hand.dragOff.orientation);
            XrVector3f dp = qrot(lad.pose.orientation, g_hand.dragOff.position);
            panelW.position = {lad.pose.position.x + dp.x, lad.pose.position.y + dp.y,
                               lad.pose.position.z + dp.z};
        } else if (!anchorOk)
            return false; // neither hand located this frame
    }

    return true;
}

void makeHudQuad(const XrPosef& panelW, PreparedFrame& out) {
    out.has_quad = true;
    XrCompositionLayerQuad& quad = out.quad;
    quad = XrCompositionLayerQuad{XR_TYPE_COMPOSITION_LAYER_QUAD};
    quad.layerFlags = XR_COMPOSITION_LAYER_BLEND_TEXTURE_SOURCE_ALPHA_BIT;
    quad.space = g_h.localSpace; // world space (see localSpace comment)
    quad.eyeVisibility = XR_EYE_VISIBILITY_BOTH;
    quad.subImage.swapchain = g_h.swapchain;
    quad.subImage.imageRect.offset = {0, 0};
    quad.subImage.imageRect.extent = {KATWALK_HUD_W, KATWALK_HUD_H};
    quad.subImage.imageArrayIndex = 0;
    quad.pose = panelW; // world-space panel pose riding the grip
    quad.size = {g_cfg.width, g_cfg.width * (float)KATWALK_HUD_H / (float)KATWALK_HUD_W};

    static uint64_t submitted = 0;
    if (submitted == 0) {
        layer_logf(160, "HUD: FIRST quad returned (space=LOCAL pos %.2f %.2f %.2f size %.2fx%.2f m)",
                      quad.pose.position.x, quad.pose.position.y, quad.pose.position.z,
                      quad.size.width, quad.size.height);
    }

    if ((++submitted % submission_report_frames) ==
        0) { // ~ every 5-10 s: confirms it keeps submitting
        layer_logf(64, "HUD: %llu quads submitted so far",
                      (unsigned long long)submitted);
    }
}

void destroyLocked() {
    destroySessionState(false);
    for (int hand = 0; hand < hand_count; ++hand) {
        if (g_hand.gripSpace[hand] && g.nextDestroySpace)
            (void)g.nextDestroySpace(g_hand.gripSpace[hand]);
        if (g_hand.aimSpace[hand] && g.nextDestroySpace)
            (void)g.nextDestroySpace(g_hand.aimSpace[hand]);
        g_hand.gripSpace[hand] = XR_NULL_HANDLE;
        g_hand.aimSpace[hand] = XR_NULL_HANDLE;
    }
    g_hand.attached = false;
    g_hand.visible = false;
    g_hand.holdCnt = 0;
    g_hand.lastTrig = false;
    g_hand.lastSqz = false;
    g_hand.dragging = false;
    g_hand.dragOff = {};
}

void destroy() {
    std::lock_guard<std::mutex> lk(g_hmtx);
    destroyLocked();
}

void destroyInstance() {
    std::lock_guard<std::mutex> lk(g_hmtx);
    destroyLocked();
    if (g_hand.actionSet && g.nextDestroyActionSet)
        (void)g.nextDestroyActionSet(g_hand.actionSet);
    g_hand = HandState{};
    g_hudReader.close();
    g_laser_output.close();
    g_poses_output.close();
    g_pose_frame = {};
    g_laser_write_failed = false;
    g_pose_write_failed = false;
}

void prepareFrame(XrSession s, XrTime displayTime, PreparedFrame& out) {
    std::lock_guard<std::mutex> lk(g_hmtx);
    if (s != g_h.session)
        return;

    (void)ensurePoseSpaces(s);
    publishPoses(displayTime); // HMD pose/yaw for the daemon - even while the panel is hidden

    if (!g_h.vkOk || g_h.failed)
        return;

    if (!g_h.inited && !init(s)) {
        layer_log("HUD: partial initialization failed; releasing all acquired resources");
        destroySessionState(true);
        return;
    }

    if ((g_cfgPoll++ % config_poll_frames) == 0)
        loadCfg(); // live placement tuning (~1 Hz check)

    XrSpace grip = g_hand.gripSpace[g_cfg.hand ? right_hand : left_hand];
    if (!g_hand.attached || grip == XR_NULL_HANDLE || !g.nextLocateSpace)
        return;

    if (!updateHudVisibility(grip, displayTime))
        return;

    XrSpaceLocation locW{XR_TYPE_SPACE_LOCATION};
    bool anchorOk = false;
    XrPosef panelW{};
    if (!locateHudPanel(grip, displayTime, locW, anchorOk, panelW))
        return;

    if (!updateHudImage())
        return;

    updateLaser(s, displayTime, panelW, anchorOk, locW);

    makeHudQuad(panelW, out);
}

} // namespace hud


XRAPI_ATTR XrResult XRAPI_CALL katwalk_xrCreateSession(XrInstance instance,
                                                       const XrSessionCreateInfo* ci,
                                                       XrSession* session) {
    XrResult r = g.nextCreateSession ? g.nextCreateSession(instance, ci, session)
                                     : XR_ERROR_FUNCTION_UNSUPPORTED;
    if (XR_SUCCEEDED(r) && session)
        hud::onSessionCreated(*session, ci);
    return r;
}

XRAPI_ATTR XrResult XRAPI_CALL katwalk_xrEndFrame(XrSession session,
                                                  const XrFrameEndInfo* frameEndInfo) {
    hud::PreparedFrame prepared{};
    if (frameEndInfo)
        hud::prepareFrame(session, frameEndInfo->displayTime, prepared);
    const XrCompositionLayerBaseHeader* quad =
        prepared.has_quad ? (const XrCompositionLayerBaseHeader*)&prepared.quad : nullptr;
    static uint32_t dbgN = 0;
    bool dbg = (dbgN++ % hud::diagnostic_interval_frames) ==
               0; // 1/s: what the app submits + whether we appended
    if (quad && frameEndInfo && g.nextEndFrame) {
        std::vector<const XrCompositionLayerBaseHeader*> layers(
            frameEndInfo->layers, frameEndInfo->layers + frameEndInfo->layerCount);
        layers.push_back(quad);
        XrFrameEndInfo ni = *frameEndInfo;
        ni.layerCount = (uint32_t)layers.size();
        ni.layers = layers.data();
        XrResult res = g.nextEndFrame(session, &ni);
        if (dbg) {
            layer_logf(128, "HUD: endFrame app_layers=%u type0=%d + quad -> res=%d",
                          frameEndInfo->layerCount,
                          frameEndInfo->layerCount ? (int)frameEndInfo->layers[0]->type : -1,
                          (int)res);
        }

        return res;
    }

    if (dbg && frameEndInfo) {
        layer_logf(128, "HUD: endFrame app_layers=%u NO quad appended",
                      frameEndInfo->layerCount);
    }

    return g.nextEndFrame ? g.nextEndFrame(session, frameEndInfo) : XR_ERROR_FUNCTION_UNSUPPORTED;
}

XRAPI_ATTR XrResult XRAPI_CALL katwalk_xrDestroySession(XrSession session) {
    hud::destroy();
    invalidateMovementBindings();
    g_xrOutput.close();

    return g.nextDestroySession ? g.nextDestroySession(session) : XR_SUCCESS;
}

XRAPI_ATTR XrResult XRAPI_CALL katwalk_xrSuggestInteractionProfileBindings(
    XrInstance instance, const XrInteractionProfileSuggestedBinding* sb) {
    if (!g.nextSuggest)
        return XR_ERROR_FUNCTION_UNSUPPORTED;

    const XrResult r =
        (g_hudEnabled && sb) ? hud::suggestWithOurs(instance, sb) : g.nextSuggest(instance, sb);
    if (r == XR_SUCCESS && sb && g.nextPathToString) {
        std::lock_guard<std::mutex> lk(g_mtx);
        g_boundMovement.clear();
        for (uint32_t i = 0; i < sb->countSuggestedBindings; ++i) {
            const auto& entry = sb->suggestedBindings[i];
            char buf[XR_MAX_PATH_LENGTH]{};
            uint32_t len = 0;
            if (g.nextPathToString(instance, entry.binding, sizeof(buf), &len, buf) == XR_SUCCESS)
                g_suggestedMovement[entry.action].add(buf);
            else
                g_suggestedMovement[entry.action].other_left = true;
        }
    }

    return r;
}

XRAPI_ATTR XrResult XRAPI_CALL
katwalk_xrAttachSessionActionSets(XrSession session, const XrSessionActionSetsAttachInfo* ai) {
    const XrResult r = (g_hudEnabled && ai)
                           ? hud::attachWithOurs(session, ai)
                           : (g.nextAttachActionSets ? g.nextAttachActionSets(session, ai)
                                                     : XR_ERROR_FUNCTION_UNSUPPORTED);
    if (r == XR_SUCCESS)
        invalidateMovementBindings();
    return r;
}

XRAPI_ATTR XrResult XRAPI_CALL katwalk_xrSyncActions(XrSession session,
                                                     const XrActionsSyncInfo* si) {
    if (g_hudEnabled && si)
        return hud::syncWithOurs(session, si);

    return g.nextSyncActions ? g.nextSyncActions(session, si) : XR_ERROR_FUNCTION_UNSUPPORTED;
}

XRAPI_ATTR XrResult XRAPI_CALL katwalk_xrGetActionStateVector2f(
    XrSession session, const XrActionStateGetInfo* action_info, XrActionStateVector2f* state) {
    const XrResult result =
        g.nextGetV2f ? g.nextGetV2f(session, action_info, state) : XR_ERROR_FUNCTION_UNSUPPORTED;
    if (result != XR_SUCCESS || !action_info || !state)
        return result;

    if (!state->isActive || movementAxis(session, *action_info, false) != kat::MovementAxis::Vector)
        return result;

    float walk_x = 0;
    float walk_y = 0;
    bool injected = false;
    if (readWalk(walk_x, walk_y)) {
        if (kat::merge_walk_axis(walk_x, state->currentState.x)) {
            injected = true;
        } else
            walk_x = 0;
        if (kat::merge_walk_axis(walk_y, state->currentState.y)) {
            injected = true;
        } else
            walk_y = 0;
    }

    reportInjectedMovement(*action_info, state->changedSinceLastSync, injected,
                           injected ? walk_x : 0, injected ? walk_y : 0);

    return result;
}

XRAPI_ATTR XrResult XRAPI_CALL katwalk_xrGetActionStateFloat(
    XrSession session, const XrActionStateGetInfo* action_info, XrActionStateFloat* state) {
    const XrResult result = g.nextGetFloat ? g.nextGetFloat(session, action_info, state)
                                           : XR_ERROR_FUNCTION_UNSUPPORTED;
    if (result != XR_SUCCESS || !action_info || !state || !state->isActive)
        return result;

    const auto axis = movementAxis(session, *action_info, true);
    if (axis != kat::MovementAxis::X && axis != kat::MovementAxis::Y)
        return result;

    float walk_x = 0;
    float walk_y = 0;
    bool injected = false;
    if (readWalk(walk_x, walk_y)) {
        const float value = axis == kat::MovementAxis::X ? walk_x : walk_y;
        injected = kat::merge_walk_axis(value, state->currentState);
    }

    reportInjectedMovement(*action_info, state->changedSinceLastSync, injected,
                           injected && axis == kat::MovementAxis::X ? walk_x : 0,
                           injected && axis == kat::MovementAxis::Y ? walk_y : 0);
    return result;
}

XRAPI_ATTR XrResult XRAPI_CALL katwalk_xrDestroyAction(XrAction action) {
    const XrResult r =
        g.nextDestroyAction ? g.nextDestroyAction(action) : XR_ERROR_FUNCTION_UNSUPPORTED;
    if (r == XR_SUCCESS) {
        std::lock_guard<std::mutex> lk(g_mtx);
        g_boundMovement.erase(action);
        g_suggestedMovement.erase(action);
        std::erase_if(g_injected, [&](const auto& entry) { return entry.first.first == action; });
    }

    return r;
}

XRAPI_ATTR XrResult XRAPI_CALL katwalk_xrDestroyInstance(XrInstance instance) {
    PFN_xrDestroyInstance n = g.nextDestroyInstance;
    hud::destroyInstance();
    {
        std::lock_guard<std::mutex> lk(g_mtx);
        g_boundMovement.clear();
        g_suggestedMovement.clear();
        g_injected.clear();
    }
    walkInput().close();
    g_xrOutput.close();

    return n ? n(instance) : XR_SUCCESS;
}

XRAPI_ATTR XrResult XRAPI_CALL katwalk_xrPollEvent(XrInstance instance, XrEventDataBuffer* ev) {
    XrResult r = g.nextPollEvent ? g.nextPollEvent(instance, ev) : XR_ERROR_FUNCTION_UNSUPPORTED;
    if (r == XR_SUCCESS && ev && ev->type == XR_TYPE_EVENT_DATA_REFERENCE_SPACE_CHANGE_PENDING) {
        requestRecenter();
    }

    if (r == XR_SUCCESS && ev && ev->type == XR_TYPE_EVENT_DATA_INTERACTION_PROFILE_CHANGED)
        invalidateMovementBindings();
    return r;
}

XRAPI_ATTR XrResult XRAPI_CALL katwalk_xrGetInstanceProcAddr(XrInstance instance, const char* name,
                                                             PFN_xrVoidFunction* function) {
    if (name && function) {
        enum class HookGate { always, float_supported, destroy_action_supported, hud_enabled };

        struct Hook {
            const char* name;
            PFN_xrVoidFunction function;
            HookGate gate;
        };

        static const Hook hooks[] = {
            {"xrGetActionStateVector2f",
             reinterpret_cast<PFN_xrVoidFunction>(katwalk_xrGetActionStateVector2f),
             HookGate::always},
            {"xrGetActionStateFloat",
             reinterpret_cast<PFN_xrVoidFunction>(katwalk_xrGetActionStateFloat),
             HookGate::float_supported},
            {"xrDestroyAction", reinterpret_cast<PFN_xrVoidFunction>(katwalk_xrDestroyAction),
             HookGate::destroy_action_supported},
            {"xrSuggestInteractionProfileBindings",
             reinterpret_cast<PFN_xrVoidFunction>(katwalk_xrSuggestInteractionProfileBindings),
             HookGate::always},
            {"xrDestroyInstance", reinterpret_cast<PFN_xrVoidFunction>(katwalk_xrDestroyInstance),
             HookGate::always},
            {"xrPollEvent", reinterpret_cast<PFN_xrVoidFunction>(katwalk_xrPollEvent),
             HookGate::always},
            {"xrAttachSessionActionSets",
             reinterpret_cast<PFN_xrVoidFunction>(katwalk_xrAttachSessionActionSets),
             HookGate::always},
            {"xrDestroySession", reinterpret_cast<PFN_xrVoidFunction>(katwalk_xrDestroySession),
             HookGate::always},
            {"xrCreateSession", reinterpret_cast<PFN_xrVoidFunction>(katwalk_xrCreateSession),
             HookGate::hud_enabled},
            {"xrEndFrame", reinterpret_cast<PFN_xrVoidFunction>(katwalk_xrEndFrame),
             HookGate::hud_enabled},
            {"xrSyncActions", reinterpret_cast<PFN_xrVoidFunction>(katwalk_xrSyncActions),
             HookGate::hud_enabled},
        };

        for (const auto& hook : hooks) {
            if (std::strcmp(name, hook.name) != 0)
                continue;

            switch (hook.gate) {
            case HookGate::always:
                break;
            case HookGate::float_supported:
                if (!g.nextGetFloat)
                    continue;
                break;
            case HookGate::destroy_action_supported:
                if (!g.nextDestroyAction)
                    continue;
                break;
            case HookGate::hud_enabled:
                if (!g_hudEnabled)
                    continue;
                break;
            }

            *function = hook.function;
            return XR_SUCCESS;
        }
    }

    return g.nextGIPA ? g.nextGIPA(instance, name, function) : XR_ERROR_FUNCTION_UNSUPPORTED;
}

XRAPI_ATTR XrResult XRAPI_CALL katwalk_xrCreateApiLayerInstance(
    const XrInstanceCreateInfo* info, const XrApiLayerCreateInfo* layerInfo, XrInstance* instance) {
    XrApiLayerNextInfo* nextInfo = layerInfo->nextInfo;
    if (!nextInfo)
        return XR_ERROR_INITIALIZATION_FAILED;

    XrApiLayerCreateInfo nextLayerInfo = *layerInfo;
    nextLayerInfo.nextInfo = nextInfo->next;
    XrResult r = nextInfo->nextCreateApiLayerInstance(info, &nextLayerInfo, instance);
    if (XR_FAILED(r))
        return r;

    g.nextGIPA = nextInfo->nextGetInstanceProcAddr;
    auto load = [&](const char* name, auto& fn) {
        g.nextGIPA(*instance, name, reinterpret_cast<PFN_xrVoidFunction*>(&fn));
    };
    load("xrGetActionStateVector2f", g.nextGetV2f);
    load("xrGetActionStateFloat", g.nextGetFloat);
    load("xrEnumerateBoundSourcesForAction", g.nextBoundSources);
    load("xrDestroyAction", g.nextDestroyAction);
    load("xrSuggestInteractionProfileBindings", g.nextSuggest);
    load("xrPathToString", g.nextPathToString);
    load("xrStringToPath", g.nextStringToPath);
    load("xrDestroyInstance", g.nextDestroyInstance);
    load("xrPollEvent", g.nextPollEvent);
    load("xrCreateSession", g.nextCreateSession);
    load("xrDestroySession", g.nextDestroySession);
    load("xrEndFrame", g.nextEndFrame);
    load("xrCreateReferenceSpace", g.nextCreateRefSpace);
    load("xrDestroySpace", g.nextDestroySpace);
    load("xrEnumerateSwapchainFormats", g.nextEnumFormats);
    load("xrCreateSwapchain", g.nextCreateSwapchain);
    load("xrDestroySwapchain", g.nextDestroySwapchain);
    load("xrEnumerateSwapchainImages", g.nextEnumSwImages);
    load("xrAcquireSwapchainImage", g.nextAcquireImage);
    load("xrWaitSwapchainImage", g.nextWaitImage);
    load("xrReleaseSwapchainImage", g.nextReleaseImage);
    load("xrCreateActionSet", g.nextCreateActionSet);
    load("xrDestroyActionSet", g.nextDestroyActionSet);
    load("xrCreateAction", g.nextCreateAction);
    load("xrAttachSessionActionSets", g.nextAttachActionSets);
    load("xrSyncActions", g.nextSyncActions);
    load("xrCreateActionSpace", g.nextCreateActionSpace);
    load("xrLocateSpace", g.nextLocateSpace);
    load("xrGetActionStateBoolean", g.nextGetBool);

    g.rightHand = XR_NULL_PATH;
    g.leftHand = XR_NULL_PATH;
    if (g.nextStringToPath) {
        if (XR_FAILED(g.nextStringToPath(*instance, "/user/hand/right", &g.rightHand)))
            g.rightHand = XR_NULL_PATH;
        if (XR_FAILED(g.nextStringToPath(*instance, "/user/hand/left", &g.leftHand)))
            g.leftHand = XR_NULL_PATH;
    }

    g.instance = *instance;
    g_hudEnabled = (std::getenv("KATWALK_NO_HUD") == nullptr);
    layer_log(std::string("layer attached v") + KATWALK_VERSION +
              (g_hudEnabled ? " (locomotion + wrist HUD)"
                            : " (locomotion only, HUD off via KATWALK_NO_HUD)"));
    return XR_SUCCESS;
}

} // namespace

KAT_EXPORT XRAPI_ATTR XrResult XRAPI_CALL xrNegotiateLoaderApiLayerInterface(
    const XrNegotiateLoaderInfo* loaderInfo, const char* /*layerName*/,
    XrNegotiateApiLayerRequest* apiLayerRequest) {
    if (!loaderInfo || !apiLayerRequest)
        return XR_ERROR_INITIALIZATION_FAILED;

    constexpr uint32_t loader_interface_version = 1;
    if (loaderInfo->structType != XR_LOADER_INTERFACE_STRUCT_LOADER_INFO ||
        apiLayerRequest->structType != XR_LOADER_INTERFACE_STRUCT_API_LAYER_REQUEST ||
        loaderInfo->structVersion != loader_interface_version ||
        apiLayerRequest->structVersion != loader_interface_version ||
        loaderInfo->structSize < sizeof(XrNegotiateLoaderInfo) ||
        apiLayerRequest->structSize < sizeof(XrNegotiateApiLayerRequest))
        return XR_ERROR_INITIALIZATION_FAILED;

    if (loaderInfo->minInterfaceVersion > XR_CURRENT_LOADER_API_LAYER_VERSION ||
        loaderInfo->maxInterfaceVersion < XR_CURRENT_LOADER_API_LAYER_VERSION ||
        loaderInfo->minApiVersion > XR_CURRENT_API_VERSION)
        return XR_ERROR_INITIALIZATION_FAILED;

    // Advertise an API version inside the loader's supported range. Proton ships an
    // older loader (e.g. 1.1.36) than our headers (1.1.60); declaring a version above
    // loaderInfo->maxApiVersion makes the loader silently drop the layer.
    XrVersion api = XR_CURRENT_API_VERSION;
    if (api > loaderInfo->maxApiVersion)
        api = loaderInfo->maxApiVersion;

    apiLayerRequest->layerInterfaceVersion = XR_CURRENT_LOADER_API_LAYER_VERSION;
    apiLayerRequest->layerApiVersion = api;
    apiLayerRequest->getInstanceProcAddr = katwalk_xrGetInstanceProcAddr;
    apiLayerRequest->createApiLayerInstance = katwalk_xrCreateApiLayerInstance;

    return XR_SUCCESS;
}
