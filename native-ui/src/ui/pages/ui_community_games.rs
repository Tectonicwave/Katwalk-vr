//! Responsive catalogue with platform filtering and lazy cover artwork.
use super::*;
use crate::community_art::{ArtState, ArtUrl, CommunityArt};
use crate::kat_community::{GameCategory, GameEntry};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(super) struct GameGrid {
    category: Option<i32>,
    search: String,
    artwork: CommunityArt,
    textures: HashMap<ArtUrl, egui::TextureHandle>,
    selected: Option<GameEntry>,
}

fn matching_games<'a>(category: &'a GameCategory, query: &str) -> Vec<&'a GameEntry> {
    let query = query.trim().to_lowercase();
    category
        .games
        .iter()
        .filter(|game| {
            query.is_empty()
                || game.name.to_lowercase().contains(&query)
                || game
                    .developer
                    .as_ref()
                    .is_some_and(|name| name.to_lowercase().contains(&query))
        })
        .collect()
}

impl GameGrid {
    pub(super) fn show(&mut self, ui: &mut egui::Ui, entries: &[GameCategory]) {
        self.artwork.poll();
        self.artwork
            .retain_catalogue(entries.iter().flat_map(|category| {
                category
                    .games
                    .iter()
                    .filter_map(|game| game.image_url.as_ref())
            }));
        let mut categories: Vec<_> = entries.iter().collect();
        categories.sort_by_key(|category| category.sort);

        if !categories
            .iter()
            .any(|category| Some(category.id) == self.category)
        {
            self.category = categories.first().map(|category| category.id);
        }

        ui.horizontal_wrapped(|ui| {
            for category in &categories {
                if pill_button(ui, &category.name, self.category == Some(category.id), true)
                    .clicked()
                {
                    self.category = Some(category.id);
                }
            }
        });
        ui.add_space(SP_S);
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text("Search games…")
                    .desired_width((ui.available_width() - 80.0).clamp(100.0, 300.0)),
            );
            if !self.search.is_empty() && ui.button("Clear").clicked() {
                self.search.clear();
            }
        });
        let Some(category) = categories
            .into_iter()
            .find(|category| Some(category.id) == self.category)
        else {
            self.textures.clear();
            return;
        };
        let games = matching_games(category, &self.search);
        ui.horizontal_wrapped(|ui| {
            ui.label(weak(format!("{} games", games.len())));
            let urls = || games.iter().filter_map(|game| game.image_url.as_ref());
            if self.artwork.has_failures(urls()) && ui.button("Retry artwork").clicked() {
                self.artwork.retry_failed(urls());
            }
        });
        ui.add_space(SP_S);

        if games.is_empty() {
            self.textures.clear();
            ui.label(weak("No games match your search."));
            return;
        }

        let available = ui.available_width();
        let layout = GridLayout::new(available, games.len());
        let (grid, _) = ui.allocate_exact_size(
            Vec2::new(available, layout.total_height()),
            egui::Sense::hover(),
        );
        let mut visible_art = HashSet::new();

        for (index, game) in games.into_iter().enumerate() {
            let tile = layout.tile(grid.min, index);
            if !ui.is_rect_visible(tile) {
                continue;
            }

            let response = ui
                .interact(
                    tile,
                    ui.scope_id()
                        .with(("catalogue", category.id, &game.id, index)),
                    egui::Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(&game.name);

            if response.clicked()
                || (response.has_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)))
            {
                self.selected = Some(game.clone());
            }

            let painter = ui.painter();
            painter.rect_filled(
                tile,
                7.0,
                if response.hovered() {
                    surface_hi()
                } else {
                    surface()
                },
            );
            let art = egui::Rect::from_min_size(
                tile.min + Vec2::splat(1.0),
                Vec2::new(tile.width() - 2.0, (tile.width() - 2.0) * 9.0 / 16.0),
            );
            painter.rect_filled(art, 5.0, bg_deep());

            let mut image_shown = false;
            let mut loading = false;
            if let Some(url) = &game.image_url {
                visible_art.insert(url.clone());
                if !self.textures.contains_key(url) {
                    match self.artwork.request(url) {
                        ArtState::Ready(image) => {
                            let color = egui::ColorImage::from_rgba_unmultiplied(
                                [image.width as usize, image.height as usize],
                                &image.rgba,
                            );
                            self.textures.insert(
                                url.clone(),
                                ui.ctx().load_texture(
                                    url.as_str(),
                                    color,
                                    egui::TextureOptions::LINEAR,
                                ),
                            );
                        }
                        ArtState::Pending => loading = true,
                        ArtState::Unavailable => {}
                    }
                }
                if let Some(texture) = self.textures.get(url) {
                    let size = texture.resolution_vec2();
                    let scale = (art.width() / size.x).min(art.height() / size.y);
                    let fitted = egui::Rect::from_center_size(art.center(), size * scale);
                    painter.image(
                        texture.id(),
                        fitted,
                        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                    image_shown = true;
                }
            }
            if !image_shown {
                let fallback = if loading {
                    "Loading artwork…"
                } else {
                    "Artwork unavailable"
                };
                painter.text(
                    art.center(),
                    egui::Align2::CENTER_CENTER,
                    fallback,
                    egui::FontId::proportional(12.0),
                    muted(),
                );
            }

            painter.rect_stroke(
                tile,
                7.0,
                Stroke::new(
                    1.0,
                    if response.hovered() || response.has_focus() {
                        accent()
                    } else {
                        border()
                    },
                ),
                egui::StrokeKind::Inside,
            );
            let text = egui::Rect::from_min_max(
                egui::pos2(tile.left() + 9.0, art.bottom() + 3.0),
                tile.max - Vec2::splat(8.0),
            );
            let painter = painter.with_clip_rect(text);
            let title = elide_text(
                &painter,
                &game.name,
                semibold_font(14.0),
                text_main(),
                text.width(),
            );
            painter.galley(text.min, title, text_main());
            let meta = game
                .developer
                .as_deref()
                .filter(|name| !name.is_empty())
                .unwrap_or(&category.name);
            let subtitle = elide_text(
                &painter,
                meta,
                egui::FontId::proportional(11.5),
                muted(),
                text.width(),
            );
            painter.galley(text.min + Vec2::new(0.0, 20.0), subtitle, muted());
        }

        // The loader retains bounded decoded thumbnails. Keep GPU textures
        // only for the current viewport, including shared URLs.
        self.textures.retain(|url, _| visible_art.contains(url));
        if self.artwork.has_pending() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(50));
        }
        self.details(ui.ctx());
    }

    fn details(&mut self, ctx: &egui::Context) {
        let Some(game) = &self.selected else {
            return;
        };
        let closed = dialog(ctx, "community-game-details", "Game details", 460., |ui| {
            ui.label(emphasis(&game.name, 20.0));
            if let Some(developer) = &game.developer {
                ui.label(weak(developer));
            }
            ui.add_space(SP_S);
            egui::ScrollArea::vertical()
                .max_height(350.0)
                .show(ui, |ui| {
                    if let Some(description) = &game.description {
                        ui.add(egui::Label::new(description).wrap());
                    } else {
                        ui.label(weak("No description supplied."));
                    }
                });
        });
        if closed {
            self.selected = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_fit_grid_at_desktop_and_narrow_widths() {
        for width in [300.0, 640.0, 1120.0] {
            let layout = GridLayout::new(width, 730);
            for index in 0..730 {
                let tile = layout.tile(egui::Pos2::ZERO, index);
                assert!(tile.right() <= width + 0.01);
                assert!(tile.bottom() <= layout.total_height() + 0.01);
            }
        }
    }

    #[test]
    fn search_filters_real_titles_and_developers_within_platform() {
        let category = GameCategory {
            id: 1,
            name: "Native".into(),
            sort: 0,
            games: vec![GameEntry {
                id: "1".into(),
                name: "Test Game".into(),
                developer: Some("Example Studio".into()),
                description: None,
                recommendation: None,
                image_url: None,
            }],
        };
        assert_eq!(matching_games(&category, " test GAME ").len(), 1);
        assert_eq!(matching_games(&category, "studio").len(), 1);
        assert!(matching_games(&category, "other").is_empty());
    }
}
