//! Page rendering and page-specific controls.

use super::*;

struct MovementPreset {
    label: &'static str,
    hint: &'static str,
    values: [(&'static str, f32); 4],
}

const MOVEMENT_PRESETS: [MovementPreset; 3] = [
    MovementPreset {
        label: "Smooth",
        hint: "Higher foot threshold and slower response reduce noise for shaky or irregular steps.",
        values: [
            ("deadzone", 90.0),
            ("accuracy", 0.15),
            ("accel_up", 0.15),
            ("accel_down", 0.25),
        ],
    },
    MovementPreset {
        label: "Balanced",
        hint: "Default response for natural walking and running.",
        values: [
            ("deadzone", 60.0),
            ("accuracy", 0.35),
            ("accel_up", 0.15),
            ("accel_down", 0.30),
        ],
    },
    MovementPreset {
        label: "Responsive",
        hint: "Lighter foot threshold and quicker acceleration and braking for fast direction changes.",
        values: [
            ("deadzone", 40.0),
            ("accuracy", 0.55),
            ("accel_up", 0.30),
            ("accel_down", 0.55),
        ],
    },
];

impl KatwalkApp {
    pub(super) fn settings_page(&mut self, ui: &mut egui::Ui, live: &LiveState, now: f64) {
        if self.calibration.active() {
            self.calibration_card(ui, live);

            return;
        }

        self.scope_card(ui, live, now);
        ui.add_space(SP_M);
        let mut tab = if self.settings_mode == 0 {
            TUNING_TABS.len()
        } else {
            self.tuning_tab
        };
        let mut labels = TUNING_TABS.to_vec();
        labels.push("Calibration");
        if segmented(ui, "tuning", &labels, &mut tab) {
            if tab == TUNING_TABS.len() {
                self.settings_mode = 0;
            } else {
                self.settings_mode = 1;
                self.tuning_tab = tab;
            }
        }
        ui.add_space(SP_M);

        if self.settings_mode == 0 {
            self.calibration_card(ui, live);

            return;
        }

        match self.tuning_tab {
            TUNING_PACE => self.setting_group(
                ui,
                "Walking pace",
                "How your steps translate to game speed.",
                &[
                    "speed_multiplier",
                    "speed_scale",
                    "speed_headroom",
                    "turn_slowdown",
                    "sprint_threshold",
                    "constant_speed",
                ],
                now,
            ),
            TUNING_DIRECTION => self.direction_settings(ui, now),
            TUNING_RESPONSE => self.response_settings(ui, live, now),
            TUNING_CRUISE => self.cruise_group(ui, now),
            _ => self.vibration_group(ui, live, now),
        }

        ui.add_space(SP_M);
    }

    fn direction_settings(&mut self, ui: &mut egui::Ui, now: f64) {
        let appid = self.settings_game.clone();
        let mut mode =
            usize::from(self.with_store(|s| s.effective(appid.as_deref()).heading_mode) >= 0.5);

        settings_card(ui, |ui| {
            ui.label(emphasis("Movement heading", 17.));

            if segmented(
                ui,
                "heading_mode",
                &["Body tracked", "Headset guided"],
                &mut mode,
            ) {
                self.mutate_store(|s| s.set_value(appid.as_deref(), "heading_mode", mode as f32));
            }

            ui.label(weak("Body tracked follows your torso even when looking aside. Headset guided lets a headset-relative game turn with your view, without waiting for your torso."));
            let mut paired =
                self.with_store(|s| s.effective(appid.as_deref()).paired_steering) >= 0.5;

            if ui.checkbox(&mut paired, "Balanced foot steering").changed() {
                self.mutate_store(|s| {
                    s.set_value(
                        appid.as_deref(),
                        "paired_steering",
                        if paired { 1.0 } else { 0.0 },
                    )
                });
            }

            ui.label(weak("Combines recent directions from both shoes during a gait. Fine steps and clear reversals remain responsive."));
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(
                        paired,
                        egui::Button::new("Fit shoe steering from saved calibration"),
                    )
                    .clicked()
                {
                    let result = self.fit_saved_shoe_steering(appid.as_deref());
                    let message = match result {
                        Ok(()) => "Shoe steering fitted and validated".to_owned(),
                        Err(e) => e,
                    };
                    self.notify(&message, now);
                }
                if ui.button("Clear shoe calibration").clicked() {
                    self.mutate_store(|s| {
                        for key in calibration::SHOE_STEERING_KEYS {
                            s.set_value(appid.as_deref(), key, 0.0);
                        }
                    });
                }
            });

            ui.label(weak("Learns each shoe's forward-gait angle at different paces from your saved calibration. Other profiles are unchanged."));
        });
        ui.add_space(SP_M);
        self.setting_group(
            ui,
            "Directional sensitivity",
            "Tune each direction on its own. 1× keeps the measured pace.",
            &["forward_sens", "lateral_sens", "back_sens"],
            now,
        );
    }

    fn fit_saved_shoe_steering(&mut self, appid: Option<&str>) -> Result<(), String> {
        let base = self.with_store(|s| s.effective(appid));
        calibration::fit_latest_shoe_steering(&base).and_then(|fit| {
            let mut current = self
                .store
                .write()
                .map_err(|_| "Settings lock unavailable".to_string())?;
            let mut transaction = Store::transaction().map_err(|e| e.to_string())?;
            let mut next = transaction.load().map_err(|e| e.to_string())?;

            if next.effective(appid) != base {
                return Err("Settings changed during fitting. Nothing applied.".into());
            }
            for (key, value) in calibration::SHOE_STEERING_KEYS.into_iter().zip(fit) {
                next.set_value(appid, key, value);
            }
            transaction.save(&next).map_err(|e| e.to_string())?;
            *current = next;

            Ok(())
        })
    }

    fn response_settings(&mut self, ui: &mut egui::Ui, live: &LiveState, now: f64) {
        let appid = self.settings_game.clone();
        let selected = self.with_store(|s| s.effective(appid.as_deref()).pace_model);
        let mut mode = if selected >= 1.5 {
            2
        } else {
            usize::from(selected >= 0.5)
        };

        settings_card(ui, |ui| {
            ui.label(emphasis("Movement model", 17.));

            if segmented(
                ui,
                "pace_model",
                &["Classic", "Gait adaptive", "Responsive"],
                &mut mode,
            ) {
                self.mutate_store(|s| s.set_value(appid.as_deref(), "pace_model", mode as f32));
            }

            ui.label(weak("Gait adaptive smooths alternating footsteps and combines shoe directions. Responsive prioritises immediate changes. Auto calibration selects Gait adaptive."));
        });
        ui.add_space(SP_M);
        settings_card(ui, |ui| {
            ui.label(emphasis("Movement output rate", 17.0));
            let params = self.with_store(|s| s.effective(appid.as_deref()));
            let mut enabled = params.high_rate_output >= 0.5;

            if ui.checkbox(&mut enabled, "High-rate output").changed() {
                self.mutate_store(|s| {
                    if enabled
                        && !(f32::from(crate::store::MIN_OUTPUT_REFRESH_HZ)
                            ..=f32::from(crate::store::MAX_OUTPUT_REFRESH_HZ))
                            .contains(&s.effective(appid.as_deref()).output_refresh_hz)
                    {
                        s.set_value(
                            appid.as_deref(),
                            "output_refresh_hz",
                            f32::from(crate::store::MAX_OUTPUT_REFRESH_HZ),
                        );
                    }
                    s.set_value(
                        appid.as_deref(),
                        "high_rate_output",
                        if enabled { 1.0 } else { 0.0 },
                    );
                });
            }

            ui.label(weak("New input is always sent immediately. High-rate output also repeats the last measured input at the selected rate."));

            if enabled {
                let setting = SETTINGS
                    .iter()
                    .find(|s| s.key == "output_refresh_hz")
                    .expect("output refresh setting");
                self.setting_row(ui, setting, now);
            }
            if live.connected {
                ui.label(weak(format!(
                    "Active game: {} Hz measured writes · {} Hz real motion reports",
                    live.output_rate_hz, live.motion_rate_hz
                )));
            }
        });
        ui.add_space(SP_M);
        settings_card(ui, |ui| {
            ui.label(emphasis("Movement presets", 17.0));
            ui.label(weak("Starting points for small-step detection and braking. Each slider below still changes independently."));
            ui.add_space(SP_S);
            ui.horizontal_wrapped(|ui| {
                for preset in MOVEMENT_PRESETS {
                    if ui.button(preset.label).on_hover_text(preset.hint).clicked() {
                        self.mutate_store(|store| {
                            for (key, value) in preset.values {
                                store.set_value(appid.as_deref(), key, value);
                            }
                        });
                        self.notify(format!("{} movement preset applied", preset.label), now);
                    }
                }
            });
        });
        ui.add_space(SP_M);
        self.setting_group(
            ui,
            "Sensor response",
            "Balance small-step detection against smoothing.",
            &["deadzone", "accuracy", "accel_up", "accel_down"],
            now,
        );
    }

    fn vibration_group(&mut self, ui: &mut egui::Ui, live: &LiveState, now: f64) {
        let appid = self.settings_game.clone();
        let (default, current) = self.with_store(|s| {
            (
                crate::haptics::level(s.defaults().walking_vibration),
                crate::haptics::level(s.effective(appid.as_deref()).walking_vibration),
            )
        });
        let mut chosen = current as usize;
        ui.label(emphasis("Walking vibration", 17.0));
        ui.label(weak("Short vibrations follow foot movement while walking or running. The receiver’s enable state stays unchanged."));
        ui.add_space(SP_S);
        settings_card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Intensity").size(16.0).strong());
                ui.label(weak(if current == 0 {
                    "Off".into()
                } else {
                    format!("Level {current} / 5")
                }));
                self.override_chip(
                    ui,
                    &appid,
                    "walking_vibration",
                    &format!(
                        "Default · {}",
                        if default == 0 {
                            "Off".into()
                        } else {
                            default.to_string()
                        }
                    ),
                );
            });
            if segmented(
                ui,
                "vibration_level",
                &["Off", "1", "2", "3", "4", "5"],
                &mut chosen,
            ) && let Ok(mut store) = self.store.write()
            {
                let result = Self::save_store_change(&mut store, |next| {
                    next.set_value(appid.as_deref(), "walking_vibration", chosen as f32);
                });

                match result {
                    Ok(()) => {
                        self.notice = "Walking vibration updated".into();
                        self.notice_until = now + 3.0;
                    }
                    Err(e) => {
                        self.notice = format!("Unable to save vibration setting: {e}");
                        self.notice_until = now + 3.0;
                    }
                }
            }
            ui.label(weak("Off by default. Level 5 is the strongest documented setting. Feedback stops during calibration, at rest or if tracking is lost."));
            ui.separator();

            if let Some(error) = &live.haptics_error {
                ui.label(RichText::new(error).color(warn()));
            } else if !live.connected {
                ui.label(weak("Connect the treadmill to use walking feedback."));
            } else if !live.haptics_supported {
                ui.label(weak(
                    "Vibration protocol is not verified for this receiver.",
                ));
            } else {
                ui.label(weak(if live.haptics_level > 0 {
                    format!("Motor command active · level {}", live.haptics_level)
                } else {
                    "Ready · no vibration command active".into()
                }));
            }
        });
    }

    pub(super) fn scope_card(&mut self, ui: &mut egui::Ui, live: &LiveState, now: f64) {
        let entries = self.library();

        settings_card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(emphasis("Apply to", 14.0));
                let scope = self
                    .settings_game
                    .as_deref()
                    .map(|id| self.game_name(id))
                    .unwrap_or_else(|| "Shared defaults".into());
                egui::ComboBox::from_id_salt("settings_scope")
                    .width(ui.available_width().min(240.0))
                    .selected_text(truncate(&scope, 34))
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(self.settings_game.is_none(), "Shared defaults")
                            .clicked()
                        {
                            self.settings_game = None;
                        }
                        for entry in &entries {
                            if ui
                                .selectable_label(
                                    self.settings_game.as_deref() == Some(entry.appid.as_str()),
                                    &entry.name,
                                )
                                .clicked()
                            {
                                self.settings_game = Some(entry.appid.clone());
                            }
                        }
                    });

                if self.settings_game.is_none() && ui.button("Manage profiles").clicked() {
                    self.manage_profiles = !self.manage_profiles;
                }
                if let Some(id) = self.settings_game.clone() {
                    let has_overrides = self
                        .with_store(|s| s.game_overrides.get(&id).is_some_and(|v| !v.is_empty()));

                    if has_overrides && ui.button("Reset overrides").clicked() {
                        self.mutate_store(|s| {
                            s.game_overrides.remove(&id);
                        });
                        self.notify("Game now uses shared defaults", now);
                    }
                    if self.is_custom(&id) && ui.button("Remove game").clicked() {
                        self.remove_custom_game(&id, now);
                    }
                }
            });
            if self.settings_game.is_some() {
                ui.label(weak(
                    if self.running_id(live).as_deref() == self.settings_game.as_deref() {
                        "Running game · unchanged settings inherit shared defaults."
                    } else {
                        "Applies when this game runs · unchanged settings inherit shared defaults."
                    },
                ));
            } else {
                ui.horizontal_wrapped(|ui| {
                    let active = self.with_store(|s| s.active.clone());
                    ui.label(weak(format!(
                        "Profile: {}   ·   Games inherit these values unless overridden.",
                        truncate(&active, 30)
                    )));
                });
                if self.manage_profiles {
                    self.profile_controls(ui, now);
                }
            }
        });
    }

    pub(super) fn setting_group(
        &mut self,
        ui: &mut egui::Ui,
        title: &str,
        description: &str,
        keys: &[&str],
        now: f64,
    ) {
        ui.horizontal_wrapped(|ui| {
            ui.label(emphasis(title, 18.0));
            ui.label(weak(description));
        });
        ui.add_space(SP_S);
        settings_card(ui, |ui| {
            let mut first = true;

            for key in keys {
                if let Some(setting) = SETTINGS.iter().find(|item| item.key == *key) {
                    if !first {
                        ui.separator();
                    }

                    first = false;
                    self.setting_row(ui, setting, now);
                }
            }
        });
    }

    pub(super) fn setting_row(&mut self, ui: &mut egui::Ui, setting: &Setting, _now: f64) {
        let appid = self.settings_game.clone();
        let (default, mut value, inherited) = self.with_store(|store| {
            let default = store.defaults().get(setting.key);
            let custom = appid
                .as_ref()
                .and_then(|id| store.game_overrides.get(id))
                .and_then(|values| values.get(setting.key))
                .copied();

            (default, custom.unwrap_or(default), custom.is_none())
        });

        let mut changed = false;

        ui.scope(|ui| {
            let description = |ui: &mut egui::Ui| {
                ui.label(emphasis(setting.label, 14.0));
                ui.label(weak(setting.hint));
            };
            let mut control = |ui: &mut egui::Ui| {
                ui.horizontal(|ui| {
                    let width = ui.available_width();
                    let control_width = (width - 96.).max(90.);
                    ui.allocate_ui_with_layout(
                        Vec2::new(control_width, 30.),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            if deck_slider(
                                ui,
                                &mut value,
                                setting.min,
                                setting.max,
                                setting.step as f32,
                            )
                            .changed()
                            {
                                changed = true;
                            }
                        },
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(emphasis(format_setting_value(setting, value), 15.));
                    });
                });
                if appid.is_some() {
                    ui.horizontal_wrapped(|ui| {
                        if let Some(id) = appid.as_ref() {
                            if inherited {
                                ui.label(weak("Inherited")).on_hover_text(format!(
                                    "Shared default: {}",
                                    format_setting_value(setting, default)
                                ));
                            } else {
                                ui.label(weak("Custom"));

                                if ui.small_button("Reset").clicked() {
                                    self.reset_game_override(id, setting.key);
                                }
                            }
                        }
                    });
                }
            };

            if ui.available_width() >= 540.0 {
                ui.columns(2, |cols| {
                    description(&mut cols[0]);
                    control(&mut cols[1]);
                });
            } else {
                description(ui);
                control(ui);
            }
        });

        if changed {
            self.mutate_store(|store| store.set_value(appid.as_deref(), setting.key, value));
        }
    }

    /// "Default · X" chip, or "Custom" + Reset when this game overrides `key`.
    pub(super) fn override_chip(
        &self,
        ui: &mut egui::Ui,
        appid: &Option<String>,
        key: &str,
        default_text: &str,
    ) {
        let Some(id) = appid.as_ref() else {
            return;
        };

        let custom = self.with_store(|store| {
            store
                .game_overrides
                .get(id)
                .is_some_and(|values| values.contains_key(key))
        });

        if custom {
            state_badge(ui, "Custom", accent());

            if ui.small_button("Reset").clicked() {
                self.reset_game_override(id, key);
            }
        } else {
            state_badge(ui, default_text, faint());
        }
    }

    fn reset_game_override(&self, appid: &str, key: &str) {
        self.mutate_store(|store| store.reset_game_override(appid, key));
    }

    pub(super) fn cruise_group(&mut self, ui: &mut egui::Ui, now: f64) {
        ui.label(emphasis("Cruise control", 17.0));
        ui.label(weak(
            "Hold a steady pace after walking forward continuously.",
        ));
        ui.add_space(SP_S);

        let appid = self.settings_game.clone();
        let (default_on, default_constant, mut enabled, mut mode) = self.with_store(|store| {
            let defaults = store.defaults();
            let values = store.effective(appid.as_deref());

            (
                defaults.cruise_enabled >= 0.5,
                defaults.walk_speed_type >= 0.5,
                values.cruise_enabled >= 0.5,
                values.walk_speed_type >= 0.5,
            )
        });

        settings_card(ui, |ui| {
            ui.columns(2, |cols| {
                cols[0].vertical(|ui| {
                    ui.label(emphasis("Cruise mode", 14.0));
                    ui.label(weak("Keep moving at a steady pace while you walk forward."));
                });
                cols[1].horizontal_wrapped(|ui| {
                    if deck_toggle(ui, &mut enabled).changed() {
                        self.mutate_store(|store| {
                            store.set_value(
                                appid.as_deref(),
                                "cruise_enabled",
                                if enabled { 1.0 } else { 0.0 },
                            );
                        });
                    }

                    ui.add_space(SP_S);
                    self.override_chip(
                        ui,
                        &appid,
                        "cruise_enabled",
                        if default_on {
                            "Default · On"
                        } else {
                            "Default · Off"
                        },
                    );
                });
            });
            ui.separator();
            ui.columns(2, |cols| {
                cols[0].vertical(|ui| {
                    ui.label(emphasis("Speed model", 14.0));
                    ui.label(weak("Follow your real steps, or hold a constant pace."));
                });
                cols[1].vertical(|ui| {
                    let old_mode = mode;
                    let mut idx = usize::from(old_mode);

                    if segmented(
                        ui,
                        "speed_model",
                        &["Follow steps", "Constant pace"],
                        &mut idx,
                    ) {
                        mode = idx == 1;
                    }
                    if mode != old_mode {
                        self.mutate_store(|store| {
                            store.set_value(
                                appid.as_deref(),
                                "walk_speed_type",
                                if mode { 1.0 } else { 0.0 },
                            );
                        });
                    }

                    ui.horizontal_wrapped(|ui| {
                        self.override_chip(
                            ui,
                            &appid,
                            "walk_speed_type",
                            if default_constant {
                                "Default · Constant"
                            } else {
                                "Default · Follow"
                            },
                        );
                    });
                });
            });
            for key in ["cruise_speed", "cruise_engage_s"] {
                if let Some(setting) = SETTINGS.iter().find(|item| item.key == key) {
                    ui.separator();
                    self.setting_row(ui, setting, now);
                }
            }
        });
    }

    pub(super) fn profile_controls(&mut self, ui: &mut egui::Ui, now: f64) {
        let (active, names) = self.with_store(|store| {
            (
                store.active.clone(),
                store.profiles.keys().cloned().collect::<Vec<_>>(),
            )
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Default profile").strong());
            egui::ComboBox::from_id_salt("profile_select")
                .selected_text(active.clone())
                .width(170.0)
                .show_ui(ui, |ui| {
                    for name in &names {
                        if ui.selectable_label(active == *name, name).clicked() {
                            let name = name.clone();
                            self.mutate_store(|s| s.active = name);
                        }
                    }
                });
            ui.add_space(SP_S);
            ui.add(
                egui::TextEdit::singleline(&mut self.new_profile)
                    .hint_text("Name a new profile")
                    .desired_width(200.0),
            );

            if pill_button(ui, "Save copy", false, true).clicked() {
                let name = self.new_profile.trim().to_owned();

                if !name.is_empty() {
                    self.mutate_store(|s| {
                        let params = s.defaults();
                        s.profiles.insert(name.clone(), params);
                        s.active = name.clone();
                    });
                    self.new_profile.clear();
                    self.notify("Default profile saved", now);
                }
            }
        });
    }
}
