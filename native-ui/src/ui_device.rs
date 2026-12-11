//! Hardware diagnostics. No inferred harness height or unsupported controller status.

use super::*;

fn ready_count(live: &LiveState) -> usize {
    usize::from(live.connected) + usize::from(live.left_ready) + usize::from(live.right_ready)
}

fn connection_text(ready: bool) -> &'static str {
    if ready {
        "Receiving data"
    } else {
        "Waiting for signal"
    }
}

impl KatwalkApp {
    pub(super) fn device_page(&mut self, ui: &mut egui::Ui, live: &LiveState) {
        let ready = ready_count(live);
        self.sensor_card(ui, live);
        ui.add_space(SP_M);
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
                    ui.label(weak(label)).on_hover_text(detail);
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

            ui.label(weak("Runtime acknowledgement is not proof of avatar movement. VR is the default; use gamepad mode only for games supporting conventional controllers."));
        });
        ui.add_space(SP_M);

        if ready != 3 {
            ui.label(weak(live.status.clone()));
            ui.label(weak(
                "Wake the direction sensor and move each shoe on the platform.",
            ));
            ui.add_space(SP_S);
        }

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
                "Shoe plots show raw counts on a nonlinear scale; centre means no movement.",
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
            ui.label(weak("Body"));
            ui.label(
                live.body_relative()
                    .map(|v| format!("{v:.0}°"))
                    .unwrap_or_else(|| "—".into()),
            );
            ui.label(weak("Headset"));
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

    fn sensor_card(&self, ui: &mut egui::Ui, live: &LiveState) {
        settings_card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(emphasis("Sensors", 17.0));
                ui.label(weak("USB receiver · USB powered"));

                if live.connected && live.motion_rate_hz > 0 {
                    ui.label(weak(format!("{} Hz fused motion", live.motion_rate_hz)))
                        .on_hover_text("Real direction and shoe reports drive locomotion immediately. This is the combined processing rate, not an individual sensor's sampling rate.");
                }
                if live.connected && live.output_rate_hz > 0 {
                    let report_only = live.params.refresh_hz().is_none();
                    let output_mode = if report_only {
                        "report-driven output"
                    } else {
                        "high-rate output"
                    };
                    ui.label(weak(format!("{} Hz {}", live.output_rate_hz, output_mode)))
                        .on_hover_text(if report_only {
                            "Measured movement writes triggered by real fused reports. No synthetic ticks; not an individual sensor rate."
                        } else {
                            "Measured movement writes including refreshes of the last real input. Not fresh hardware readings or the game's input polling rate."
                        });
                }

                state_badge(
                    ui,
                    &format!("{}/3 ready", ready_count(live)),
                    if ready_count(live) == 3 {
                        good()
                    } else {
                        warn()
                    },
                );
            });
            ui.separator();
            let sensors = [
                (
                    "Direction sensor",
                    live.connected,
                    live.battery,
                    live.sensor_rate_hz[0],
                ),
                (
                    "Left shoe",
                    live.left_ready,
                    live.left_battery,
                    live.sensor_rate_hz[1],
                ),
                (
                    "Right shoe",
                    live.right_ready,
                    live.right_battery,
                    live.sensor_rate_hz[2],
                ),
            ];

            ui.columns(3, |cols| {
                for (index, (col, (name, ready, battery, rate))) in
                    cols.iter_mut().zip(sensors).enumerate()
                {
                    col.push_id(name, |ui| {
                        ui.label(emphasis(name, 14.0));
                        state_badge(
                            ui,
                            connection_text(ready),
                            if ready { good() } else { muted() },
                        );
                        ui.label(weak(if rate > 0 {
                            format!("{rate} Hz input")
                        } else {
                            "— Hz input".into()
                        }))
                        .on_hover_text(
                            "Measured incoming sensor reports per second. USB endpoint polling is separate.",
                        );
                        let value = battery.filter(|b| ready && *b <= 100);

                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(
                                    value.map(|b| format!("{b}%")).unwrap_or_else(|| "—".into()),
                                )
                                .size(15.0)
                                .color(
                                    if value.is_some_and(|b| b < crate::battery::LOW_BATTERY_PERCENT) {
                                        warn()
                                    } else {
                                        text_main()
                                    },
                                ),
                            )
                            .on_hover_text("Battery");

                            if let Some(b) = value {
                                battery_bar(ui, b as f32 / 100.0);
                            }
                        });
                        let estimate = live.battery_estimates[index];

                        if value.is_some() {
                            if let Some(minutes) = estimate.remaining_minutes {
                                let remaining = crate::battery::duration(minutes);
                                let explanation = if estimate.learned {
                                    "Estimated from observed discharge during this app session; assumes similar continued use."
                                } else {
                                    "Nominal estimate using KAT's rated 7-hour runtime; actual battery life varies."
                                };

                                ui.label(weak(format!("~{remaining} left")))
                                    .on_hover_text(explanation);
                            }
                            if let Some(minutes) = estimate.charge_minutes {
                                let charge_time = crate::battery::duration(minutes);

                                ui.label(weak(format!("~{charge_time} to full")))
                                    .on_hover_text("Estimated charging time if plugged in, based on the rated one-hour full charge. Charging state is not detected.");
                            }

                            ui.label(weak(if estimate.learned {
                                "Usage estimate"
                            } else {
                                "Rated estimate"
                            }));
                        }
                    });
                }
            });
        });
    }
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
    ui.horizontal(|ui| {
        ui.label(RichText::new("● Body").color(accent()).size(12.0));
        ui.label(RichText::new("● Headset").color(text_main()).size(12.0));
    });
}
