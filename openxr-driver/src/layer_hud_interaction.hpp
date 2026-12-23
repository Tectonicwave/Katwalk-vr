#pragma once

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

