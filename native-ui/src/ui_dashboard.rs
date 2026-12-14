//! Live tracking and local activity. All metrics use the journal or fresh device reports.
use super::*;
use egui::{Align2, FontId, Rect, pos2, vec2};

impl KatwalkApp {
    pub(super) fn dashboard_page(
        &mut self,
        ui: &mut egui::Ui,
        live: &LiveState,
        ctx: &egui::Context,
    ) {
        let today = activity::today();
        let totals =
            activity::Totals::from(self.activity.sessions.iter().filter(|s| s.day == today));
        let unknown = self.activity.error.is_some() && self.activity.sessions.is_empty();
        let h = ui.available_height().min(1070.);

        ui.spacing_mut().item_spacing.y = 0.;
        let error_height = if let Some(error) = &self.activity.error {
            let response = ui
                .add(egui::Label::new(RichText::new(error).color(warn())).truncate())
                .on_hover_text(error);
            ui.add_space(6.);
            response.rect.height() + 6.
        } else {
            0.
        };
        let height = (h - error_height).max(400.);
        let compact = height < 570.;
        let gap = if compact { 10. } else { 18. };
        let hero = (height * 0.395)
            .clamp(148., 360.)
            .min(ui.available_width() / 3.)
            .min(height - 282.);
        self.tracking_banner(ui, live, ctx, hero);
        let row = if compact { 56. } else { 72. };
        self.session_row(ui, live, row);
        ui.add_space(gap);
        let heading = if compact { 30. } else { 36. };
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), heading),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.label(emphasis("Today", if compact { 18. } else { 21. }));
                let count = match totals.count {
                    1 => "1 walk".into(),
                    n => format!("{n} walks"),
                };
                ui.label(weak(if unknown {
                    "History unavailable".into()
                } else {
                    format!("{}   ·   {count}   ·   Local activity", today)
                }));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.link("Walk history").clicked() {
                        self.selected_day = None;
                        self.profile_mode = 0;
                        self.page = Page::Profile;
                    }
                });
            },
        );
        let metrics = if compact { 65. } else { 86. };
        measurements(ui, &totals, unknown, metrics);
        ui.add_space(gap);
        let bottom = (height - hero - row - heading - metrics - 2. * gap - 3.).max(108.);
        let (rect, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), bottom), egui::Sense::hover());
        let split = rect.left() + rect.width() * 0.64;
        let week = Rect::from_min_max(rect.min, pos2(split - gap, rect.bottom()));
        let goal = Rect::from_min_max(pos2(split, rect.top()), rect.max);
        self.week(ui, week, &today, unknown);
        self.goal(ui, goal, &totals, unknown);
    }

    fn tracking_banner(
        &mut self,
        ui: &mut egui::Ui,
        live: &LiveState,
        ctx: &egui::Context,
        height: f32,
    ) {
        let texture = self.panorama.get_or_insert_with(|| {
            let img = image::load_from_memory(include_bytes!("../assets/ridgeline.png"))
                .expect("bundled panorama");
            let max = ctx.input(|i| i.max_texture_side) as u32;
            let mut img = if img.width() > max {
                img.thumbnail(max, max)
            } else {
                img
            }
            .into_rgba8();
            // Keep the action and readiness message legible over the mountain.
            let w = img.width() as f32;
            for (x, _, pixel) in img.enumerate_pixels_mut() {
                let weight = ((x as f32 / w - 0.28) * 3.7).clamp(0., 1.);
                for v in &mut pixel.0[..3] {
                    *v = (*v as f32 * (0.56 + weight * 0.44)) as u8;
                }
            }
            ctx.load_texture(
                "ridgeline",
                egui::ColorImage::from_rgba_unmultiplied(
                    [img.width() as usize, img.height() as usize],
                    &img,
                ),
                egui::TextureOptions::LINEAR,
            )
        });
        let (r, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), height), egui::Sense::hover());
        let crop = (3. * height / r.width()).min(1.);
        let y = (1. - crop) * 0.54;
        egui::Image::from_texture(&*texture)
            .uv(Rect::from_min_max(pos2(0., y), pos2(1., y + crop)))
            .corner_radius(12.)
            .paint_at(ui, r);
        let ready = ui_device::ready_count(live);
        let compact = height < 205. || r.width() < 1000.;
        let left = r.left() + if compact { 24. } else { 34. };
        let top = r.center().y - if compact { 55. } else { 73. };
        let p = ui.painter();
        let title = if ready < 3 {
            "Waiting for sensors"
        } else if live.sprinting {
            "Running"
        } else if live.moving {
            "Walking"
        } else {
            "Ready to walk"
        };
        let sub = if ready == 3 {
            format!(
                "3/3 ready    ·    {} spm    ·    {:.0}% game input",
                live.cadence_spm,
                live.stick[0].hypot(live.stick[1]) * 100.
            )
        } else if !live.connected {
            format!("{ready}/3 ready    ·    Wake the sensors and check USB.")
        } else {
            format!("{ready}/3 ready    ·    Move your shoes on the platform.")
        };
        p.text(
            pos2(left, top),
            Align2::LEFT_TOP,
            title,
            display_font(if compact { 27. } else { 34. }),
            Color32::WHITE,
        );
        let line = top + if compact { 48. } else { 62. };
        p.circle_filled(
            pos2(left + 4., line),
            3.5,
            if ready == 3 { good() } else { warn() },
        );
        p.text(
            pos2(left + 16., line),
            Align2::LEFT_CENTER,
            sub,
            FontId::proportional(if compact { 13. } else { 14. }),
            Color32::from_rgb(225, 233, 242),
        );
        let rect = Rect::from_min_size(
            pos2(left, top + if compact { 74. } else { 101. }),
            vec2(138., if compact { 34. } else { 39. }),
        );
        if ui
            .place(
                rect,
                egui::Button::new(emphasis("View devices", 14.).color(bg_top()))
                    .fill(accent())
                    .stroke(Stroke::NONE)
                    .corner_radius(7.),
            )
            .clicked()
        {
            self.page = Page::Device;
        }
    }

    fn session_row(&mut self, ui: &mut egui::Ui, live: &LiveState, h: f32) {
        let name = self.running_name(live);
        let preset = self.with_store(|s| s.active.clone());
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), egui::Sense::hover());
        let p = ui.painter();
        p.hline(rect.x_range(), rect.bottom(), Stroke::new(1., border()));
        let mid = rect.center().y;
        paint_nav_icon(p, Page::Games, pos2(rect.left() + 12., mid), muted());
        let width = rect.width() - 404.;
        let name = name.as_deref().unwrap_or("No game running");
        let g = elide_text(p, name, semibold_font(15.), text_main(), width);
        let label = Rect::from_min_size(pos2(rect.left() + 34., mid - g.size().y / 2.), g.size());
        p.galley(label.min, g, text_main());
        if ui
            .interact(label, ui.scope_id().with("session"), egui::Sense::click())
            .on_hover_text(format!("{name} · Open library"))
            .clicked()
        {
            self.page = Page::Games;
        }
        let profile = format!("Profile: {preset}");
        let g = elide_text(p, &profile, FontId::proportional(13.), muted(), 166.);
        let label = Rect::from_min_size(
            pos2(rect.right() - 202. - g.size().x, mid - g.size().y / 2.),
            g.size(),
        );
        p.galley(label.min, g, muted());
        ui.interact(label, ui.scope_id().with("preset"), egui::Sense::hover())
            .on_hover_text(profile);
        if ui
            .place(
                Rect::from_center_size(rect.right_center() - vec2(91., 0.), vec2(182., 34.)),
                egui::Button::new("Configure movement"),
            )
            .clicked()
        {
            self.settings_game = self.running_id(live);
            self.settings_mode = 1;
            self.page = Page::Settings;
        }
    }

    fn week(&mut self, ui: &mut egui::Ui, r: Rect, today: &str, unknown: bool) {
        let p = ui.painter();
        p.rect_filled(r, 10., surface());
        let pad = if r.height() < 145. { 14. } else { 20. };
        let r = r.shrink2(vec2(pad, pad * 0.72));
        p.text(
            r.left_top(),
            Align2::LEFT_TOP,
            "Last 7 days",
            semibold_font(16.),
            text_main(),
        );
        if unknown {
            p.text(
                r.center(),
                Align2::CENTER_CENTER,
                "Activity unavailable",
                FontId::proportional(13.),
                muted(),
            );
            return;
        }
        let days: Vec<_> = activity::recent_days(today, 7)
            .into_iter()
            .rev()
            .map(|day| {
                let seconds = self
                    .activity
                    .sessions
                    .iter()
                    .filter(|s| s.day == day)
                    .map(|s| s.seconds)
                    .sum::<f64>();
                (day, seconds)
            })
            .collect();
        let seconds = days.iter().map(|(_, s)| *s).sum();
        p.text(
            r.right_top() + vec2(0., 2.),
            Align2::RIGHT_TOP,
            format!("{} active", activity::duration_label(seconds)),
            FontId::proportional(13.),
            muted(),
        );
        let plot = Rect::from_min_max(r.min + vec2(0., 39.), r.max - vec2(0., 23.));
        let peak = days.iter().map(|(_, s)| *s).fold(60.0_f64, f64::max);
        let slot = plot.width() / days.len().max(1) as f32;
        for f in [0., 0.5, 1.] {
            if seconds == 0. && f > 0. {
                continue;
            }
            p.hline(
                plot.x_range(),
                plot.bottom() - f * plot.height(),
                Stroke::new(1., if f == 0. { border() } else { fa(border(), 120) }),
            );
        }
        for (i, (day, s)) in days.iter().enumerate() {
            let x = plot.left() + (i as f32 + 0.5) * slot;
            let cell = Rect::from_min_size(
                pos2(x - slot / 2., plot.top() - 16.),
                vec2(slot, plot.height() + 39.),
            );
            let resp = ui
                .interact(cell, ui.scope_id().with(("day", day)), egui::Sense::click())
                .on_hover_text(format!(
                    "{day}  ·  {} active\nOpen walk history",
                    activity::duration_label(*s)
                ));
            if resp.clicked() {
                self.selected_day = if day == today {
                    None
                } else {
                    Some(day.clone())
                };
                self.profile_mode = 0;
                self.page = Page::Profile;
            }
            let selected = resp.hovered() || resp.has_focus();
            if selected {
                p.rect_filled(cell.shrink(1.), 5., fa(accent(), 26));
            }
            let color = if day == today || selected {
                accent()
            } else {
                muted()
            };
            if *s > 0. {
                let h = (*s / peak) as f32 * plot.height();
                let w = (slot * 0.44).min(38.);
                p.rect_filled(
                    Rect::from_center_size(pos2(x, plot.bottom() - h / 2.), vec2(w, h)),
                    4f32.min(h / 2.),
                    if day == today || selected {
                        accent()
                    } else {
                        mix(surface(), accent(), 0.65)
                    },
                );
                p.text(
                    pos2(x, plot.bottom() - h - 2.),
                    Align2::CENTER_BOTTOM,
                    if *s < 60. {
                        "<1m".into()
                    } else {
                        format!("{:.0}m", s / 60.)
                    },
                    FontId::proportional(11.),
                    text_main(),
                );
            }
            p.text(
                pos2(x, r.bottom()),
                Align2::CENTER_BOTTOM,
                if day == today {
                    "Today"
                } else {
                    weekday(day).unwrap_or(day)
                },
                FontId::proportional(12.),
                color,
            );
        }
        if seconds == 0. {
            p.text(
                plot.center() - vec2(0., 4.),
                Align2::CENTER_CENTER,
                "No active minutes recorded this week",
                FontId::proportional(13.),
                muted(),
            );
        }
    }

    fn goal(&mut self, ui: &mut egui::Ui, r: Rect, totals: &activity::Totals, unknown: bool) {
        let p = ui.painter();
        p.rect_filled(r, 10., surface());
        let pad = if r.height() < 145. { 14. } else { 20. };
        let inner = r.shrink2(vec2(pad, pad * 0.72));
        p.text(
            inner.left_top(),
            Align2::LEFT_TOP,
            "Daily goal",
            semibold_font(16.),
            text_main(),
        );
        let goal = self.activity.profile.goal();
        let edit = Rect::from_min_size(inner.right_top() - vec2(60., 4.), vec2(60., 28.));
        if ui
            .place(
                edit,
                egui::Link::new(if goal.is_some() {
                    "Edit goal"
                } else {
                    "Set goal"
                }),
            )
            .clicked()
        {
            self.profile_mode = 1;
            self.page = Page::Profile;
        }
        let p = ui.painter();
        if let Some(goal) = goal {
            let minutes = totals.seconds / 60.;
            let fraction = if unknown {
                0.
            } else {
                (minutes / goal).clamp(0., 1.) as f32
            };
            let center = inner.center().y - 3.;
            let title = if unknown {
                "—".into()
            } else {
                format!("{minutes:.1}")
            };
            let a = p.text(
                pos2(inner.left(), center),
                Align2::LEFT_CENTER,
                title,
                display_font(if r.height() < 145. { 21. } else { 28. }),
                text_main(),
            );
            p.text(
                pos2(a.right() + 7., center + 2.),
                Align2::LEFT_CENTER,
                format!("/ {goal:.0} min"),
                FontId::proportional(14.),
                muted(),
            );
            let y = inner.bottom() - 24.;
            let track = Rect::from_min_size(pos2(inner.left(), y), vec2(inner.width(), 6.));
            p.rect_filled(track, 3., border());
            if fraction > 0. {
                p.rect_filled(
                    Rect::from_min_size(track.min, vec2(track.width() * fraction, 6.)),
                    3.,
                    accent(),
                );
            }
            p.text(
                inner.left_bottom() + vec2(0., 4.),
                Align2::LEFT_BOTTOM,
                if unknown {
                    "Progress unavailable".into()
                } else if minutes >= goal {
                    "Goal reached".into()
                } else {
                    format!("{:.0} min remaining", (goal - minutes).ceil())
                },
                FontId::proportional(12.),
                if !unknown && minutes >= goal {
                    good()
                } else {
                    muted()
                },
            );
        } else {
            p.text(
                inner.left_center() + vec2(0., 8.),
                Align2::LEFT_CENTER,
                "Set a daily active-time target.",
                FontId::proportional(13.),
                muted(),
            );
        }
    }
}

/// Gregorian weekday for a local ISO calendar date, independent of UTC and DST.
fn weekday(day: &str) -> Option<&'static str> {
    let mut year = day.get(..4)?.parse::<usize>().ok()?;
    let month = day.get(5..7)?.parse::<usize>().ok()?;
    let d = day.get(8..10)?.parse::<usize>().ok()?;
    let offset = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4].get(month.checked_sub(1)?)?;
    if month < 3 {
        year = year.checked_sub(1)?;
    }
    Some(
        ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"]
            [(year + year / 4 - year / 100 + year / 400 + offset + d) % 7],
    )
}

fn measurements(ui: &mut egui::Ui, totals: &activity::Totals, unknown: bool, height: f32) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), egui::Sense::hover());
    let p = ui.painter();
    for (i, (title, value)) in [
        ("Est. steps", format!("{:.0}", totals.steps)),
        ("Active time", activity::duration_label(totals.seconds)),
        (
            "Est. distance",
            activity::distance_label(totals.distance_km),
        ),
        (
            "Est. calories",
            activity::calories_label(totals.calories_kcal),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let x = r.left() + i as f32 * r.width() / 4.;
        if i > 0 {
            p.vline(
                x - 18.,
                r.center().y - 20. ..=r.center().y + 20.,
                Stroke::new(1., border()),
            );
        }
        let y = r.center().y;
        p.text(
            pos2(x, y - 16.),
            Align2::LEFT_CENTER,
            title,
            FontId::proportional(13.),
            muted(),
        );
        p.text(
            pos2(x, y + 9.),
            Align2::LEFT_CENTER,
            if unknown { "—" } else { &value },
            display_font(if height < 70. { 23. } else { 28. }),
            text_main(),
        );
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn local_day_labels_cover_year_boundaries_and_leap_years() {
        assert_eq!(super::weekday("2026-12-12"), Some("Sat"));
        assert_eq!(super::weekday("2024-02-29"), Some("Thu"));
        assert_eq!(super::weekday("2025-01-01"), Some("Wed"));
        assert_eq!(super::weekday("2026-00-01"), None);
    }
}
