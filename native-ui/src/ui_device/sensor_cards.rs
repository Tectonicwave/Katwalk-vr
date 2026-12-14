//! Sensor and receiver diagnostics.

use super::*;

fn connection_text(ready: bool) -> &'static str {
    if ready {
        "Receiving data"
    } else {
        "Waiting for signal"
    }
}

#[derive(Clone, Copy)]
pub(super) struct SensorReading {
    pub(super) name: &'static str,
    pub(super) ready: bool,
    pub(super) rate: u16,
    pub(super) battery: Option<u8>,
    pub(super) estimate: crate::battery::Estimate,
    pub(super) firmware: Option<u8>,
}

pub(super) fn sensor_readings(live: &LiveState) -> [SensorReading; 3] {
    let reading = |name, ready, rate, battery: Option<u8>, index: usize, firmware| SensorReading {
        name,
        ready,
        rate: if ready { rate } else { 0 },
        battery: battery.filter(|b| ready && *b <= 100),
        estimate: live.battery_estimates[index],
        firmware: if ready { firmware } else { None },
    };
    [
        reading(
            "Left shoe",
            live.left_ready,
            live.sensor_rate_hz[1],
            live.left_battery,
            1,
            None,
        ),
        reading(
            "Right shoe",
            live.right_ready,
            live.sensor_rate_hz[2],
            live.right_battery,
            2,
            None,
        ),
        reading(
            "Direction sensor",
            live.connected,
            live.sensor_rate_hz[0],
            live.battery,
            0,
            live.fw,
        ),
    ]
}

pub(super) fn sensor_cards(ui: &mut egui::Ui, live: &LiveState) {
    let readings = sensor_readings(live);
    settings_card(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(emphasis("Tracking sensors", 17.));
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
        ui.add_space(SP_XS);
        let wide = ui.available_width() >= 765.;
        if !wide {
            ui.spacing_mut().interact_size.y = 23.;
            ui.spacing_mut().item_spacing.y = 4.;
        }
        if wide {
            sensor_row(ui, None);
        }
        for sensor in readings {
            ui.separator();
            ui.push_id(sensor.name, |ui| {
                if wide {
                    sensor_row(ui, Some(sensor));
                } else if ui.available_width() >= 420. {
                    ui.horizontal_wrapped(|ui| {
                        let kind = if sensor.name == "Direction sensor" {
                            crate::ui_status::DeviceIcon::Direction
                        } else {
                            crate::ui_status::DeviceIcon::Shoe
                        };
                        let (r, p) = ui.allocate_painter(Vec2::splat(26.), egui::Sense::hover());
                        crate::ui_status::device_icon(
                            &p,
                            r.rect.center(),
                            kind,
                            if sensor.ready { accent() } else { muted() },
                        );
                        ui.label(emphasis(sensor.name, 15.));
                        state_badge(
                            ui,
                            connection_text(sensor.ready),
                            if sensor.ready { good() } else { muted() },
                        );
                        let battery = sensor
                            .battery
                            .map_or_else(|| "—".to_string(), |v| format!("{v}%"));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                emphasis(battery, 14.).color(
                                    if sensor
                                        .battery
                                        .is_some_and(|v| v < crate::battery::LOW_BATTERY_PERCENT)
                                    {
                                        warn()
                                    } else {
                                        text_main()
                                    },
                                ),
                            );
                            ui.label(weak("Battery"));
                        });
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.add_space(24.);
                        for (index, (label, value)) in sensor_values(sensor).into_iter().enumerate()
                        {
                            if index == 1 {
                                continue;
                            }
                            ui.label(weak(format!("{label}  {value}")));
                        }
                    });
                } else {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(emphasis(sensor.name, 15.));
                        state_badge(
                            ui,
                            connection_text(sensor.ready),
                            if sensor.ready { good() } else { muted() },
                        );
                    });
                    ui.horizontal_wrapped(|ui| {
                        for (label, value) in sensor_values(sensor) {
                            ui.label(weak(format!("{label}  {value}")));
                        }
                    });
                }
            });
        }
        ui.separator();
        receiver_tile(ui, live);
        let firmware = readings[2]
            .firmware
            .map(|v| format!("0x{v:02X}"))
            .unwrap_or_else(|| "—".into());
        ui.horizontal_wrapped(|ui| {
            ui.label(weak(format!("Direction firmware byte  {firmware}")))
                .on_hover_text("Raw report byte, not a verified release version");
            ui.separator();
            ui.label(weak(&live.status));
        });
    });
}

fn sensor_values(s: SensorReading) -> [(&'static str, String); 4] {
    let estimate = |value: Option<u32>| {
        value
            .filter(|_| s.battery.is_some())
            .map(|v| format!("~{}", crate::battery::duration(v)))
            .unwrap_or_else(|| "—".into())
    };
    let mut remaining = estimate(s.estimate.remaining_minutes);
    if s.battery.is_some() && s.estimate.remaining_minutes.is_some() {
        remaining.push_str(if s.estimate.learned {
            " (usage)"
        } else {
            " (rated)"
        });
    }
    [
        (
            "Input",
            if s.rate > 0 {
                format!("{} Hz", s.rate)
            } else {
                "—".into()
            },
        ),
        (
            "Battery",
            s.battery
                .map(|v| format!("{v}%"))
                .unwrap_or_else(|| "—".into()),
        ),
        ("Est. runtime", remaining),
        ("To full if charging", estimate(s.estimate.charge_minutes)),
    ]
}

fn sensor_row(ui: &mut egui::Ui, sensor: Option<SensorReading>) {
    use crate::ui_status::{DeviceIcon, device_icon};
    let width = ui.available_width();
    let (r, _) = ui.allocate_exact_size(
        egui::vec2(width, if sensor.is_some() { 31. } else { 20. }),
        egui::Sense::hover(),
    );
    let p = ui.painter();
    let at = |x: f32| r.left_center() + egui::vec2(x * width, 0.);
    let cols = [0., 0.224, 0.430, 0.527, 0.68, 0.85];
    let Some(s) = sensor else {
        for (x, title) in cols.into_iter().zip([
            "Sensor",
            "Signal",
            "Input",
            "Battery",
            "Est. runtime",
            "To full if charging",
        ]) {
            p.text(
                at(x),
                egui::Align2::LEFT_CENTER,
                title,
                egui::FontId::proportional(12.),
                muted(),
            );
        }
        return;
    };
    let signal = if s.ready { good() } else { muted() };
    device_icon(
        p,
        at(0.) + Vec2::new(13., 0.),
        if s.name == "Direction sensor" {
            DeviceIcon::Direction
        } else {
            DeviceIcon::Shoe
        },
        if s.ready { accent() } else { muted() },
    );
    p.text(
        at(0.) + Vec2::new(34., 0.),
        egui::Align2::LEFT_CENTER,
        s.name,
        semibold_font(14.),
        text_main(),
    );
    p.circle_filled(at(cols[1]) + Vec2::new(3., 0.), 3., signal);
    p.text(
        at(cols[1]) + Vec2::new(14., 0.),
        egui::Align2::LEFT_CENTER,
        connection_text(s.ready),
        egui::FontId::proportional(13.),
        signal,
    );
    for ((_, value), x) in sensor_values(s).into_iter().zip(&cols[2..]) {
        p.text(
            at(*x),
            egui::Align2::LEFT_CENTER,
            value,
            semibold_font(13.),
            if s.ready { text_main() } else { muted() },
        );
    }
    if let Some(battery) = s.battery {
        let track =
            egui::Rect::from_center_size(at(cols[3]) + Vec2::new(64., 0.), Vec2::new(42., 5.));
        p.rect_filled(track, 2., border());
        if battery > 0 {
            p.rect_filled(
                egui::Rect::from_min_size(
                    track.min,
                    Vec2::new(track.width() * battery as f32 / 100., 5.),
                ),
                2.,
                if battery < crate::battery::LOW_BATTERY_PERCENT {
                    warn()
                } else {
                    good()
                },
            );
        }
    }
    ui.interact(r,ui.scope_id().with("sensor-data"),egui::Sense::hover()).on_hover_text("Input is measured reports per second. Runtime uses rated capacity or observed discharge. Charging is estimated, not detected.");
}

fn receiver_tile(ui: &mut egui::Ui, live: &LiveState) {
    ui.horizontal_wrapped(|ui|{
    ui.label(emphasis("USB receiver", 15.0));
    let data = ready_count(live) > 0;
    state_badge(
        ui,
        if data {
            "Sensor data received"
        } else {
            "No fresh sensor data"
        },
        if data { good() } else { muted() },
    );
    ui.label(weak("USB powered"));
    ui.separator();
    ui.label(weak(if live.connected && live.motion_rate_hz > 0 {
        format!("{} Hz fused motion", live.motion_rate_hz)
    } else {
        "Fused motion: —".into()
    }))
    .on_hover_text(
        "Combined motion processing rate, not an individual sensor or USB polling rate.",
    );
    let report_only = live.params.refresh_hz().is_none();
    ui.label(weak(if live.connected && live.output_rate_hz > 0 {
        format!(
            "{} Hz {} output",
            live.output_rate_hz,
            if report_only { "report-driven" } else { "high-rate" },
        )
    } else {
        "Movement output: —".into()
    }))
    .on_hover_text(if report_only {
        "Measured movement writes triggered by real fused reports. No synthetic ticks."
    } else {
        "Measured movement writes including refreshes of the last real input; not fresh hardware readings or the game's input polling rate."
    });
    });
}
