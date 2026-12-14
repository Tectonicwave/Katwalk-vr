//! Walking history, local preferences and fitness estimates.
use super::*;
impl KatwalkApp {
    pub(super) fn activity_page(&mut self, ui: &mut egui::Ui) {
        let today = activity::today();
        let selected = self.selected_day.clone().unwrap_or_else(|| today.clone());
        let mut days = activity::recent_days(&today, 30);
        days.extend(self.activity.sessions.iter().map(|s| s.day.clone()));
        days.sort();
        days.dedup();
        days.reverse();
        ui.horizontal_wrapped(|ui| {
            ui.label(emphasis("Daily walk history", 18.0));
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
        self.profile_chart.show(
            ui,
            &self.activity.sessions,
            &selected,
            self.activity.error.is_some() && self.activity.sessions.is_empty(),
        );
        if let Some(error) = &self.activity.error {
            ui.label(RichText::new(error).color(warn()));
        }
    }

    pub(super) fn profile_fitness_summary(&self, ui: &mut egui::Ui) {
        let today = activity::today();
        let month = today.get(..7);
        settings_card(ui, |ui| {
            ui.label(emphasis("Fitness overview", 18.0));
            ui.label(weak(
                "Local activity estimates · optical tracking; older cadence history retained",
            ));
            if self.activity.error.is_some() && self.activity.sessions.is_empty() {
                ui.label(weak("Activity history unavailable"));
                return;
            }
            let periods = [
                (
                    "Today",
                    activity::Totals::from(
                        self.activity.sessions.iter().filter(|s| s.day == today),
                    ),
                ),
                (
                    "This month",
                    activity::Totals::from(self.activity.sessions.iter().filter(|s| {
                        month.is_some_and(|m| s.day.get(..7) == Some(m)) && s.day <= today
                    })),
                ),
                (
                    "Lifetime",
                    activity::Totals::from(self.activity.sessions.iter()),
                ),
            ];
            if ui.available_width() >= 500.0 {
                ui.columns(3, |cols| {
                    for ((label, totals), col) in periods.iter().zip(cols) {
                        fitness_period(col, label, totals);
                    }
                });
            } else {
                for (label, totals) in &periods {
                    ui.separator();
                    fitness_period(ui, label, totals);
                }
            }
        });
    }

    pub(super) fn profile_editor(&mut self, ui: &mut egui::Ui) {
        if ui.available_width() >= 820. {
            ui.columns(2, |cols| {
                let layout = egui::Layout::top_down(egui::Align::Min);
                cols[0].with_layout(layout, |ui| self.profile_editor_form(ui));
                cols[1].with_layout(layout, |ui| self.profile_context(ui));
            });
        } else {
            self.profile_editor_form(ui);
            self.profile_context(ui);
        }
    }

    fn profile_editor_form(&mut self, ui: &mut egui::Ui) {
        settings_card(ui, |ui| {
            ui.label(emphasis("Local walking preferences", 17.0));
            ui.label(weak("These preferences stay on this device."));
            ui.add_space(SP_S);
            if self.profile_ui.edit_local_name() {
                ui.label(weak("Local display name"));
                ui.add(
                    egui::TextEdit::singleline(&mut self.profile_draft.name)
                        .hint_text("Your name")
                        .desired_width(ui.available_width()),
                );
                ui.add_space(SP_S);
            }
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

            ui.label(weak(
                "These measurements don’t affect distance or calorie estimates.",
            ));
            ui.add_space(SP_M);

            if pill_button(ui, "Save local preferences", true, false).clicked() {
                let local = self
                    .profile_ui
                    .local_profile_to_save(&self.activity.profile, &self.profile_draft);
                match self.fitness_journal.save_profile(local) {
                    Ok(()) => {
                        self.activity = self.fitness_journal.view();
                        self.profile_draft = self.activity.profile.clone();
                        self.profile_error = None;
                        self.notify("Local profile saved", ui.input(|i| i.time));
                    }
                    Err(e) => self.profile_error = Some(e),
                }
            }
            if let Some(e) = &self.profile_error {
                ui.label(RichText::new(e).color(warn()));
            }
        });
    }
}

fn fitness_period(ui: &mut egui::Ui, label: &str, totals: &activity::Totals) {
    ui.label(emphasis(label, 14.0));
    ui.horizontal_wrapped(|ui| {
        ui.label(emphasis(format!("{:.0}", totals.steps), 24.0));
        ui.label(weak("est. steps"));
    });
    for (label, value) in [
        ("Active", activity::duration_label(totals.seconds)),
        ("Distance", activity::distance_label(totals.distance_km)),
        ("Calories", activity::calories_label(totals.calories_kcal)),
    ] {
        ui.horizontal_wrapped(|ui| {
            ui.label(weak(label));
            ui.label(RichText::new(value).strong());
        });
    }
}
