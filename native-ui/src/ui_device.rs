//! Hardware diagnostics. No inferred harness height or unsupported controller status.

use super::*;

mod sensor_cards;
use sensor_cards::sensor_cards;
#[cfg(test)]
use sensor_cards::sensor_readings;

pub(super) fn ready_count(live: &LiveState) -> usize {
    usize::from(live.connected) + usize::from(live.left_ready) + usize::from(live.right_ready)
}

impl KatwalkApp {
    pub(super) fn device_page(&mut self, ui: &mut egui::Ui, live: &LiveState) {
        let width = ui.available_width();
        if width >= 800. {
            let left = (width * 0.355).max(292.);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = SP_M;
                let (mut panel, _) =
                    ui.allocate_exact_size(Vec2::new(left, 298.), egui::Sense::hover());
                let remaining = ui.available_width();
                let sensors = ui.allocate_ui_with_layout(
                    Vec2::new(remaining, 0.),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = SP_S;
                        sensor_cards(ui, live);
                    },
                );
                panel.max.y = panel.max.y.max(sensors.response.rect.bottom());
                self.tracker_map(ui, panel, live);
            });
        } else {
            sensor_cards(ui, live);
        }
        ui.add_space(SP_M);
        if ui.available_width() >= 760. {
            ui.columns(2, |cols| {
                self.support(&mut cols[0], live);
                game_input(&mut cols[1]);
            });
        } else {
            self.support(ui, live);
            ui.add_space(SP_M);
            game_input(ui);
        }
        ui.add_space(SP_M);

        settings_card(ui, |ui| {
            ui.label(emphasis("Tracking instruments", 17.0));
            ui.add_space(SP_S);

            if ui.available_width() >= 510.0 {
                ui.columns(3, |cols| {
                    self.direction_instrument(&mut cols[0], live);
                    foot_pad(
                        &mut cols[1],
                        "Left shoe",
                        live.foot_l,
                        live.grounded_l,
                        live.left_ready,
                        live.params.deadzone,
                    );
                    foot_pad(
                        &mut cols[2],
                        "Right shoe",
                        live.foot_r,
                        live.grounded_r,
                        live.right_ready,
                        live.params.deadzone,
                    );
                });
            } else {
                self.direction_instrument(ui, live);
                ui.separator();
                ui.columns(2, |cols| {
                    foot_pad(
                        &mut cols[0],
                        "Left shoe",
                        live.foot_l,
                        live.grounded_l,
                        live.left_ready,
                        live.params.deadzone,
                    );
                    foot_pad(
                        &mut cols[1],
                        "Right shoe",
                        live.foot_r,
                        live.grounded_r,
                        live.right_ready,
                        live.params.deadzone,
                    );
                });
            }

            ui.add_space(SP_S);
            ui.label(weak(
                "Shoe plots show raw counts on a nonlinear scale; centre means no movement. Contact labels are inferred from shoe reports, not measured ground contact.",
            ));
        });
        if live.connected {
            ui.add_space(SP_M);
            let shown = ui.ctx().animate_value_with_time(
                ui.scope_id().with("device_output"),
                live.stick[0].hypot(live.stick[1]) * 100.0,
                0.16,
            );
            overview_hero(ui, live, shown, &self.speed_history);
        }
    }

    fn tracker_map(&mut self, ui: &mut egui::Ui, r: egui::Rect, live: &LiveState) {
        use egui::{Align2, pos2, vec2};
        let tex = self.tracker.get_or_insert_with(|| {
            bundled_texture(ui.ctx(), "tracker", include_bytes!("../assets/tracker.png"))
        });
        let p = ui.painter_at(r);
        p.rect_filled(r, 10., surface());
        let h = (r.height() - 20.).min(r.width() * 1.05);
        let body = egui::Rect::from_center_size(r.center(), vec2(h * 2. / 3., h));
        egui::Image::from_texture(&*tex).paint_at(ui, body);
        let angle = |a: Option<f64>| {
            a.filter(|v| v.is_finite())
                .map(|v| format!("{v:.0}°"))
                .unwrap_or_else(|| "—".into())
        };
        let labels = [
            (
                "Headset",
                angle(live.headset_relative()),
                0.39,
                0.095,
                true,
                0.16,
            ),
            ("Body", angle(live.body_relative()), 0.53, 0.34, false, 0.28),
            (
                "Cadence",
                if ready_count(live) == 3 {
                    format!("{} spm", live.cadence_spm)
                } else {
                    "—".into()
                },
                0.33,
                0.63,
                true,
                0.56,
            ),
        ];
        for (label, value, x, y, left, line) in labels {
            let target = body.min + vec2(body.width() * x, body.height() * y);
            let base = pos2(
                if left {
                    r.left() + 16.
                } else {
                    r.right() - 16.
                },
                body.top() + line * body.height(),
            );
            let end = pos2(
                if left {
                    r.left() + 64.
                } else {
                    r.right() - 64.
                },
                base.y,
            );
            let color = if value == "—" { muted() } else { accent() };
            p.add(egui::Shape::line(
                vec![base, end, target],
                Stroke::new(1., fa(color, 155)),
            ));
            p.circle_filled(target, 4., bg_top());
            p.circle_stroke(target, 3., Stroke::new(1.5, color));
            p.text(
                base - vec2(0., 4.),
                if left {
                    Align2::LEFT_BOTTOM
                } else {
                    Align2::RIGHT_BOTTOM
                },
                label,
                egui::FontId::proportional(12.),
                muted(),
            );
            p.text(
                base + vec2(0., 4.),
                if left {
                    Align2::LEFT_TOP
                } else {
                    Align2::RIGHT_TOP
                },
                value,
                semibold_font(16.),
                text_main(),
            );
        }
        ui.interact(r,ui.scope_id().with("tracking-map"),egui::Sense::hover()).on_hover_text("Tracking reference illustration. Angles use the last recenter. Cadence is steps per minute.");
    }

    fn direction_instrument(&mut self, ui: &mut egui::Ui, live: &LiveState) {
        ui.horizontal_wrapped(|ui| {
            ui.label(emphasis("Direction", 15.0));
            state_badge(
                ui,
                if live.connected { "Ready" } else { "No signal" },
                if live.connected { good() } else { muted() },
            );
        });

        direction_compass(ui, live);
        ui.horizontal_wrapped(|ui| {
            state_badge(ui, "Body", accent());
            ui.label(
                live.body_relative()
                    .map(|v| format!("{v:.0}°"))
                    .unwrap_or_else(|| "—".into()),
            );
            state_badge(ui, "Headset", text_main());
            ui.label(
                live.headset_relative()
                    .map(|v| format!("{v:.0}°"))
                    .unwrap_or_else(|| "—".into()),
            );
        });
        if live.connected {
            if live.recenter_seq == 0 {
                ui.label(weak("Face forward, then recenter."));
            } else if live.cal_hmd_offset.is_none() {
                ui.label(weak("Body centered · headset reference unavailable."));
            } else {
                ui.label(weak("Angles relative to your last recenter."));
            }
        }
    }

    fn support(&mut self, ui: &mut egui::Ui, live: &LiveState) {
        settings_card(ui, |ui| {
            ui.label(emphasis("Calibration & support", 17.0));
            ui.horizontal_wrapped(|ui| {
                let can_recenter =
                    live.connected && !self.calibration.active() && self.recenter_pending.is_none();
                if ui
                    .add_enabled(
                        can_recenter,
                        egui::Button::new(if self.recenter_pending.is_some() {
                            "Recentering…"
                        } else {
                            "Recenter direction"
                        }),
                    )
                    .on_hover_text(
                        "Face forward first. Uses the existing direction recenter workflow.",
                    )
                    .clicked()
                {
                    self.request_recenter(live, ui.ctx().input(|i| i.time));
                }
                if ui
                    .add_enabled(
                        !self.calibration.active(),
                        egui::Button::new("Open calibration"),
                    )
                    .clicked()
                {
                    self.settings_mode = 0;
                    self.page = Page::Settings;
                }
            });
            if !live.connected {
                ui.label(weak(
                    "Wake the direction sensor and check the USB receiver.",
                ));
            }
            if !live.left_ready || !live.right_ready {
                ui.label(weak(
                    "Move both shoes on the platform and check their input rates.",
                ));
            }
            if ready_count(live) == 3 {
                ui.label(weak("All three sensors have fresh readings. Check the tracking instruments below if movement feels incorrect."));
            }
            egui::CollapsingHeader::new("Pairing, firmware & connection help")
                .id_salt("device_support")
                .show(ui, |ui| {
                    ui.label(weak("Pairing and firmware updates are not implemented here. Use official KAT Gateway for those operations."));
                    ui.label(weak("If the receiver is not found, check USB and device permissions. Close other receiver-control applications before troubleshooting."));
                    if let Some(identity) = live.fitness.identity {
                        ui.label(weak(format!("USB receiver: {:04X}:{:04X}", identity.usb_vendor, identity.usb_product)));
                        if let Some(serial) = identity.receiver_serial() {
                            ui.label(weak(format!("Receiver serial: {serial}")));
                        }
                    }
                    ui.label(weak("Individual sensor serials and firmware release version are not verified. The direction firmware field is a raw report byte."));
                    ui.label(weak("Battery estimates are not a detected charging state. A sensor without fresh readings has no current battery display."));
                });
        });
    }
}

fn game_input(ui: &mut egui::Ui) {
    settings_card(ui, |ui| {
        use crate::output_status::{ACK_ERROR, ACK_READY, Backend};
        ui.label(emphasis("Game input", 17.0));
        let acks = crate::output_status::live();

        for (backend, label, detail) in [
            (
                Backend::OpenVr,
                "SteamVR / OpenVR",
                "Runtime accepted native treadmill axes. A game binding may still be needed.",
            ),
            (
                Backend::OpenXr,
                "OpenXR",
                "A game queried an eligible movement action.",
            ),
            (
                Backend::Gamepad,
                "Xbox-compatible",
                "Conventional virtual controller output; explicit gamepad mode.",
            ),
        ] {
            ui.horizontal_wrapped(|ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(148., 24.),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.label(weak(label)).on_hover_text(detail);
                    },
                );
                let rows: Vec<_> = acks.iter().filter(|a| a.backend == backend).collect();
                let ready = rows.iter().any(|a| a.flags == ACK_READY);
                let moving = rows
                    .iter()
                    .any(|a| a.flags == ACK_READY && (a.x != 0.0 || a.y != 0.0));
                let error = rows.iter().any(|a| a.flags == ACK_ERROR);
                state_badge(
                    ui,
                    if error {
                        "Input error"
                    } else if moving {
                        "Movement sent"
                    } else if ready {
                        "Ready"
                    } else {
                        "Not detected"
                    },
                    if error {
                        warn()
                    } else if ready {
                        good()
                    } else {
                        muted()
                    },
                );
            });
        }

        ui.label(weak("A runtime can accept input without moving your avatar. Use gamepad mode only for titles with controller support."));
    });
}

fn direction_compass(ui: &mut egui::Ui, live: &LiveState) {
    let width = ui.available_width();
    let side = width.min(144.0);
    let (response, painter) =
        ui.allocate_painter(Vec2::new(width, side + 20.0), egui::Sense::hover());
    let center = response.rect.center();
    let radius = 51.0_f32.min(response.rect.width() / 2.0 - 22.0).max(8.0);
    painter.circle_filled(center, radius, bg_deep());
    painter.circle_stroke(center, radius, Stroke::new(1.0, border()));
    painter.circle_stroke(center, radius * 0.67, Stroke::new(1.0, border()));

    for n in 0..24 {
        let angle = n as f32 * std::f32::consts::TAU / 24.0;
        let direction = Vec2::new(angle.sin(), -angle.cos());
        painter.line_segment(
            [
                center + direction * (radius - if n % 6 == 0 { 8.0 } else { 4.0 }),
                center + direction * radius,
            ],
            Stroke::new(1.0, muted()),
        );
    }
    for (label, direction) in [
        ("0°", Vec2::new(0., -1.)),
        ("90°", Vec2::new(1., 0.)),
        ("180°", Vec2::new(0., 1.)),
        ("270°", Vec2::new(-1., 0.)),
    ] {
        painter.text(
            center + direction * (radius + 12.0),
            egui::Align2::CENTER_CENTER,
            label,
            egui::FontId::proportional(10.0),
            muted(),
        );
    }

    let arrow = |degrees: f32, color: Color32, length: f32| {
        let angle = degrees.to_radians();
        let direction = Vec2::new(angle.sin(), -angle.cos());
        let side = Vec2::new(-direction.y, direction.x);
        painter.line_segment(
            [center, center + direction * (length - 8.0)],
            Stroke::new(2.5, color),
        );
        painter.add(egui::Shape::convex_polygon(
            vec![
                center + direction * length,
                center + direction * (length - 10.0) + side * 5.0,
                center + direction * (length - 10.0) - side * 5.0,
            ],
            color,
            Stroke::NONE,
        ));
    };

    if live.connected {
        if let Some(body) = live.body_relative() {
            arrow(body as f32, accent(), radius - 10.0);
        }
        if let Some(yaw) = live.headset_relative() {
            arrow(yaw as f32, text_main(), radius * 0.64);
        }
    }

    painter.circle_filled(center, 3.5, muted());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sensor_cards_use_correct_channels_and_hide_stale_values() {
        let live = LiveState {
            connected: true,
            left_ready: true,
            right_ready: false,
            sensor_rate_hz: [91, 84, 73],
            battery: Some(90),
            left_battery: Some(12),
            right_battery: Some(67),
            fw: Some(0x21),
            battery_estimates: [
                crate::battery::Estimate {
                    remaining_minutes: Some(300),
                    ..Default::default()
                },
                crate::battery::Estimate {
                    remaining_minutes: Some(40),
                    ..Default::default()
                },
                crate::battery::Estimate {
                    remaining_minutes: Some(200),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let [left, right, direction] = sensor_readings(&live);
        assert_eq!(
            (left.name, left.rate, left.battery),
            ("Left shoe", 84, Some(12))
        );
        assert_eq!(left.estimate.remaining_minutes, Some(40));
        assert_eq!(
            (right.name, right.ready, right.rate, right.battery),
            ("Right shoe", false, 0, None)
        );
        assert_eq!(
            (
                direction.name,
                direction.rate,
                direction.battery,
                direction.firmware
            ),
            ("Direction sensor", 91, Some(90), Some(0x21))
        );
        assert_eq!(direction.estimate.remaining_minutes, Some(300));
        assert_eq!(ready_count(&live), 2);
        let invalid = LiveState {
            connected: false,
            left_battery: Some(101),
            fw: Some(0x21),
            ..live
        };
        let [left, _, direction] = sensor_readings(&invalid);
        assert_eq!(left.battery, None);
        assert_eq!(
            (direction.rate, direction.battery, direction.firmware),
            (0, None, None)
        );
    }

    #[test]
    fn sensor_cards_fit_compact_and_wide_offline_and_connected_views() {
        let ctx = egui::Context::default();
        let states = [
            LiveState::default(),
            LiveState {
                connected: true,
                left_ready: true,
                right_ready: true,
                sensor_rate_hz: [91, 84, 73],
                motion_rate_hz: 248,
                output_rate_hz: 250,
                battery: Some(90),
                left_battery: Some(12),
                right_battery: Some(67),
                fw: Some(0x21),
                status: "Streaming".into(),
                battery_estimates: [crate::battery::Estimate {
                    remaining_minutes: Some(340),
                    charge_minutes: Some(16),
                    learned: false,
                }; 3],
                ..Default::default()
            },
        ];
        for width in [300.0, 640.0, 1024.0] {
            for live in &states {
                let output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            Vec2::new(width, 900.0),
                        )),
                        ..Default::default()
                    },
                    |root| {
                        egui::CentralPanel::default().show(root, |ui| {
                            let available = ui.available_width();
                            sensor_cards(ui, live);
                            assert!(
                                ui.min_rect().width() <= available + 2.0,
                                "sensor cards exceed {available}: {}",
                                ui.min_rect().width()
                            );
                        });
                    },
                );
                output.drop_without_applying_deltas();
            }
        }
    }
}
