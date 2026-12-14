//! Local personalization and estimated milestones. Nothing here writes to KAT.
use super::*;

const AVATARS: [&str; 6] = [
    "Husky",
    "Red panda",
    "Midnight cat",
    "Arctic hare",
    "Shiba",
    "Raccoon",
];
const STEPS: [u64; 10] = [
    100, 10_000, 50_000, 100_000, 200_000, 500_000, 1_000_000, 2_000_000, 5_000_000, 10_000_000,
];
const MINUTES: [u64; 8] = [10, 600, 3000, 6000, 12000, 30000, 60000, 300000];

#[derive(Default)]
pub(super) struct Identity {
    choice: Option<usize>,
    atlas: Option<egui::TextureHandle>,
}

impl Identity {
    pub(super) fn load() -> Self {
        let choice = std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|name| AVATARS.iter().position(|item| *item == name.trim()));
        Self {
            choice,
            atlas: None,
        }
    }

    fn path() -> PathBuf {
        Store::path().with_file_name("desktop-avatar.txt")
    }

    fn save(&mut self, choice: Option<usize>) -> std::io::Result<()> {
        let value = choice.map_or("Initial", |i| AVATARS[i]);
        let path = Self::path();
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        use std::io::Write;
        let mut file = std::fs::File::create_new(&tmp)?;
        let result = file
            .write_all(value.as_bytes())
            .and_then(|_| file.sync_all())
            .and_then(|_| std::fs::rename(&tmp, path));
        if result.is_err() {
            let _ = std::fs::remove_file(tmp);
        }
        result?;
        self.choice = choice;
        Ok(())
    }

    fn paint(&mut self, ui: &egui::Ui, r: egui::Rect, index: usize) {
        let texture = self.atlas.get_or_insert_with(|| {
            bundled_texture(
                ui.ctx(),
                "avatars",
                include_bytes!("../../../assets/avatars.png"),
            )
        });
        let cell = Vec2::new(1. / 3., 0.5);
        let uv = egui::Rect::from_min_size(
            egui::pos2((index % 3) as f32 / 3., (index / 3) as f32 / 2.),
            cell,
        )
        .shrink(0.002);
        egui::Image::from_texture(&*texture)
            .uv(uv)
            .corner_radius(r.width() / 2.)
            .paint_at(ui, r);
    }

    pub(super) fn portrait(&mut self, ui: &mut egui::Ui, name: &str) -> bool {
        let (r, response) = ui.allocate_exact_size(Vec2::splat(52.), egui::Sense::click());
        if let Some(choice) = self.choice {
            self.paint(ui, r, choice);
        } else {
            ui.painter()
                .circle_filled(r.center(), 26., mix(surface(), accent(), 0.22));
            let initial = name
                .chars()
                .next()
                .unwrap_or('?')
                .to_uppercase()
                .to_string();
            ui.painter().text(
                r.center(),
                egui::Align2::CENTER_CENTER,
                initial,
                display_font(22.),
                accent(),
            );
        }
        if response.hovered() || response.has_focus() {
            ui.painter()
                .circle_stroke(r.center(), 28., Stroke::new(2., accent()));
        }
        response.on_hover_text("Choose a local avatar").clicked()
    }

    pub(super) fn selector(&mut self, ui: &mut egui::Ui) -> Option<String> {
        ui.label(emphasis("Desktop avatar", 19.));
        ui.label(weak(
            "Choose a portrait for this Linux profile. Your KAT account stays unchanged.",
        ));
        ui.add_space(SP_M);
        let size = ((ui.available_width() - 5. * SP_L) / 6.).clamp(74., 128.);
        let mut change = None;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(SP_L);
            for (index, name) in AVATARS.iter().enumerate() {
                let (tile, response) =
                    ui.allocate_exact_size(Vec2::new(size, size + 28.), egui::Sense::click());
                let image = egui::Rect::from_min_size(tile.min, Vec2::splat(size)).shrink(5.);
                self.paint(ui, image, index);
                let selected = self.choice == Some(index);
                let color = if selected {
                    accent()
                } else if response.hovered() || response.has_focus() {
                    text_main()
                } else {
                    muted()
                };
                if selected || response.hovered() || response.has_focus() {
                    ui.painter().circle_stroke(
                        image.center(),
                        image.width() / 2. + 3.,
                        Stroke::new(2., color),
                    );
                }
                ui.painter().text(
                    tile.center_bottom(),
                    egui::Align2::CENTER_BOTTOM,
                    name,
                    semibold_font(13.),
                    color,
                );
                if response.on_hover_text(format!("Use {name}")).clicked() {
                    change = Some(Some(index));
                }
            }
        });
        ui.add_space(SP_M);
        if ui
            .add_enabled(self.choice.is_some(), egui::Button::new("Use name initial"))
            .clicked()
        {
            change = Some(None);
        }
        ui.add_space(SP_M);
        change.map(|choice| match self.save(choice) {
            Ok(()) => "Desktop avatar saved".into(),
            Err(e) => format!("Could not save desktop avatar: {e}"),
        })
    }
}

fn level_count(levels: &[u64], total: f64) -> usize {
    levels.partition_point(|&level| total >= level as f64)
}

fn milestones(ui: &mut egui::Ui, name: &str, total: f64, levels: &[u64], time: bool) {
    let reached = level_count(levels, total);
    ui.horizontal_wrapped(|ui| {
        ui.label(emphasis(name, 16.));
        ui.label(weak(format!("{reached} of {} milestones", levels.len())));
    });
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 62.), egui::Sense::hover());
    let slot = rect.width() / levels.len() as f32;
    for (index, &level) in levels.iter().enumerate() {
        let p = ui.painter();
        let c = rect.left_top() + Vec2::new(slot * (index as f32 + 0.5), 18.);
        let earned = index < reached;
        let color = if earned { good() } else { muted() };
        if index > 0 {
            p.line_segment(
                [c - Vec2::new(slot - 18., 0.), c - Vec2::new(18., 0.)],
                Stroke::new(1.5, if earned { good() } else { border() }),
            );
        }
        p.circle_filled(c, 14., if earned { good() } else { surface_hi() });
        if earned {
            p.add(egui::Shape::line(
                vec![
                    c + Vec2::new(-6., 0.),
                    c + Vec2::new(-2., 4.),
                    c + Vec2::new(6., -5.),
                ],
                Stroke::new(2., bg_top()),
            ));
        } else {
            p.text(
                c,
                egui::Align2::CENTER_CENTER,
                index + 1,
                semibold_font(12.),
                color,
            );
        }
        let label = if time {
            if level < 60 {
                format!("{level} min")
            } else {
                format!("{} h", level / 60)
            }
        } else if level >= 1_000_000 {
            format!("{}M", level / 1_000_000)
        } else if level >= 1000 {
            format!("{}K", level / 1000)
        } else {
            level.to_string()
        };
        p.text(
            c + Vec2::new(0., 21.),
            egui::Align2::CENTER_TOP,
            label,
            semibold_font(12.),
            color,
        );
    }
}

pub(super) fn local_milestones(ui: &mut egui::Ui, sessions: &[activity::Session]) {
    let totals = activity::Totals::from(sessions.iter());
    ui.label(emphasis("Local milestones", 19.));
    ui.label(weak(format!("{:.0} estimated steps   ·   {} active   ·   Based on local history only. No KAT points or rewards.",totals.steps,activity::duration_label(totals.seconds))));
    ui.add_space(SP_M);
    milestones(ui, "Steps", totals.steps, &STEPS, false);
    milestones(ui, "Active time", totals.seconds / 60., &MINUTES, true);
    ui.add_space(SP_M);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_levels_include_thresholds_without_rounding_up() {
        assert_eq!(level_count(&STEPS, 99.99), 0);
        assert_eq!(level_count(&STEPS, 100_000.), 4);
        assert_eq!(level_count(&MINUTES, 600.), 2);
        assert!(STEPS.is_sorted() && MINUTES.is_sorted());
    }
}
