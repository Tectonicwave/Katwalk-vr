//! Global settings for the existing wrist-mounted OpenXR HUD.
use super::*;
#[cfg(not(test))]
use crate::vr_config;
use crate::vr_config::{Placement, Snapshot};

#[derive(Default)]
pub(super) struct VrUi {
    loaded: bool,
    snapshot: Option<Snapshot>,
    draft: Placement,
    idle_confirmed: bool,
    preview_tab: usize,
    notice: Option<(String, bool)>,
    #[cfg(not(test))]
    overlay_check_at: Option<f64>,
    #[cfg(not(test))]
    overlay_blocker: Option<String>,
}

impl VrUi {
    fn reload(&mut self) {
        self.loaded = true;
        self.idle_confirmed = false;
        #[cfg(not(test))]
        {
            self.overlay_check_at = None;
        }
        #[cfg(not(test))]
        let snapshot = vr_config::path().and_then(Snapshot::load);
        #[cfg(test)]
        let snapshot: std::io::Result<Snapshot> = Ok(Snapshot::test_preview());
        match snapshot {
            Ok(snapshot) => {
                self.draft = snapshot.placement.clone();
                self.snapshot = Some(snapshot);
                self.notice = None;
            }
            Err(error) => {
                self.snapshot = None;
                self.notice = Some((format!("Unable to read HUD settings: {error}"), true));
            }
        }
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, live: &LiveState) {
        if !self.loaded {
            self.reload();
        }

        // A detected game or measured headset pose is enough to block editing.
        // Their absence cannot prove that an untracked game/overlay is idle.
        #[cfg(not(test))]
        let overlay_blocker = {
            let now = ui.input(|i| i.time);
            if self
                .overlay_check_at
                .is_none_or(|last| now < last || now - last >= 1.0)
            {
                self.overlay_blocker = vr_config::idle_overlay_guard().err().map(|e| e.to_string());
                self.overlay_check_at = Some(now);
            }
            self.overlay_blocker.clone()
        };
        #[cfg(test)]
        let overlay_blocker: Option<String> = None;
        let game_active = live.game_appid.is_some() || live.hmd_yaw.is_some();
        let active = game_active || overlay_blocker.is_some();
        if active {
            self.idle_confirmed = false;
        }
        let available = self.snapshot.is_some();
        let dirty = self
            .snapshot
            .as_ref()
            .is_some_and(|s| s.placement != self.draft);
        let mut reload = false;
        let mut apply = false;

        let mut editor = |left: &mut egui::Ui, right: Option<&mut egui::Ui>| {
            let ui = &mut *left;
            settings_card(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(emphasis("Wrist panel preview", 16.0));
                    if available {
                        let wrist = if self.draft.hand {
                            "Right wrist"
                        } else {
                            "Left wrist"
                        };
                        ui.label(weak(format!(
                            "{wrist} · {:.1} cm wide",
                            self.draft.width * 100.0
                        )));
                    }
                });
                segmented(
                    ui,
                    "overlay-view",
                    &["Debug", "Sensors", "Setup"],
                    &mut self.preview_tab,
                );
                if available {
                    preview(ui, &mut self.draft, self.preview_tab, live, !active);
                    ui.label(weak("Drag to adjust the X/Y offset. Preview tabs only change this illustration."));
                } else {
                    ui.label(weak(
                        "Preview unavailable until the configuration can be read.",
                    ));
                }
            });
            ui.add_space(SP_M);

            ui.add_enabled_ui(available && !active, |ui| {
            settings_card(ui, |ui| {
                ui.label(emphasis("Visibility", 16.0));
                ui.checkbox(&mut self.draft.always, "Always show while controller tracking is available");
                ui.label(weak("Ignore angle and distance while tracking. This leaves the HUD enable state unchanged."));
                ui.add_enabled_ui(!self.draft.always, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Maximum viewing distance (m)");
                        ui.add(egui::DragValue::new(&mut self.draft.max_dist).speed(0.05));
                    });
                    deck_slider(ui, &mut self.draft.max_dist, 0.20, 1.50, 0.05);
                    ui.label(weak("The in-headset Setup distance display reads this value at overlay startup."));
                    ui.collapsing("Facing thresholds and delay", |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label("Show threshold");
                            ui.add(egui::DragValue::new(&mut self.draft.face_show).speed(0.01));
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.label("Hide threshold");
                            ui.add(egui::DragValue::new(&mut self.draft.face_hide).speed(0.01));
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.label("Gate delay (frames)");
                            ui.add(egui::DragValue::new(&mut self.draft.hold).speed(1));
                        });
                        ui.label(weak("Facing thresholds are cosine values from −1 to 1; hide must not exceed show. Delay reduces flicker."));
                    });
                });
            });
            ui.add_space(SP_M);
            });

            ui.collapsing("About the OpenXR ArmView HUD",|ui|{
            ui.label(weak("The global wrist overlay is independent of walking profiles."));
            ui.label(weak("Debug, Sensors and Setup have fixed layouts. Direction and device status are included. The desktop runtime supplies no heart rate. Individual modules, a head-locked HUD, a master switch, rank, fitness totals and a clock are unavailable."));
        });

            let ui = right.unwrap_or(left);
            if let Some(snapshot) = &self.snapshot
                && snapshot.missing()
            {
                ui.label(weak(
                    "Using defaults. Apply to create the wrist configuration.",
                ));
                ui.add_space(SP_S);
            }
            if game_active {
                ui.label(
                    RichText::new(
                        "VR or a game detected. Settings are read-only until it is closed.",
                    )
                    .color(warn()),
                );
            }
            if let Some(blocker) = &overlay_blocker {
                ui.label(RichText::new(blocker).color(warn()));
                ui.label(weak("Close VR and exit the normal launcher. From the project directory, start native-ui/target/release/katwalk-ui alone, edit and apply, then exit it and restart ./run."));
            }

            ui.add_enabled_ui(available && !active, |ui| {
            settings_card(ui, |ui| {
                ui.label(emphasis("Placement and size", 16.0));
                ui.horizontal_wrapped(|ui| {
                    ui.label("Mount on");
                    ui.selectable_value(&mut self.draft.hand, false, "Left wrist");
                    ui.selectable_value(&mut self.draft.hand, true, "Right wrist");
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label("Panel width (m)");
                    ui.add(egui::DragValue::new(&mut self.draft.width).speed(0.005));
                    ui.label(weak(format!("Height {:.1} cm", self.draft.width * 304.0 / 512.0 * 100.0)));
                });
                deck_slider(ui, &mut self.draft.width, 0.05, 0.40, 0.005);
                ui.separator();
                triple(ui, "Grip offset (m)", &mut self.draft.offset, 0.005);
                triple(ui, "Grip rotation (°)", &mut self.draft.rot, 1.0);
                ui.label(weak("Offsets and rotation move the whole panel relative to the controller grip."));
                ui.checkbox(&mut self.draft.locked, "Lock in-headset drag");
                ui.label(weak("The Setup display reads the drag lock at startup."));
            });
            ui.add_space(SP_M);
        });

            settings_card(ui, |ui| {
                ui.label(emphasis("Save placement", 16.0));
                ui.label(weak("Close the VR game and overlay first. Saving stops if the configuration has changed on disk."));
                ui.add_enabled_ui(available && !active, |ui| {
                    ui.checkbox(&mut self.idle_confirmed, "VR game and overlay are closed");
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Reset to defaults").clicked() {
                            self.draft = Placement::default();
                        }
                        if ui
                            .add_enabled(
                                self.idle_confirmed
                                    && (dirty
                                        || self.snapshot.as_ref().is_some_and(Snapshot::missing)),
                                egui::Button::new("Apply"),
                            )
                            .clicked()
                        {
                            apply = true;
                        }
                    });
                });
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Reload saved settings").clicked() {
                        reload = true;
                    }
                    if dirty {
                        ui.label(weak("Unsaved changes"));
                    }
                });
                if let Some((message, error)) = &self.notice {
                    ui.label(RichText::new(message).color(if *error { warn() } else { good() }));
                }
            });

            ui.add_space(SP_M);
        };
        if ui.available_width() >= 800. {
            ui.columns(2, |cols| {
                let [left, right] = cols else { unreachable!() };
                editor(left, Some(right));
            });
        } else {
            editor(ui, None);
        }

        if reload {
            self.reload();
        } else if apply
            && !active
            && self.idle_confirmed
            && let Some(snapshot) = &self.snapshot
        {
            #[cfg(not(test))]
            let result =
                vr_config::idle_overlay_guard().and_then(|_guard| snapshot.apply(&self.draft));
            #[cfg(test)]
            let result: std::io::Result<()> = {
                let _ = snapshot;
                Err(std::io::Error::other("Layout-test preview is read-only"))
            };
            match result {
                Ok(()) => {
                    self.reload();
                    if self.snapshot.is_some() {
                        self.notice = Some((
                            "Saved. Start VR again to use the updated placement.".into(),
                            false,
                        ));
                    }
                }
                Err(error) => {
                    self.idle_confirmed = false;
                    self.notice = Some((format!("Unable to save HUD settings: {error}"), true));
                }
            }
        }
    }
}

fn triple(ui: &mut egui::Ui, label: &str, values: &mut [f32; 3], speed: f64) {
    ui.label(label);
    ui.horizontal_wrapped(|ui| {
        for (axis, value) in ["X", "Y", "Z"].into_iter().zip(values.iter_mut()) {
            ui.label(axis);
            ui.add(egui::DragValue::new(value).speed(speed));
        }
    });
}

// An orthographic grip-space illustration, not a simulated VR camera.
// The preview scales the physical panel and X/Y offsets together.
fn preview(ui: &mut egui::Ui, draft: &mut Placement, tab: usize, live: &LiveState, editable: bool) {
    let width = ui.available_width();
    if width < 1.0 || !draft.width.is_finite() || !draft.offset.iter().all(|v| v.is_finite()) {
        return;
    }
    let (canvas, _) = ui.allocate_exact_size(egui::vec2(width, width * 0.64), egui::Sense::hover());
    let painter = ui.painter_at(canvas);
    painter.rect_filled(canvas, 8.0, bg_deep());
    let origin = canvas.center();
    // Fit a reference 30 cm horizontal span, with additional room for larger
    // existing values; this changes drawing scale only, not saved values.
    let span = 0.30_f32
        .max(draft.width.abs() * 1.5)
        .max(draft.offset[0].abs() * 3.0)
        .max(draft.offset[1].abs() * 4.0);
    let pixels_per_meter = width / span;
    let center = origin + egui::vec2(draft.offset[0], -draft.offset[1]) * pixels_per_meter;
    let panel_width = (draft.width * pixels_per_meter).clamp(1.0, canvas.width());
    let panel =
        egui::Rect::from_center_size(center, egui::vec2(panel_width, panel_width * 304.0 / 512.0));
    let grid = border();
    let spacing = pixels_per_meter * 0.05;
    if spacing > 12. {
        for i in 1..=((width / spacing * 0.5) as i32) {
            for d in [-1., 1.] {
                let step = d * i as f32 * spacing;
                painter.vline(
                    origin.x + step,
                    canvas.y_range(),
                    Stroke::new(1., fa(grid, 90)),
                );
                painter.hline(
                    canvas.x_range(),
                    origin.y + step,
                    Stroke::new(1., fa(grid, 90)),
                );
            }
        }
    }
    painter.line_segment(
        [
            egui::pos2(canvas.left(), origin.y),
            egui::pos2(canvas.right(), origin.y),
        ],
        Stroke::new(1.0, grid),
    );
    painter.line_segment(
        [
            egui::pos2(origin.x, canvas.top()),
            egui::pos2(origin.x, canvas.bottom()),
        ],
        Stroke::new(1.0, grid),
    );
    painter.circle_stroke(origin, 4.0, Stroke::new(1.0, muted()));
    painter.text(
        canvas.left_bottom() + egui::vec2(8.0, -6.0),
        egui::Align2::LEFT_BOTTOM,
        "Grip X/Y · orthographic",
        egui::FontId::proportional(11.0),
        muted(),
    );

    if editable && draft.width.is_finite() && draft.width > 0.0 {
        let response = ui
            .interact(
                panel.intersect(canvas),
                ui.scope_id().with("vr_hud_preview_drag"),
                egui::Sense::drag(),
            )
            .on_hover_cursor(egui::CursorIcon::Grab)
            .on_hover_text("Drag to move the wrist panel");
        if response.dragged() {
            let delta = ui.input(|i| i.pointer.delta()) / pixels_per_meter;
            let x = draft.offset[0] + delta.x;
            let y = draft.offset[1] - delta.y;
            if x.is_finite() && y.is_finite() {
                draft.offset[0] = x;
                draft.offset[1] = y;
            }
        }
        response.on_hover_cursor(egui::CursorIcon::Grab);
    }

    let p = painter.with_clip_rect(panel.intersect(canvas));
    p.rect_filled(panel, 8.0, surface());
    p.rect_stroke(
        panel,
        8.0,
        Stroke::new(1.0, accent()),
        egui::StrokeKind::Inside,
    );
    let point = |x: f32, y: f32| panel.min + egui::vec2(x * panel.width(), y * panel.height());
    let text = |x: f32, y: f32, align: egui::Align2, value: &str, size: f32, color: Color32| {
        p.text(
            point(x, y),
            align,
            value,
            egui::FontId::proportional((panel.width() * size / 512.0).clamp(5.0, 22.0)),
            color,
        );
    };
    text(
        0.04,
        0.07,
        egui::Align2::LEFT_CENTER,
        "katwalk-linux",
        18.0,
        accent(),
    );
    p.circle_filled(
        point(0.94, 0.07),
        (panel.width() * 0.009).max(1.0),
        if live.connected { good() } else { warn() },
    );
    p.line_segment(
        [point(0.04, 0.13), point(0.96, 0.13)],
        Stroke::new(1.0, grid),
    );

    if !live.connected {
        text(
            0.5,
            0.43,
            egui::Align2::CENTER_CENTER,
            "Disconnected",
            24.0,
            muted(),
        );
    } else if tab == 0 {
        let angle = |value: Option<f64>| value.map_or_else(|| "—".into(), |v| format!("{v:.0}°"));
        let entries = [
            ("FOOT L", format!("{}, {}", live.foot_l[0], live.foot_l[1])),
            ("FOOT R", format!("{}, {}", live.foot_r[0], live.foot_r[1])),
            ("HEADING", angle(live.body_relative())),
            (
                "OUTPUT",
                format!("{:.2}, {:.2}", live.stick[0], live.stick[1]),
            ),
        ];
        for (i, (label, value)) in entries.iter().enumerate() {
            let x = 0.125 + 0.25 * i as f32;
            text(x, 0.22, egui::Align2::CENTER_CENTER, label, 14.0, muted());
            p.circle_stroke(
                point(x, 0.37),
                panel.width() * 0.065,
                Stroke::new(1.0, grid),
            );
            let vector = match i {
                0 => Some([
                    live.foot_l[0] as f32 / 1000.0,
                    live.foot_l[1] as f32 / 1000.0,
                ]),
                1 => Some([
                    live.foot_r[0] as f32 / 1000.0,
                    live.foot_r[1] as f32 / 1000.0,
                ]),
                2 => live
                    .body_relative()
                    .map(|a| [(a.to_radians().sin()) as f32, (a.to_radians().cos()) as f32]),
                _ => Some(live.stick),
            };
            if let Some([dx, dy]) = vector {
                let start = point(x, 0.37);
                let end = start
                    + egui::vec2(dx.clamp(-1.0, 1.0), -dy.clamp(-1.0, 1.0)) * panel.width() * 0.052;
                p.line_segment([start, end], Stroke::new(1.5, accent()));
                p.circle_filled(end, (panel.width() * 0.008).max(1.0), accent());
            }
            text(
                x,
                0.53,
                egui::Align2::CENTER_CENTER,
                value,
                14.0,
                text_main(),
            );
        }
        let bottom = [
            ("HEAD", angle(live.headset_relative())),
            ("BODY", angle(live.body_relative())),
            ("MOVE", angle(Some(live.direction))),
            ("SPEED", format!("{:.1}", live.speed)),
        ];
        for (i, (label, value)) in bottom.iter().enumerate() {
            let x = 0.125 + 0.25 * i as f32;
            text(x, 0.66, egui::Align2::CENTER_CENTER, label, 14.0, muted());
            text(
                x,
                0.75,
                egui::Align2::CENTER_CENTER,
                value,
                21.0,
                text_main(),
            );
        }
    } else {
        let rows = if tab == 1 {
            vec![
                (
                    "Heading",
                    live.body_relative()
                        .map_or_else(|| "—".into(), |v| format!("{v:.0}°")),
                ),
                ("Cadence", format!("{} spm", live.cadence_spm)),
                ("Foot L", format!("{}, {}", live.foot_l[0], live.foot_l[1])),
                ("Foot R", format!("{}, {}", live.foot_r[0], live.foot_r[1])),
                (
                    "Stick",
                    format!("{:.2}, {:.2}", live.stick[0], live.stick[1]),
                ),
                (
                    "Battery",
                    live.battery.map_or_else(|| "—".into(), |v| format!("{v}%")),
                ),
            ]
        } else {
            vec![
                (
                    "Drag lock",
                    if draft.locked {
                        "Locked".into()
                    } else {
                        "Unlocked".into()
                    },
                ),
                ("Speed ×", format!("{:.2}", live.params.speed_multiplier)),
                ("Deadzone", format!("{:.0}", live.params.deadzone)),
                ("Hide dist", format!("{:.2} m", draft.max_dist)),
            ]
        };
        for (i, (label, value)) in rows.iter().enumerate() {
            let y = 0.20 + i as f32 * 0.105;
            text(0.06, y, egui::Align2::LEFT_CENTER, label, 18.0, muted());
            text(0.45, y, egui::Align2::LEFT_CENTER, value, 20.0, text_main());
        }
    }

    for (i, label) in ["DEBUG", "SENSORS", "SETUP"].iter().enumerate() {
        let left = 0.04 + i as f32 * 0.31;
        let r = egui::Rect::from_min_max(point(left, 0.84), point(left + 0.30, 0.96));
        p.rect_filled(r, 4.0, if i == tab { surface_hi() } else { bg_deep() });
        p.rect_stroke(
            r,
            4.0,
            Stroke::new(1.0, if i == tab { accent() } else { grid }),
            egui::StrokeKind::Inside,
        );
        text(
            left + 0.15,
            0.90,
            egui::Align2::CENTER_CENTER,
            label,
            20.0,
            if i == tab { accent() } else { muted() },
        );
    }
}
