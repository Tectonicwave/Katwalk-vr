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
        let valid = !picking && !self.add_name.trim().is_empty() && !self.add_exe.trim().is_empty();
        let closed = dialog(
            ctx,
            "katwalk-add-game-dialog",
            "Add a non-Steam game",
            500.,
            |ui| {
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
            },
        );

        self.add_open = !closed && !cancel;

        if !self.add_open {
            self.picker = None;
        }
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
            let search_width = (ui.available_width() - 472.0).clamp(120.0, 350.0);
            let search = ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .margin(egui::Margin::symmetric(12, 6))
                    .hint_text("Search games")
                    .desired_width(search_width),
            );

            if !self.add_open
                && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F))
            {
                search.request_focus();
            }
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
                    self.notify(
                        format!("Steam scan complete · {} games", self.games.len()),
                        now,
                    );
                }
                ui.separator();
                ui.selectable_value(&mut self.library_list, true, "List");
                ui.selectable_value(&mut self.library_list, false, "Covers");
            });
        });
        ui.add_space(SP_M);
        settings_card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(emphasis("Movement output", 14.0));
                ui.label(
                    RichText::new(format!(
                        "{} · {}",
                        live.output_backend, live.output_selection
                    ))
                    .strong(),
                );
                if !live.backend_reason.is_empty() {
                    ui.label(weak(&live.backend_reason));
                }
            });
            if let Some(appid) = live.game_appid.as_deref()
                && let Some(tier) = live.compatibility_tiers.get(appid)
            {
                ui.label(RichText::new(tier.label()).strong());
            }
            if !live.input_binding.is_empty() {
                ui.label(weak(&live.input_binding));
            } else {
                ui.label(weak(
                    "OpenXR action paths are intercepted automatically; OpenVR bindings are discovered from installed action manifests.",
                ));
            }
        });
        ui.add_space(SP_S);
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

            self.artwork.finish_frame();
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
            let count = rows.len();
            ui.label(weak(if count == 1 {
                "1 match".to_owned()
            } else {
                format!("{count} matches")
            }));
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
            let layout = GridLayout::library(available, rows.len(), self.library_list);
            let (grid, _) = ui.allocate_exact_size(
                Vec2::new(available, layout.total_height()),
                egui::Sense::hover(),
            );
            for (index, (entry, active, count)) in rows.iter().enumerate() {
                let tile_rect = layout.tile(grid.min, index);
                let width = tile_rect.width();
                let tier = live.compatibility_tiers.get(&entry.appid);
                let hover_text = match tier {
                    Some(tier) => {
                        format!("Configure {}\nCompatibility: {}", entry.name, tier.label())
                    }
                    None => format!("Configure {}", entry.name),
                };
                let response = ui
                    .interact(
                        tile_rect,
                        ui.scope_id().with(("library", &entry.appid)),
                        egui::Sense::click(),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text(hover_text);

                if response.clicked()
                    || (response.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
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

                if !ui.is_rect_visible(tile_rect) {
                    continue;
                }
                let painter = ui.painter();
                let hover = ui.ctx().animate_bool_with_time(
                    response.id.with("hover"),
                    response.has_focus() || response.hovered(),
                    0.14,
                );
                let art = if self.library_list {
                    painter.rect_filled(tile_rect, 8., mix(surface(), surface_hi(), hover));
                    egui::Rect::from_min_size(tile_rect.min + Vec2::splat(7.), Vec2::new(137., 64.))
                } else {
                    egui::Rect::from_min_size(tile_rect.min, Vec2::new(width, width * 1.5))
                };
                paint_art(&mut self.artwork, ui, entry, art, 8.);
                let outline = if self.library_list { tile_rect } else { art };
                if hover > 0. {
                    painter.rect_stroke(
                        outline,
                        8.,
                        Stroke::new(2., fa(accent(), (255. * hover) as u8)),
                        egui::StrokeKind::Inside,
                    );
                }
                let text_left = if self.library_list {
                    art.right() + 18.
                } else {
                    art.left() + 1.
                };
                let name_y = if self.library_list {
                    tile_rect.center().y - 11.
                } else {
                    art.bottom() + 17.
                };
                let meta_y = name_y + 21.;
                let clip = egui::Rect::from_min_max(
                    egui::pos2(text_left, name_y - 15.),
                    tile_rect.max - Vec2::new(3., 1.),
                );
                let text_painter = painter.with_clip_rect(clip);
                let galley = elide_text(
                    &text_painter,
                    &entry.name,
                    semibold_font(15.0),
                    text_main(),
                    clip.width() - if self.library_list { 210. } else { 0. },
                );
                text_painter.galley(
                    egui::pos2(text_left, name_y - galley.size().y / 2.0),
                    galley,
                    text_main(),
                );
                let meta = match (entry.custom, *count > 0) {
                    (true, true) => "Local game · Custom settings".to_owned(),
                    (true, false) => "Local game".to_owned(),
                    (false, true) => "Custom settings".to_owned(),
                    (false, false) => "Steam".to_owned(),
                };
                let meta = match tier {
                    Some(tier) => format!("{meta} · {}", tier.short_label()),
                    None => meta,
                };
                if self.library_list {
                    let c = tile_rect.right_center() - Vec2::new(24., 0.);
                    painter.add(egui::Shape::line(
                        vec![
                            c - Vec2::new(4., 6.),
                            c + Vec2::new(2., 0.),
                            c + Vec2::new(-4., 6.),
                        ],
                        Stroke::new(1.5, muted()),
                    ));
                    painter.text(
                        c - Vec2::new(24., 0.),
                        egui::Align2::RIGHT_CENTER,
                        "Configure movement",
                        semibold_font(13.),
                        if hover > 0. { accent() } else { muted() },
                    );
                }
                text_painter.text(
                    egui::pos2(text_left, meta_y),
                    egui::Align2::LEFT_CENTER,
                    &meta,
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
            }
        }
        self.artwork.finish_frame();
        if let Some(id) = remove {
            self.remove_custom_game(&id, now);
        } else if let Some(id) = open {
            self.settings_game = Some(id);
            self.settings_mode = 1;
            self.page = Page::Settings;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_library_entry_stays_in_viewport_and_list_rows_stack() {
        for width in [300., 632., 852., 1118., 1520.] {
            for list in [true, false] {
                let layout = GridLayout::library(width, 133, list);
                let mut previous = None;
                for index in 0..133 {
                    let r = layout.tile(egui::Pos2::ZERO, index);
                    assert!(
                        r.right() <= width + 0.01 && r.bottom() <= layout.total_height() + 0.01
                    );
                    if let Some(last) = previous {
                        assert!(!r.intersects(last));
                        if list {
                            assert!(r.top() > last.bottom() && r.left() == 0.);
                        }
                    }
                    previous = Some(r);
                }
            }
        }
    }
}
