//! Shared palette, theme, charts, and UI primitives.

use super::*;

mod controls;
mod visuals;

pub(super) use controls::{deck_slider, deck_toggle, pill_button, segmented};
#[cfg(test)]
use visuals::foot_fraction;
pub(super) use visuals::{foot_pad, overview_hero, paint_art, paint_badge, paint_nav_icon};

pub(super) fn bg_top() -> Color32 {
    Color32::from_rgb(17, 17, 21)
}

pub(super) fn bg_deep() -> Color32 {
    Color32::from_rgb(26, 26, 31)
}

pub(super) fn surface() -> Color32 {
    Color32::from_rgb(30, 30, 36)
}

pub(super) fn surface_hi() -> Color32 {
    Color32::from_rgb(46, 47, 55)
}

pub(super) fn border() -> Color32 {
    Color32::from_rgb(56, 57, 66)
}

pub(super) fn text_main() -> Color32 {
    Color32::from_rgb(245, 246, 250)
}

pub(super) fn muted() -> Color32 {
    Color32::from_rgb(177, 180, 192)
}

pub(super) fn faint() -> Color32 {
    Color32::from_rgb(159, 163, 178)
}

pub(super) fn accent() -> Color32 {
    Color32::from_rgb(76, 193, 255)
}

pub(super) fn good() -> Color32 {
    Color32::from_rgb(90, 219, 167)
}

pub(super) fn warn() -> Color32 {
    Color32::from_rgb(255, 187, 100)
}

pub(super) fn fa(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

pub(super) fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t.clamp(0.0, 1.0)).round() as u8;

    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

pub(super) fn profile_field(ui: &mut egui::Ui, label: &str, value: &mut String, hint: &str) {
    ui.label(RichText::new(label).size(13.0).color(muted()));
    ui.add(
        egui::TextEdit::singleline(value)
            .hint_text(hint)
            .desired_width(ui.available_width().min(440.0)),
    );
    ui.add_space(SP_S);
}

pub(super) fn activity_note(ui: &mut egui::Ui, error: Option<&str>) {
    ui.label(weak("New steps are estimated from optical shoe-contact events; active time uses fresh optical motion observations. Gateway C2 base formulas use 0.7 m and 0.072 kcal per step, without heart-rate correction. Native speed and physical step parity are not yet validated. Older cadence records retain their original calculations."));

    if let Some(error) = error {
        ui.label(RichText::new(error).color(warn()));
    }
}

pub(super) fn semibold_font(size: f32) -> egui::FontId {
    egui::FontId::new(size, egui::FontFamily::Name("desktop-semibold".into()))
}

pub(super) fn emphasis(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text)
        .font(semibold_font(size))
        .color(text_main())
}

pub(super) fn display_font(size: f32) -> egui::FontId {
    egui::FontId::new(size, egui::FontFamily::Name("desktop-bold".into()))
}

fn desktop_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let mut regular = fonts.families[&egui::FontFamily::Proportional].clone();
    let mut semibold = regular.clone();
    let mut bold = regular.clone();

    for (query, name, family) in [
        ("sans-serif", "desktop-regular", &mut regular),
        ("sans-serif:weight=bold", "desktop-bold", &mut bold),
        (
            "sans-serif:weight=demibold",
            "desktop-semibold",
            &mut semibold,
        ),
    ] {
        // Fontconfig is the standard Linux desktop font resolver. Egui's bundled
        // proportional family remains the fallback when it is not installed.
        if let Ok(output) = std::process::Command::new("fc-match")
            .args(["-f", "%{file}", query])
            .output()
            && output.status.success()
            && let Ok(path) = String::from_utf8(output.stdout)
            && let Ok(bytes) = std::fs::read(path.trim())
        {
            fonts
                .font_data
                .insert(name.to_owned(), egui::FontData::from_owned(bytes).into());
            family.insert(0, name.to_owned());
        }
    }

    fonts
        .families
        .insert(egui::FontFamily::Proportional, regular);
    fonts
        .families
        .insert(egui::FontFamily::Name("desktop-semibold".into()), semibold);
    fonts
        .families
        .insert(egui::FontFamily::Name("desktop-bold".into()), bold);
    ctx.set_fonts(fonts);
}

/// Single-line painter text that truncates on a glyph boundary, not mid-letter.
pub(super) fn elide_text(
    p: &egui::Painter,
    text: &str,
    font: egui::FontId,
    color: Color32,
    width: f32,
) -> std::sync::Arc<egui::Galley> {
    let full = p.layout_no_wrap(text.to_owned(), font.clone(), color);

    if full.size().x <= width {
        return full;
    }

    let mut chars: Vec<char> = text.chars().collect();

    while !chars.is_empty() {
        chars.pop();
        let candidate: String = chars.iter().collect::<String>() + "…";
        let galley = p.layout_no_wrap(candidate, font.clone(), color);

        if galley.size().x <= width {
            return galley;
        }
    }

    p.layout_no_wrap("…".to_owned(), font, color)
}

pub(super) fn set_theme(ctx: &egui::Context) {
    desktop_fonts(ctx);
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = bg_deep();
    visuals.window_fill = surface();
    visuals.window_stroke = Stroke::new(1.0, border());
    visuals.extreme_bg_color = bg_top();
    visuals.window_corner_radius = egui::CornerRadius::same(12);
    visuals.interact_cursor = Some(egui::CursorIcon::PointingHand);
    visuals.override_text_color = Some(text_main());
    visuals.weak_text_color = Some(muted());
    visuals.hyperlink_color = accent();
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, border());
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, muted());
    visuals.selection.bg_fill = fa(accent(), 70);
    visuals.selection.stroke = Stroke::new(1.5, accent());

    for widget in [
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
    ] {
        widget.corner_radius = egui::CornerRadius::same(6);
        widget.fg_stroke = Stroke::new(1.4, text_main());
    }

    visuals.widgets.inactive.weak_bg_fill = surface_hi();
    visuals.widgets.inactive.bg_fill = surface_hi();
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(65, 66, 76));
    visuals.widgets.inactive.expansion = 0.0;
    visuals.widgets.hovered.weak_bg_fill = mix(surface_hi(), accent(), 0.07);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, fa(accent(), 190));
    visuals.widgets.hovered.expansion = 0.0;
    visuals.widgets.active.weak_bg_fill = mix(surface_hi(), accent(), 0.14);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, accent());
    visuals.widgets.active.expansion = 0.0;
    ctx.set_theme(egui::Theme::Dark);
    ctx.set_visuals(visuals);
    ctx.global_style_mut(|style| {
        style.animation_time = 0.14;
        style.spacing.window_margin = egui::Margin::same(20);
        style
            .text_styles
            .insert(egui::TextStyle::Heading, display_font(20.));
        style.spacing.item_spacing = Vec2::new(SP_S, SP_XS + 2.0);
        style.spacing.interact_size.y = 30.0;
        style.spacing.button_padding = Vec2::new(SP_M, 5.0);
        style
            .text_styles
            .insert(egui::TextStyle::Body, egui::FontId::proportional(14.0));
        style
            .text_styles
            .insert(egui::TextStyle::Button, semibold_font(13.0));
    });
}

pub(super) fn weak(text: impl Into<String>) -> RichText {
    RichText::new(text).size(13.0).color(muted())
}

pub(super) fn format_setting_value(setting: &Setting, value: f32) -> String {
    let number = format!("{:.*}", setting.precision, value);

    match setting.unit {
        "" => number,
        "×" => format!("{number}×"),
        unit => format!("{number} {unit}"),
    }
}

pub(super) fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() > max {
        let t: String = s.chars().take(max.saturating_sub(1)).collect();

        format!("{t}…")
    } else {
        s.to_owned()
    }
}

pub(super) fn settings_card(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(surface())
        .corner_radius(10.0)
        .inner_margin(egui::Margin::symmetric(18, 16))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add_contents(ui);
        });
}

/// Compact status indicator with a coloured dot.
pub(super) fn state_badge(ui: &mut egui::Ui, text: &str, color: Color32) {
    let galley =
        ui.painter()
            .layout_no_wrap(text.to_owned(), egui::FontId::proportional(12.0), color);
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(galley.size().x + 23.0, 24.0),
        egui::Sense::hover(),
    );
    ui.painter()
        .circle_filled(egui::pos2(rect.left() + 8.0, rect.center().y), 2.5, color);
    ui.painter().galley(
        egui::pos2(rect.left() + 15.0, rect.center().y - galley.size().y * 0.5),
        galley,
        color,
    );
}

#[cfg(test)]
mod display_tests {
    use super::*;

    #[test]
    fn slider_accepts_press_and_release_in_one_frame() {
        let ctx = egui::Context::default();
        let mut value = 0.0;
        let mut render = |events| {
            let mut response = None;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(320., 100.),
                    )),
                    events,
                    ..Default::default()
                },
                |root| {
                    egui::CentralPanel::default().show(root, |ui| {
                        response = Some(deck_slider(ui, &mut value, 0., 1., 0.05));
                    });
                },
            );
            // This input-only test has no texture painter.
            output.textures_delta.clear();
            response.unwrap()
        };
        let pos = render(vec![]).rect.center();
        let click = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        assert!(
            render(vec![
                egui::Event::PointerMoved(pos),
                click(true),
                click(false)
            ])
            .changed()
        );
        assert_eq!(value, 0.5);
    }

    #[test]
    fn foot_display_preserves_small_and_fast_range() {
        assert_eq!(foot_fraction(0.0), 0.0);
        assert!(foot_fraction(15.0) > 0.0);
        assert!(foot_fraction(500.0) < foot_fraction(2000.0));
        assert!(foot_fraction(5259.6) < 1.0);
        assert_eq!(foot_fraction(6000.0), 1.0);
        assert_eq!(foot_fraction(32000.0), 1.0);
    }
}

/// Common dialog chrome and dismissal policy. Modal focus also suppresses
/// movement shortcuts while a text field or the backdrop is active.
pub(super) fn dialog(
    ctx: &egui::Context,
    id: &'static str,
    title: &str,
    width: f32,
    contents: impl FnOnce(&mut egui::Ui),
) -> bool {
    let mut close = false;
    let popup = egui::Modal::new(egui::Id::unique(id))
        .backdrop_color(Color32::from_black_alpha(168))
        .frame(
            egui::Frame::new()
                .fill(surface())
                .corner_radius(14.)
                .inner_margin(22.),
        )
        .show(ctx, |ui| {
            ui.set_width(width.min(ctx.content_rect().width() - 72.));
            ui.horizontal(|ui| {
                ui.label(RichText::new(title).font(display_font(20.)));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (r, response) =
                        ui.allocate_exact_size(Vec2::splat(30.), egui::Sense::click());
                    let p = ui.painter();
                    if response.hovered() || response.has_focus() {
                        p.rect_filled(r, 6., surface_hi());
                    }
                    for y in [-5., 5.] {
                        let d = Vec2::new(5., y);
                        p.line_segment(
                            [r.center() - d, r.center() + d],
                            Stroke::new(1.6, text_main()),
                        );
                    }
                    close = response.on_hover_text("Close (Esc)").clicked();
                });
            });
            ui.add_space(SP_S);
            contents(ui);
        });
    close || popup.should_close()
}

pub(super) fn bundled_texture(
    ctx: &egui::Context,
    name: &str,
    bytes: &[u8],
) -> egui::TextureHandle {
    let img = image::load_from_memory(bytes).expect("bundled illustration");
    let max = ctx.input(|i| i.max_texture_side) as u32;
    let rgba = if img.width().max(img.height()) > max {
        img.thumbnail(max, max)
    } else {
        img
    }
    .into_rgba8();
    ctx.load_texture(
        name,
        egui::ColorImage::from_rgba_unmultiplied(
            [rgba.width() as usize, rgba.height() as usize],
            &rgba,
        ),
        egui::TextureOptions::LINEAR,
    )
}

/// Explicit tile coordinates avoid wrap errors inside scoped egui layouts.
#[derive(Debug)]
pub(super) struct GridLayout {
    columns: usize,
    width: f32,
    height: f32,
    rows: usize,
}

impl GridLayout {
    pub(super) fn library(available: f32, count: usize, list: bool) -> Self {
        let columns = if list {
            1
        } else {
            ((available + SP_M) / (TILE_W + SP_M)).round().max(1.) as usize
        };
        let width = (available - SP_M * (columns - 1) as f32) / columns as f32;
        let height = if list { 78. } else { width * 1.5 + 56. };
        Self {
            columns,
            width,
            height,
            rows: count.div_ceil(columns),
        }
    }
    pub(super) fn new(available: f32, count: usize) -> Self {
        let columns = ((available + SP_M) / (TILE_W + SP_M)).floor().max(1.0) as usize;
        let width = (available - SP_M * (columns - 1) as f32) / columns as f32;
        Self {
            columns,
            width,
            height: width * 9.0 / 16.0 + 46.0,
            rows: count.div_ceil(columns),
        }
    }

    pub(super) fn total_height(&self) -> f32 {
        self.rows as f32 * (self.height + SP_M) - if self.rows > 0 { SP_M } else { 0.0 }
    }

    pub(super) fn tile(&self, origin: egui::Pos2, index: usize) -> egui::Rect {
        let col = index % self.columns;
        let row = index / self.columns;
        egui::Rect::from_min_size(
            origin
                + Vec2::new(
                    col as f32 * (self.width + SP_M),
                    row as f32 * (self.height + SP_M),
                ),
            Vec2::new(self.width, self.height),
        )
    }
}
