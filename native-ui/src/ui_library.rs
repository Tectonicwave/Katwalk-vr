//! Page rendering and page-specific controls.

use super::*;

impl KatwalkApp {
    pub(super) fn add_game_dialog(&mut self, ctx: &egui::Context, now: f64) {
        if !self.add_open {
            return;
        }

        let mut submit = false;
        let mut cancel = false;
        let mut browse = false;
        let picking = self.picker.is_some();
        let valid = !self.add_name.trim().is_empty() && !self.add_exe.trim().is_empty();
        let mut open = self.add_open;

        egui::Window::new("Add a non-Steam game")
            .id(egui::Id::unique("katwalk-add-game-dialog"))
            .collapsible(false)
            .resizable(false)
            .default_width(520.0)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_min_width(480.0);
                ui.label(weak(
                    "Add an executable to the library and give it its own movement settings.",
                ));
                ui.add_space(SP_M);

                ui.label(RichText::new("Name").size(13.0).color(faint()));
                ui.add(
                    egui::TextEdit::singleline(&mut self.add_name)
                        .hint_text("e.g. Half-Life: Alyx")
                        .desired_width(ui.available_width()),
                );
                ui.add_space(SP_M);

                ui.label(RichText::new("Executable").size(13.0).color(faint()));
                ui.horizontal(|ui| {
                    let path_width = (ui.available_width() - 130.0).max(120.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.add_exe)
                            .hint_text("/path/to/game or Game.exe")
                            .desired_width(path_width),
                    );

                    if ui
                        .add_enabled_ui(!picking, |ui| pill_button(ui, "Browse…", false, true))
                        .inner
                        .clicked()
                    {
                        browse = true;
                    }
                });
                if picking {
                    ui.label(weak("Waiting for the file dialog…"));
                }

                ui.add_space(SP_L);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled_ui(valid, |ui| pill_button(ui, "Add to library", true, false))
                        .inner
                        .clicked()
                    {
                        submit = true;
                    }
                    if pill_button(ui, "Cancel", false, false).clicked() {
                        cancel = true;
                    }
                });
            });

        self.add_open = open && !cancel;

        if browse && self.picker.is_none() {
            self.picker = Some(spawn_file_picker());
        }
        if submit {
            self.add_custom_game(now);
        }
    }

    pub(super) fn games_page(&mut self, ui: &mut egui::Ui, live: &LiveState) {
        let now = ui.input(|i| i.time);

        ui.horizontal_wrapped(|ui| {
            let search_width = (ui.available_width() - 300.0).clamp(140.0, 360.0);
            ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .hint_text("Search games…")
                    .desired_width(search_width),
            );

            if !self.filter.is_empty() && ui.button("Clear").clicked() {
                self.filter.clear();
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if pill_button(ui, "Add game", true, true).clicked() {
                    self.add_open = true;
                }
                if pill_button(ui, "Rescan Steam", false, true).clicked() {
                    self.games = steam::scan();
                    self.artwork = Default::default();
                }
            });
        });
        ui.add_space(SP_M);
        let entries = self.library();

        if entries.is_empty() {
            settings_card(ui, |ui| {
                ui.label(
                    RichText::new("Your game library is empty")
                        .size(18.0)
                        .strong(),
                );
                ui.label(weak(
                    "Install a Steam game and rescan, or add a local executable.",
                ));
            });

            return;
        }

        let running_id = self.running_id(live);
        let search_query = self.filter.to_lowercase();
        let mut rows: Vec<(LibraryEntry, bool, usize)> = entries
            .iter()
            .filter(|e| search_query.is_empty() || e.name.to_lowercase().contains(&search_query))
            .map(|e| {
                let active = running_id.as_deref() == Some(e.appid.as_str());
                let count =
                    self.with_store(|s| s.game_overrides.get(&e.appid).map_or(0, |v| v.len()));

                (e.clone(), active, count)
            })
            .collect();
        rows.sort_by_key(|a| a.0.name.to_lowercase());

        if !search_query.is_empty() {
            ui.label(weak(format!("{} matches", rows.len())));
            ui.add_space(SP_S);
        }

        let mut open: Option<String> = None;
        let mut remove: Option<String> = None;

        if rows.is_empty() {
            ui.label(weak("No games match your search."));

            if ui.button("Show all games").clicked() {
                self.filter.clear();
            }
        } else {
            let available = ui.available_width();
            let columns = ((available + SP_M) / (TILE_W + SP_M)).floor().max(1.0) as usize;
            let tile_width = (available - SP_M * (columns - 1) as f32) / columns as f32;
            let width = tile_width;
            let height = tile_width / 2.14 + 52.0;
            ui.spacing_mut().item_spacing = Vec2::splat(SP_M);
            ui.horizontal_wrapped(|ui| {
                for (entry, active, count) in &rows {
                    ui.push_id(&entry.appid, |ui| {
                        let (tile_rect, response) =
                            ui.allocate_exact_size(Vec2::new(width, height), egui::Sense::click());
                        let response = response
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text(format!("Configure {}", entry.name));

                        if response.clicked()
                            || (response.has_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                        {
                            open = Some(entry.appid.clone());
                        }
                        if entry.custom {
                            response.context_menu(|ui| {
                                if ui.button("Remove from library").clicked() {
                                    remove = Some(entry.appid.clone());
                                }
                            });
                        }

                        let painter = ui.painter();
                        painter.rect_filled(
                            tile_rect,
                            8.0,
                            if response.hovered() {
                                surface_hi()
                            } else {
                                surface()
                            },
                        );
                        let art = egui::Rect::from_min_size(
                            tile_rect.min + Vec2::splat(1.0),
                            Vec2::new(width - 2.0, (width - 2.0) / 2.14),
                        );
                        paint_art(&mut self.artwork, ui, entry, art, 7.0);
                        let painter = ui.painter();
                        // Paint the focus/hover outline above the artwork.
                        painter.rect_stroke(
                            tile_rect,
                            8.0,
                            Stroke::new(
                                if response.has_focus() || response.hovered() {
                                    1.5
                                } else {
                                    1.0
                                },
                                if response.has_focus() || response.hovered() {
                                    accent()
                                } else {
                                    border()
                                },
                            ),
                            egui::StrokeKind::Inside,
                        );
                        let text_left = tile_rect.left() + 10.0;
                        let name_y = art.bottom() + 16.0;
                        let meta_y = name_y + 19.0;
                        let clip = egui::Rect::from_min_max(
                            egui::pos2(text_left, art.bottom()),
                            tile_rect.max - Vec2::new(10.0, 1.0),
                        );
                        let text_painter = painter.with_clip_rect(clip);
                        let galley = elide_text(
                            &text_painter,
                            &entry.name,
                            semibold_font(15.0),
                            text_main(),
                            clip.width(),
                        );
                        text_painter.galley(
                            egui::pos2(text_left, name_y - galley.size().y / 2.0),
                            galley,
                            text_main(),
                        );
                        let meta = match (entry.custom, *count > 0) {
                            (true, true) => "Local game · Custom settings",
                            (true, false) => "Local game",
                            (false, true) => "Custom settings",
                            (false, false) => "Steam",
                        };
                        text_painter.text(
                            egui::pos2(text_left, meta_y),
                            egui::Align2::LEFT_CENTER,
                            meta,
                            egui::FontId::proportional(12.0),
                            muted(),
                        );

                        if *active {
                            paint_badge(
                                painter,
                                art.min + Vec2::splat(5.0),
                                "Playing",
                                good(),
                                bg_deep(),
                            );
                        }
                    });
                }
            });
        }
        if let Some(id) = remove {
            self.remove_custom_game(&id, now);
        } else if let Some(id) = open {
            self.settings_game = Some(id);
            self.settings_mode = 1;
            self.page = Page::Settings;
        }
    }
}
