//! Page rendering and page-specific controls.

use super::*;

impl KatwalkApp {
    pub(super) fn dashboard_page(
        &mut self,
        ui: &mut egui::Ui,
        live: &LiveState,
        _ctx: &egui::Context,
    ) {
        let roomy = ui_height(ui) >= 720.0;
        let today = activity::today();
        let totals =
            activity::Totals::from(self.activity.sessions.iter().filter(|s| s.day == today));
        let history_unknown = self.activity.error.is_some() && self.activity.sessions.is_empty();
        let gap = if roomy { SP_L } else { SP_S };

        if !roomy {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.spacing_mut().interact_size.y = 24.0;
        }

        ui.horizontal(|ui| {
            ui.label(emphasis("Today", 17.0));
            ui.label(weak(&today));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.link("Walk history").clicked() {
                    self.selected_day = None;
                    self.profile_mode = 0;
                    self.page = Page::Profile;
                }
            });
        });

        settings_card(ui, |ui| {
            if history_unknown {
                ui.label(weak("Activity history unavailable"));
                ui.columns(4, |cols| {
                    for (col, label) in cols.iter_mut().zip([
                        "Est. steps",
                        "Active time",
                        "Est. distance",
                        "Est. calories",
                    ]) {
                        col.label(weak(label));
                        col.label(emphasis("—", 23.0));
                    }
                });
            } else {
                activity_measurements(ui, &totals);
            }

            ui.label(weak(
                (if history_unknown {
                    "Walk count unavailable".into()
                } else {
                    format!(
                        "{} {}",
                        totals.count,
                        if totals.count == 1 {
                            "walk today"
                        } else {
                            "walks today"
                        }
                    )
                })
                .to_string(),
            ));
        });
        ui.add_space(gap);
        settings_card(ui, |ui| {
            let width = ui.available_width();

            if width >= 520.0 {
                let separation = 20.0;
                let left = (width - separation) * 0.62;
                let right = width - separation - left;

                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = separation;
                    ui.allocate_ui_with_layout(
                        Vec2::new(left, 0.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(left);
                            self.fitness_week(ui, &today, roomy, history_unknown);
                        },
                    );

                    ui.allocate_ui_with_layout(
                        Vec2::new(right, 0.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(right);
                            self.dashboard_goal(ui, &totals);
                        },
                    );
                });
            } else {
                self.fitness_week(ui, &today, false, history_unknown);
                ui.separator();
                self.dashboard_goal(ui, &totals);
            }
        });
        ui.add_space(gap);
        self.dashboard_tracking(ui, live);
        self.dashboard_session(ui, live);

        if let Some(error) = &self.activity.error {
            ui.label(RichText::new(error).color(warn()));
        }
    }

    pub(super) fn dashboard_chart(&mut self, ui: &mut egui::Ui, today: &str) {
        settings_card(ui, |ui| {
            ui.label(emphasis("Activity by hour", 17.0));
            let mut metric = self.activity_metric;

            if segmented(
                ui,
                "daily_metric",
                &["Steps", "Distance", "Calories"],
                &mut metric,
            ) {
                self.activity_metric = metric;
            }

            ui.label(weak("Estimated totals by session start hour"));
            let mut values = [0.0_f64; 24];
            let mut missing = false;

            for session in self.activity.sessions.iter().filter(|s| s.day == today) {
                let value = match metric {
                    0 => Some(session.steps),
                    1 => session.distance_km,
                    _ => session.calories_kcal,
                };

                match (activity::hour(session.start), value) {
                    (Some(hour), Some(value)) => values[hour] += value,
                    _ => missing = true,
                }
            }
            if missing {
                ui.label(weak(
                    "Some sessions lack this metric; chart shows recorded estimates only.",
                ));
            }

            hourly_chart(
                ui,
                &values,
                match metric {
                    0 => "steps",
                    1 => "km",
                    _ => "kcal",
                },
            );

            if let Some((hour, value)) = values
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(b.1))
                .filter(|(_, v)| **v > 0.0)
            {
                ui.label(
                    RichText::new(format!(
                        "Most active start hour  ·  {hour:02}:00  ({value:.1})"
                    ))
                    .color(accent())
                    .size(12.0),
                );
            } else {
                ui.label(weak("No recorded activity for this metric yet."));
            }
        });
    }

    fn dashboard_session(&mut self, ui: &mut egui::Ui, live: &LiveState) {
        let name = self.running_name(live);
        let id = self.running_id(live);
        let preset = self.with_store(|store| store.active.clone());
        ui.separator();
        ui.horizontal(|ui| {
            let (r, p) = ui.allocate_painter(Vec2::splat(26.0), egui::Sense::hover());
            paint_nav_icon(&p, Page::Games, r.rect.center(), muted());
            let width = (ui.available_width() - 186.0).max(80.0);

            ui.allocate_ui_with_layout(
                Vec2::new(width, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(width);
                    let name = name.as_deref().unwrap_or("No game running");
                    ui.add(egui::Label::new(emphasis(name, 15.0)).truncate())
                        .on_hover_text(name);
                    ui.add(
                        egui::Label::new(weak(format!("Movement profile: {preset}"))).truncate(),
                    );
                },
            );
            if pill_button(ui, "Configure movement", false, true).clicked() {
                self.settings_game = id.clone();
                self.settings_mode = 1;
                self.page = Page::Settings;
            }
        });
    }

    fn dashboard_goal(&mut self, ui: &mut egui::Ui, totals: &activity::Totals) {
        ui.horizontal_wrapped(|ui| {
            ui.label(emphasis("Daily goal", 17.0));

            if self.activity.profile.goal().is_some() && ui.link("Edit goal").clicked() {
                self.profile_mode = 1;
                self.page = Page::Profile;
            }
        });
        if let Some(goal) = self.activity.profile.goal() {
            if self.activity.error.is_some() && self.activity.sessions.is_empty() {
                ui.label(emphasis("—", 30.0));
                ui.label(weak(format!("Target: {goal:.0} min")));
                ui.label(weak("Progress unavailable"));

                return;
            }

            let minutes = totals.seconds / 60.0;
            let progress = (minutes / goal).clamp(0.0, 1.0) as f32;
            ui.add_space(SP_S);
            ui.horizontal(|ui| {
                ui.label(emphasis(format!("{minutes:.1}"), 30.0));
                ui.label(weak(format!("/ {goal:.0} min")));
            });

            ui.label(weak("Active time today"));
            ui.add_space(SP_S);
            progress_track(ui, progress);
            ui.label(
                RichText::new(if minutes < goal {
                    format!("{:.0} min remaining", (goal - minutes).ceil())
                } else {
                    "Goal reached".into()
                })
                .size(13.0)
                .color(if minutes >= goal { good() } else { muted() }),
            );
        } else {
            ui.add_space(SP_S);
            ui.label(weak(
                "Choose an active-time target to track your daily progress.",
            ));

            if ui.link("Set goal").clicked() {
                self.profile_mode = 1;
                self.page = Page::Profile;
            }
        }
    }

    /// Actual recorded active time for the last seven local calendar days.
    fn fitness_week(&self, ui: &mut egui::Ui, today: &str, roomy: bool, unknown: bool) {
        ui.label(emphasis("Last 7 days", 17.0));

        if unknown {
            ui.label(weak("Activity history unavailable"));

            return;
        }

        let entries: Vec<_> = activity::recent_days(today, 7)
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
        let seconds = entries.iter().map(|(_, seconds)| *seconds).sum::<f64>();

        ui.horizontal_wrapped(|ui| {
            ui.label(emphasis(activity::duration_label(seconds), 23.0));
            ui.label(weak("active time"));
        });
        let (response, painter) = ui.allocate_painter(
            Vec2::new(ui.available_width(), if roomy { 132.0 } else { 96.0 }),
            egui::Sense::hover(),
        );
        let chart_rect = response.rect;
        let plot = egui::Rect::from_min_max(
            chart_rect.min + Vec2::new(2.0, 18.0),
            chart_rect.max - Vec2::new(2.0, 21.0),
        );
        let peak = entries
            .iter()
            .map(|(_, seconds)| *seconds)
            .fold(60.0_f64, f64::max);
        let slot = plot.width() / entries.len().max(1) as f32;
        painter.line_segment(
            [plot.left_bottom(), plot.right_bottom()],
            Stroke::new(1.0, border()),
        );

        for (i, (day, seconds)) in entries.iter().enumerate() {
            let x = plot.left() + (i as f32 + 0.5) * slot;
            let bar_height = ((*seconds / peak) as f32).clamp(0.0, 1.0) * plot.height();
            let color = if day == today {
                accent()
            } else {
                fa(accent(), 135)
            };

            if bar_height > 0.0 {
                let half = (slot * 0.24).min(18.0);
                painter.rect_filled(
                    egui::Rect::from_min_max(
                        egui::pos2(x - half, plot.bottom() - bar_height),
                        egui::pos2(x + half, plot.bottom()),
                    ),
                    3.0_f32.min(bar_height / 2.0),
                    color,
                );
            }

            let minutes = if *seconds == 0.0 {
                "0".to_owned()
            } else if *seconds < 60.0 {
                "<1".to_owned()
            } else {
                format!("{:.0}", seconds / 60.0)
            };
            painter.text(
                egui::pos2(x, plot.bottom() - bar_height - 3.0),
                egui::Align2::CENTER_BOTTOM,
                minutes,
                egui::FontId::proportional(11.0),
                text_main(),
            );
            painter.text(
                egui::pos2(x, plot.bottom() + 7.0),
                egui::Align2::CENTER_TOP,
                if day == today {
                    "Today"
                } else {
                    day.get(5..).unwrap_or(day)
                },
                egui::FontId::proportional(11.0),
                if day == today { accent() } else { muted() },
            );
        }
        if let Some(pos) = response.hover_pos().filter(|pos| plot.contains(*pos)) {
            let index = ((pos.x - plot.left()) / slot).floor() as usize;

            if let Some((day, seconds)) = entries.get(index) {
                response.on_hover_text(format!("{day} · {}", activity::duration_label(*seconds)));
            }
        }

        ui.label(weak("Recorded active minutes per day"));
    }

    fn dashboard_tracking(&mut self, ui: &mut egui::Ui, live: &LiveState) {
        let ready = usize::from(live.connected)
            + usize::from(live.left_ready)
            + usize::from(live.right_ready);

        ui.horizontal_wrapped(|ui| {
            ui.label(emphasis("Tracking", 15.0));
            state_badge(
                ui,
                &format!("{ready}/3 sensors ready"),
                if ready == 3 { good() } else { muted() },
            );

            if ready == 3 {
                ui.label(weak(if live.sprinting {
                    "Running"
                } else if live.moving {
                    "Moving"
                } else {
                    "Idle"
                }));
                ui.label(weak(format!("{} spm", live.cadence_spm)));
                ui.label(weak(format!(
                    "{:.0}% game input",
                    live.stick[0].hypot(live.stick[1]) * 100.0
                )));
            } else {
                ui.label(weak("Waiting for tracking"));
            }
            if ui.link("Device details").clicked() {
                self.page = Page::Device;
            }
        });
    }

    pub(super) fn activity_page(&mut self, ui: &mut egui::Ui) {
        let today = activity::today();
        let selected = self.selected_day.clone().unwrap_or_else(|| today.clone());
        let mut days = activity::recent_days(&today, 30);
        days.extend(self.activity.sessions.iter().map(|s| s.day.clone()));
        days.sort();
        days.dedup();
        days.reverse();
        ui.horizontal_wrapped(|ui| {
            if ui
                .button("‹ Previous")
                .on_hover_text("Previous calendar day")
                .clicked()
            {
                self.selected_day = activity::shift_day(&selected, -1);
            }
            egui::ComboBox::from_id_salt("walk_day")
                .width(180.0_f32.min(ui.available_width()))
                .selected_text(if selected == today {
                    format!("Today · {today}")
                } else {
                    selected.clone()
                })
                .show_ui(ui, |ui| {
                    for day in &days {
                        let count = activity::combined_walks(
                            self.activity.sessions.iter().filter(|s| s.day == *day),
                        )
                        .len();
                        let label = if day == &today {
                            format!("Today · {count} walks")
                        } else {
                            format!("{day} · {count} walks")
                        };

                        if ui.selectable_label(day == &selected, label).clicked() {
                            self.selected_day = if day == &today {
                                None
                            } else {
                                Some(day.clone())
                            };
                        }
                    }
                });

            if ui
                .add_enabled(selected < today, egui::Button::new("Next ›"))
                .on_hover_text("Next calendar day")
                .clicked()
            {
                self.selected_day = activity::shift_day(&selected, 1).filter(|d| d < &today);
            }
            if ui
                .add_enabled(selected != today, egui::Button::new("Today"))
                .clicked()
            {
                self.selected_day = None;
            }
        });
        let selected = self.selected_day.clone().unwrap_or_else(|| today.clone());
        ui.add_space(SP_M);
        let width = ui.available_width();

        if width >= 680.0 {
            let date_rail_width = 158.0;
            let gap = 16.0;

            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                ui.allocate_ui_with_layout(
                    Vec2::new(date_rail_width, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(date_rail_width);
                        self.recent_activity_dates(ui, &today, &selected);
                    },
                );

                ui.allocate_ui_with_layout(
                    Vec2::new(width - date_rail_width - gap, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(width - date_rail_width - gap);
                        let day = self.selected_day.clone().unwrap_or_else(|| today.clone());
                        self.day_journal(ui, &day);
                    },
                );
            });
        } else {
            self.day_journal(ui, &selected);
        }
    }

    fn recent_activity_dates(&mut self, ui: &mut egui::Ui, today: &str, selected: &str) {
        ui.label(emphasis("Recent dates", 14.0));
        ui.add_space(SP_XS);

        for day in activity::recent_days(today, 7) {
            let count =
                activity::combined_walks(self.activity.sessions.iter().filter(|s| s.day == day))
                    .len();
            let unknown = self.activity.error.is_some() && self.activity.sessions.is_empty();
            let title = if day == today {
                "Today".into()
            } else {
                day.clone()
            };
            let subtitle = if unknown {
                "History unavailable".into()
            } else {
                format!("{count} {}", if count == 1 { "walk" } else { "walks" })
            };
            let (rect, response) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 44.0), egui::Sense::click());
            let active = day == selected;
            let painter = ui.painter();

            if active || response.hovered() {
                painter.rect_filled(rect, 6.0, surface_hi());
            }
            if active || response.has_focus() {
                painter.rect_stroke(
                    rect,
                    6.0,
                    Stroke::new(
                        1.0,
                        if response.has_focus() {
                            accent()
                        } else {
                            border()
                        },
                    ),
                    egui::StrokeKind::Inside,
                );
            }

            let title_color = if active { accent() } else { text_main() };
            painter.text(
                rect.min + Vec2::new(9.0, 6.0),
                egui::Align2::LEFT_TOP,
                title,
                semibold_font(13.0),
                title_color,
            );
            painter.text(
                rect.min + Vec2::new(9.0, 24.0),
                egui::Align2::LEFT_TOP,
                subtitle,
                egui::FontId::proportional(11.5),
                muted(),
            );

            if response.clicked()
                || (response.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            {
                self.selected_day = if day == today { None } else { Some(day) };
            }
        }
    }

    fn day_journal(&mut self, ui: &mut egui::Ui, selected: &str) {
        let totals =
            activity::Totals::from(self.activity.sessions.iter().filter(|s| s.day == selected));
        let unavailable = self.activity.error.is_some() && self.activity.sessions.is_empty();

        ui.horizontal_wrapped(|ui| {
            ui.label(emphasis("Recorded walks", 18.0));
            ui.label(weak(selected));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(weak(if unavailable {
                    "Unavailable".into()
                } else {
                    format!(
                        "{} {}",
                        totals.count,
                        if totals.count == 1 { "walk" } else { "walks" }
                    )
                }));
            });
        });
        if unavailable {
            settings_card(ui, |ui| {
                ui.label(emphasis("Walk history unavailable", 15.0));
                ui.label(weak("The activity records could not be read."));
            });
        }
        if totals.count > 0 {
            ui.add_space(SP_S);
            ui.separator();
            ui.label(emphasis("Day totals", 14.0));
            let values = [
                ("Active time", activity::duration_label(totals.seconds)),
                ("Est. steps", format!("{:.0}", totals.steps)),
                (
                    "Est. distance",
                    activity::distance_label(totals.distance_km),
                ),
                (
                    "Est. calories",
                    activity::calories_label(totals.calories_kcal),
                ),
            ];
            let columns = if ui.available_width() >= 470.0 { 4 } else { 2 };

            for group in values.chunks(columns) {
                ui.columns(columns, |cols| {
                    for ((label, value), col) in group.iter().zip(cols.iter_mut()) {
                        stat(col, label, value.clone());
                    }
                });
            }
        }
        if !unavailable {
            ui.add_space(SP_S);
            let walks = activity::combined_walks(
                self.activity.sessions.iter().filter(|s| s.day == selected),
            );

            if walks.is_empty() {
                session_rows(ui, walks.iter());
            } else {
                ui.label(weak(
                    "All walking counts together, whether a game is running or not.",
                ));
                egui::CollapsingHeader::new(format!("Individual walks ({})", walks.len()))
                    .id_salt(("individual_walks", selected))
                    .default_open(false)
                    .show(ui, |ui| session_rows(ui, walks.iter().rev()));
            }
        }

        ui.add_space(SP_M);

        if !unavailable {
            egui::CollapsingHeader::new("Activity trends")
                .default_open(false)
                .show(ui, |ui| {
                    self.profile_weekly_activity(ui, selected);

                    if totals.count > 0 {
                        ui.add_space(SP_M);
                        self.dashboard_chart(ui, selected);
                    } else {
                        ui.label(weak("No hourly activity recorded for the selected day."));
                    }
                });
        }
        if let Some(error) = &self.activity.error {
            ui.label(RichText::new(error).color(warn()));
        }

        egui::CollapsingHeader::new("How activity is estimated")
            .default_open(false)
            .show(ui, |ui| activity_note(ui, None));
    }

    fn profile_weekly_activity(&self, ui: &mut egui::Ui, selected: &str) {
        let week = activity::recent_days(selected, 7);
        let entries: Vec<_> = week
            .iter()
            .rev()
            .map(|day| {
                (
                    day,
                    activity::Totals::from(self.activity.sessions.iter().filter(|s| s.day == *day))
                        .seconds
                        / 60.0,
                )
            })
            .collect();

        if !entries.iter().any(|(_, minutes)| *minutes > 0.0) {
            ui.label(weak("No walking time recorded in these seven days."));

            return;
        }

        settings_card(ui, |ui| {
            ui.label(emphasis("Activity by day", 17.0));
            ui.label(weak("Observed walking time · seven calendar days"));
            let max = entries.iter().map(|(_, m)| *m).fold(1.0_f64, f64::max);

            for (day, minutes) in entries {
                ui.horizontal(|ui| {
                    ui.label(day);
                    ui.add(
                        egui::ProgressBar::new((minutes / max) as f32)
                            .text(format!("{minutes:.1} min")),
                    );
                });
            }
        });
    }

    pub(super) fn user_profile_page(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            let (r, p) = ui.allocate_painter(Vec2::splat(34.0), egui::Sense::hover());
            p.circle_filled(r.rect.center(), 17.0, surface_hi());
            let initial = self
                .activity
                .profile
                .name
                .chars()
                .next()
                .unwrap_or('?')
                .to_uppercase()
                .to_string();
            p.text(
                r.rect.center(),
                egui::Align2::CENTER_CENTER,
                initial,
                egui::FontId::proportional(16.0),
                accent(),
            );
            ui.vertical(|ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(truncate(&self.activity.profile.name, 24))
                            .size(17.0)
                            .strong(),
                    )
                    .truncate(),
                )
                .on_hover_text(&self.activity.profile.name);
                ui.label(weak("Walk journal and fitness details"));
            });
            ui.add_space(SP_M);
            let mut mode = self.profile_mode;

            if segmented(
                ui,
                "profile_mode",
                &["Walk history", "Personal details"],
                &mut mode,
            ) {
                self.profile_mode = mode;
            }
        });
        ui.add_space(SP_M);

        if self.profile_mode == 0 {
            self.activity_page(ui);
            ui.add_space(SP_S);
            egui::CollapsingHeader::new("Lifetime activity")
                .default_open(false)
                .show(ui, |ui| {
                    if self.activity.error.is_some() && self.activity.sessions.is_empty() {
                        ui.label(weak("Lifetime history unavailable"));
                    } else {
                        ui.push_id("lifetime_totals", |ui| {
                            activity_tiles(
                                ui,
                                &activity::Totals::from(self.activity.sessions.iter()),
                            )
                        });
                    }
                });
        } else {
            self.profile_editor(ui);
        }
    }

    fn profile_editor(&mut self, ui: &mut egui::Ui) {
        let width = ui.available_width().min(580.0);

        ui.allocate_ui_with_layout(
            Vec2::new(width, 0.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(width);
                self.profile_editor_form(ui);
            },
        );
    }

    fn profile_editor_form(&mut self, ui: &mut egui::Ui) {
        settings_card(ui, |ui| {
            ui.label(emphasis("Personal details", 17.0));
            ui.label(weak(
                "These values are used to estimate your walking activity.",
            ));
            ui.add_space(SP_L);
            ui.label(weak("Display name"));
            ui.add(
                egui::TextEdit::singleline(&mut self.profile_draft.name)
                    .hint_text("Your name")
                    .desired_width(ui.available_width()),
            );
            ui.add_space(SP_S);
            ui.columns(2, |cols| {
                profile_field(
                    &mut cols[0],
                    "Height (cm)",
                    &mut self.profile_draft.height_cm,
                    "Optional",
                );
                profile_field(
                    &mut cols[1],
                    "Weight (kg)",
                    &mut self.profile_draft.weight_kg,
                    "Optional",
                );
            });

            ui.columns(2, |cols| {
                profile_field(
                    &mut cols[0],
                    "Step length (cm)",
                    &mut self.profile_draft.step_cm,
                    "Optional · measured",
                );
                profile_field(
                    &mut cols[1],
                    "Daily walking goal (min)",
                    &mut self.profile_draft.goal_minutes,
                    "Optional",
                );
            });

            ui.label(weak("Measured step length improves distance estimates. Height estimates step length for calories when unmeasured."));
            ui.add_space(SP_M);

            if pill_button(ui, "Save profile", true, false).clicked() {
                match self.activity.save_profile(self.profile_draft.clone()) {
                    Ok(()) => {
                        self.profile_error = None;
                        self.notify("Profile saved", ui.input(|i| i.time));
                    }
                    Err(e) => self.profile_error = Some(e),
                }
            }
            if let Some(e) = &self.profile_error {
                ui.label(RichText::new(e).color(warn()));
            }
        });

        activity_note(ui, self.activity.error.as_deref());
    }
}
