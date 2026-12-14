//! Persistent hardware and activity status; unknown measurements stay unknown.

use super::*;

#[derive(Clone, Copy)]
pub(super) enum DeviceIcon {
    Headset,
    Controller,
    Direction,
    Shoe,
}

pub(super) fn device_icon(
    painter: &egui::Painter,
    center: egui::Pos2,
    kind: DeviceIcon,
    color: Color32,
) {
    let stroke = Stroke::new(1.7, color);
    let at = |x, y| center + Vec2::new(x, y);

    match kind {
        DeviceIcon::Headset => {
            painter.rect_stroke(
                egui::Rect::from_center_size(center, Vec2::new(20.0, 12.0)),
                4.0,
                stroke,
                egui::StrokeKind::Inside,
            );
            painter.line_segment([at(-10.0, -2.0), at(-13.0, -5.0)], stroke);
            painter.line_segment([at(10.0, -2.0), at(13.0, -5.0)], stroke);
            painter.line_segment([at(-3.0, 6.0), at(0.0, 3.0)], stroke);
            painter.line_segment([at(0.0, 3.0), at(3.0, 6.0)], stroke);
        }
        DeviceIcon::Controller => {
            painter.circle_stroke(at(-1.5, -5.0), 5.7, stroke);
            painter.add(egui::Shape::closed_line(
                vec![
                    at(-4.5, -2.5),
                    at(2.5, -1.0),
                    at(5.0, 8.0),
                    at(1.0, 11.0),
                    at(-2.0, 8.0),
                ],
                stroke,
            ));
            painter.circle_filled(at(-1.0, 0.5), 1.4, color);
        }
        DeviceIcon::Direction => {
            painter.circle_stroke(center, 9.0, stroke);
            painter.add(egui::Shape::closed_line(
                vec![at(0.0, -6.0), at(4.0, 5.0), at(0.0, 3.0), at(-4.0, 5.0)],
                stroke,
            ));
        }
        DeviceIcon::Shoe => {
            painter.add(egui::Shape::closed_line(
                vec![
                    at(-10.0, -1.5),
                    at(-10.0, -6.0),
                    at(-5.0, -7.0),
                    at(-2.0, -1.0),
                    at(3.0, 1.0),
                    at(9.5, 1.0),
                    at(11.0, 4.0),
                    at(10.0, 7.0),
                    at(-9.0, 7.0),
                    at(-11.0, 4.5),
                ],
                stroke,
            ));
            painter.line_segment([at(-10.0, 4.5), at(10.0, 4.5)], stroke);
            painter.line_segment([at(-3.0, -0.5), at(0.0, -2.0)], stroke);
        }
    }
}

fn battery_value(ready: bool, battery: Option<u8>) -> Option<u8> {
    battery.filter(|b| ready && *b <= 100)
}

struct StatusItem<'a> {
    kind: DeviceIcon,
    label: &'a str,
    full: &'a str,
    ready: Option<bool>,
    battery: Option<u8>,
    detail: &'a str,
}

fn device_cell(ui: &mut egui::Ui, item: StatusItem<'_>, width: f32) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 39.0), egui::Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let painter = ui.painter().with_clip_rect(rect);

    if response.hovered() || response.has_focus() {
        painter.rect_filled(rect, 5.0, surface_hi());
    }
    if response.has_focus() {
        painter.rect_stroke(
            rect,
            5.0,
            Stroke::new(1.0, accent()),
            egui::StrokeKind::Inside,
        );
    }

    let color = if item.ready == Some(true) {
        accent()
    } else {
        faint()
    };
    let icon = egui::pos2(rect.left() + 14.0, rect.center().y);
    device_icon(&painter, icon, item.kind, color);
    let signal = icon + Vec2::new(10.0, 10.0);

    match item.ready {
        Some(true) => {
            painter.circle_filled(signal, 2.6, good());
        }
        Some(false) => {
            painter.circle_stroke(signal, 2.5, Stroke::new(1.25, warn()));
        }
        None => {}
    }

    let battery = battery_value(item.ready == Some(true), item.battery);
    let value = battery
        .map(|b| format!("{b}%"))
        .unwrap_or_else(|| "—".into());
    let value_color = match battery {
        Some(b) if b < crate::battery::LOW_BATTERY_PERCENT => warn(),
        Some(_) => text_main(),
        None => muted(),
    };
    let x = rect.left() + if width >= 100. { 36. } else { 30. };
    let label_size = if width >= 82.0 { 12.0 } else { 11.0 };
    let label = elide_text(
        &painter,
        if width >= 125. {
            match item.label {
                "HMD" => "Headset",
                "L ctrl" => "Left controller",
                "R ctrl" => "Right controller",
                "Dir." => "Direction",
                "L shoe" => "Left shoe",
                "R shoe" => "Right shoe",
                other => other,
            }
        } else if width < 76. {
            match item.label {
                "L shoe" => "Left",
                "R shoe" => "Right",
                other => other,
            }
        } else {
            item.label
        },
        egui::FontId::proportional(label_size),
        muted(),
        (rect.right() - x).max(1.0),
    );
    painter.galley(
        egui::pos2(x, rect.top() + 10.0 - label.size().y / 2.0),
        label,
        muted(),
    );
    painter.text(
        egui::pos2(x, rect.top() + 27.0),
        egui::Align2::LEFT_CENTER,
        value,
        semibold_font(14.0),
        value_color,
    );

    if let Some(b) = battery
        && width >= 84.0
    {
        let body = egui::Rect::from_min_size(
            egui::pos2(rect.right() - 19.0, rect.top() + 23.0),
            Vec2::new(13.0, 8.0),
        );
        painter.rect_stroke(
            body,
            2.0,
            Stroke::new(1.0, muted()),
            egui::StrokeKind::Inside,
        );
        painter.rect_filled(
            egui::Rect::from_min_size(
                egui::pos2(body.right(), body.top() + 2.5),
                Vec2::new(2.0, 3.0),
            ),
            0.0,
            muted(),
        );

        if b > 0 {
            painter.rect_filled(
                egui::Rect::from_min_size(
                    body.min + Vec2::new(2.0, 2.0),
                    Vec2::new(9.0 * b as f32 / 100.0, 4.0),
                ),
                1.0,
                if b < crate::battery::LOW_BATTERY_PERCENT {
                    warn()
                } else {
                    good()
                },
            );
        }
    }
    let tip = format!(
        "{}\n{}\n{}",
        item.full,
        item.detail,
        battery
            .map(|b| format!("Last reported battery: {b}%"))
            .unwrap_or_else(|| "Battery unavailable".into())
    );
    let response = response.on_hover_text(tip);

    response.clicked() || (response.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
}

fn metric(ui: &mut egui::Ui, width: f32, title: &str, value: &str) {
    let (r, response) = ui.allocate_exact_size(Vec2::new(width, 39.0), egui::Sense::hover());
    let p = ui.painter().with_clip_rect(r);
    let label_size = if width >= 85.0 { 12.0 } else { 11.0 };
    let label = elide_text(
        &p,
        title,
        egui::FontId::proportional(label_size),
        muted(),
        width - 8.0,
    );
    p.galley(
        egui::pos2(r.left() + 4.0, r.top() + 10.0 - label.size().y / 2.0),
        label,
        muted(),
    );
    let full = p.layout_no_wrap(value.to_owned(), semibold_font(15.0), text_main());
    let font_size = (15.0 * (width - 8.0) / full.size().x.max(1.0)).clamp(11.0, 15.0);
    let value_galley = elide_text(
        &p,
        value,
        semibold_font(font_size),
        text_main(),
        width - 8.0,
    );
    p.galley(
        egui::pos2(r.left() + 4.0, r.top() + 27.0 - value_galley.size().y / 2.0),
        value_galley,
        text_main(),
    );
    response.on_hover_text(format!(
        "{title}: {value}\nToday's recorded activity; steps, distance and calories are estimates."
    ));
}

impl KatwalkApp {
    pub(super) fn status_bar(&mut self, ui: &mut egui::Ui, live: &LiveState, now: f64) {
        let today = activity::today();
        let totals =
            activity::Totals::from(self.activity.sessions.iter().filter(|s| s.day == today));
        let pose = live.connected && live.hmd_yaw.is_some_and(|v| v.is_finite());
        let items = [
            StatusItem {
                kind: DeviceIcon::Headset,
                label: "HMD",
                full: "VR headset",
                ready: pose.then_some(true),
                battery: None,
                detail: if pose {
                    "Pose available; battery not reported"
                } else {
                    "No fresh pose available"
                },
            },
            StatusItem {
                kind: DeviceIcon::Controller,
                label: "L ctrl",
                full: "Left VR controller",
                ready: None,
                battery: None,
                detail: "Controller telemetry not reported by this OpenXR layer",
            },
            StatusItem {
                kind: DeviceIcon::Controller,
                label: "R ctrl",
                full: "Right VR controller",
                ready: None,
                battery: None,
                detail: "Controller telemetry not reported by this OpenXR layer",
            },
            StatusItem {
                kind: DeviceIcon::Direction,
                label: "Dir.",
                full: "KAT direction sensor",
                ready: Some(live.connected),
                battery: live.battery,
                detail: if live.connected {
                    "Receiving data"
                } else {
                    &live.status
                },
            },
            StatusItem {
                kind: DeviceIcon::Shoe,
                label: "L shoe",
                full: "Left shoe sensor",
                ready: Some(live.left_ready),
                battery: live.left_battery,
                detail: if live.left_ready {
                    "Receiving data"
                } else {
                    "Waiting for signal"
                },
            },
            StatusItem {
                kind: DeviceIcon::Shoe,
                label: "R shoe",
                full: "Right shoe sensor",
                ready: Some(live.right_ready),
                battery: live.right_battery,
                detail: if live.right_ready {
                    "Receiving data"
                } else {
                    "Waiting for signal"
                },
            },
        ];
        let calibrating = self.calibration.active();
        let pending = self.recenter_pending.is_some();
        let available = ui.available_width();
        // Wrap metrics onto a second row when device information would otherwise clip.
        let compact = available < 850.0;
        let gap = 3.0;
        let button_width = 108.0;
        let home = self.page == Page::Live;
        let flexible = available - button_width - 36.0 - 1.0;
        let device_w = if compact {
            ((available - 16.0) / 6.0).clamp(62.0, 86.0)
        } else {
            if home {
                (flexible - 145.) / 6.
            } else {
                (flexible * 0.56 / 6.0).max(63.0)
            }
        };
        let metric_w = if compact {
            ((available - button_width - 20.0) / 4.0).max(58.0)
        } else {
            flexible * 0.44 / 4.0
        };
        let mut go_device = false;
        let mut recenter = false;
        let unknown = self.activity.error.is_some() && self.activity.sessions.is_empty();
        let metric_values = [
            (
                "Steps today",
                if unknown {
                    "—".into()
                } else {
                    format!("≈{:.0}", totals.steps)
                },
            ),
            (
                "Active time",
                if unknown {
                    "—".into()
                } else {
                    activity::duration_label(totals.seconds)
                },
            ),
            ("Distance", activity::distance_label(totals.distance_km)),
            ("Est. kcal", activity::calories_label(totals.calories_kcal)),
        ];
        let mut calibration = false;
        let mut metrics = |ui: &mut egui::Ui| {
            if home && !compact {
                calibration = ui
                    .add_sized([142., 32.], egui::Button::new("Calibration"))
                    .on_hover_text("Open automatic movement calibration")
                    .clicked();
                ui.add_space(8.);
            } else {
                for (title, value) in &metric_values {
                    metric(ui, metric_w, title, value);
                }
            }

            let label = if calibrating {
                "Calibrating"
            } else if pending {
                "Recentering…"
            } else {
                "Recenter"
            };
            recenter = ui
                .add_enabled_ui(live.connected && !calibrating && !pending, |ui| {
                    ui.add_sized(
                        Vec2::new(button_width, 32.0),
                        egui::Button::new(emphasis(label, 13.0)),
                    )
                })
                .inner
                .on_hover_text("Face forward, then recenter (R)")
                .clicked();
        };

        if compact {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for item in items {
                    go_device |= device_cell(ui, item, device_w);
                }
            });

            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                metrics(ui);
            });
        } else {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for item in items {
                    go_device |= device_cell(ui, item, device_w);
                }

                let (line, _) = ui.allocate_exact_size(Vec2::new(1.0, 30.0), egui::Sense::hover());
                ui.painter()
                    .vline(line.center().x, line.y_range(), Stroke::new(1.0, border()));
                metrics(ui);
            });
        }
        if calibration && !calibrating {
            self.settings_mode = 0;
            self.page = Page::Settings;
        }
        if go_device && !calibrating {
            self.page = Page::Device;
        }
        if recenter {
            self.request_recenter(live, now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_status_does_not_invent_or_show_stale_percentages() {
        assert_eq!(battery_value(false, Some(81)), None);
        assert_eq!(battery_value(true, None), None);
        assert_eq!(battery_value(true, Some(101)), None);
        assert_eq!(battery_value(true, Some(0)), Some(0));
        assert_eq!(battery_value(true, Some(12)), Some(12));
    }
}
