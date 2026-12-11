//! Shared palette, theme, charts, and UI primitives.

use super::*;

// ───────────────────────────── palette ─────────────────────────────

pub(super) fn bg_top() -> Color32 {
    Color32::from_rgb(17, 24, 35)
}

pub(super) fn bg_deep() -> Color32 {
    Color32::from_rgb(10, 15, 23)
}

pub(super) fn surface() -> Color32 {
    Color32::from_rgb(22, 31, 43)
}

pub(super) fn surface_hi() -> Color32 {
    Color32::from_rgb(33, 45, 60)
}

pub(super) fn border() -> Color32 {
    Color32::from_rgb(48, 62, 78)
}

pub(super) fn text_main() -> Color32 {
    Color32::from_rgb(238, 242, 248)
}

pub(super) fn muted() -> Color32 {
    Color32::from_rgb(150, 162, 181)
}

pub(super) fn faint() -> Color32 {
    Color32::from_rgb(137, 153, 170)
}

pub(super) fn accent() -> Color32 {
    Color32::from_rgb(91, 229, 202)
}

pub(super) fn good() -> Color32 {
    Color32::from_rgb(103, 211, 145)
}

pub(super) fn warn() -> Color32 {
    Color32::from_rgb(251, 191, 36)
}

pub(super) fn fa(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

pub(super) fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t.clamp(0.0, 1.0)).round() as u8;

    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

// ───────────────────────────── theme ─────────────────────────────

pub(super) fn hourly_chart(ui: &mut egui::Ui, values: &[f64; 24], unit: &str) {
    let (response, painter) =
        ui.allocate_painter(Vec2::new(ui.available_width(), 126.0), egui::Sense::hover());
    let r = response.rect;
    let graph =
        egui::Rect::from_min_max(r.min + Vec2::new(43.0, 8.0), r.max - Vec2::new(4.0, 24.0));
    let peak = values.iter().copied().fold(0.0_f64, f64::max);
    let max = if peak > 0.0 { peak * 1.12 } else { 1.0 };

    for i in 0..=4 {
        let fraction = i as f32 / 4.0;
        let y = graph.bottom() - graph.height() * fraction;
        painter.line_segment(
            [egui::pos2(graph.left(), y), egui::pos2(graph.right(), y)],
            Stroke::new(1.0, border()),
        );
        let val = max * fraction as f64;
        let label = if unit == "km" {
            format!("{val:.1}")
        } else {
            format!("{val:.0}")
        };
        painter.text(
            egui::pos2(graph.left() - 6.0, y),
            egui::Align2::RIGHT_CENTER,
            label,
            egui::FontId::proportional(10.0),
            muted(),
        );
    }

    let w = graph.width() / 24.0;

    for (i, value) in values.iter().enumerate() {
        let x = graph.left() + (i as f32 + 0.5) * w;
        let h = ((*value / max) as f32) * graph.height();

        if h > 0.0 {
            painter.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(x - w * 0.34, graph.bottom() - h),
                    egui::pos2(x + w * 0.34, graph.bottom()),
                ),
                2.0,
                accent(),
            );
        }
        if i % 4 == 0 || i == 23 {
            painter.text(
                egui::pos2(x, graph.bottom() + 12.0),
                egui::Align2::CENTER_CENTER,
                format!("{i:02}"),
                egui::FontId::proportional(10.0),
                muted(),
            );
        }
    }
    if let Some(pos) = response.hover_pos().filter(|pos| graph.contains(*pos)) {
        let i = (((pos.x - graph.left()) / w).floor() as usize).min(23);
        response.on_hover_text(format!("{i:02}:00 · {:.2} {unit}", values[i]));
    }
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

pub(super) fn activity_tiles(ui: &mut egui::Ui, totals: &activity::Totals) {
    settings_card(ui, |ui| activity_measurements(ui, totals));
}

pub(super) fn activity_measurements(ui: &mut egui::Ui, totals: &activity::Totals) {
    let items = [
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
    ];
    let columns = if ui.available_width() < 520.0 { 2 } else { 4 };

    for (row, group) in items.chunks(columns).enumerate() {
        if row > 0 {
            ui.separator();
        }

        ui.columns(columns, |cols| {
            for ((label, value), col) in group.iter().zip(cols.iter_mut()) {
                col.label(weak(*label));
                col.label(emphasis(
                    value,
                    if ui_height(col) >= 720.0 { 28.0 } else { 23.0 },
                ))
                .on_hover_text(if value == "—" {
                    "Not available"
                } else {
                    *label
                });
            }
        });
    }
}

fn draw_session_row(ui: &mut egui::Ui, values: [&str; 5], times: Option<&str>, index: usize) {
    let widths = [0.36, 0.16, 0.15, 0.16, 0.17];
    let header = times.is_none();
    let (response, painter) = ui.allocate_painter(
        Vec2::new(ui.available_width(), if header { 30.0 } else { 48.0 }),
        egui::Sense::hover(),
    );
    let rect = response.rect;

    if header || index % 2 == 1 {
        painter.rect_filled(
            rect,
            4.0,
            if header {
                surface_hi()
            } else {
                fa(surface_hi(), 90)
            },
        );
    }

    let mut cell_left = rect.left();

    for (col, (value, fraction)) in values.iter().zip(widths).enumerate() {
        let cell_width = rect.width() * fraction;
        let cell = egui::Rect::from_min_size(
            egui::pos2(cell_left, rect.top()),
            Vec2::new(cell_width, rect.height()),
        );
        let font = if header {
            egui::FontId::proportional(12.0)
        } else if col == 0 {
            semibold_font(14.0)
        } else {
            egui::FontId::proportional(13.0)
        };
        let color = if header { muted() } else { text_main() };
        let text = elide_text(&painter, value, font, color, (cell_width - 12.0).max(1.0));
        let text_center_y = if !header && col == 0 {
            cell.top() + 15.0
        } else {
            cell.center().y
        };
        let text_left = if col == 0 {
            cell.left() + 6.0
        } else {
            cell.right() - 6.0 - text.size().x
        };
        painter.galley(
            egui::pos2(text_left, text_center_y - text.size().y / 2.0),
            text,
            color,
        );

        if col == 0
            && let Some(time_label) = times
        {
            let text = elide_text(
                &painter,
                time_label,
                egui::FontId::proportional(12.0),
                muted(),
                (cell_width - 12.0).max(1.0),
            );
            painter.galley(
                egui::pos2(cell.left() + 6.0, cell.top() + 34.0 - text.size().y / 2.0),
                text,
                muted(),
            );
        }
        cell_left += cell_width;
    }
    if !header {
        response.on_hover_text(format!("{}  ·  {}\nActive: {}  |  Steps (est.): {}\nDistance (est.): {}  |  Calories (est.): {}",values[0],times.unwrap_or(""),values[1],values[2],values[3],values[4]));
    }
}

pub(super) fn session_rows<'a>(
    ui: &mut egui::Ui,
    rows: impl Iterator<Item = &'a activity::Session>,
) {
    let rows: Vec<_> = rows.collect();

    settings_card(ui, |ui| {
        if rows.is_empty() {
            ui.label(RichText::new("No walks recorded").strong());
            ui.label(weak(
                "Walk history appears here when the treadmill detects cadence.",
            ));

            return;
        }
        if ui.available_width() >= 470.0 {
            draw_session_row(
                ui,
                [
                    "Walk / time",
                    "Active",
                    "Est. steps",
                    "Distance",
                    "Est. kcal",
                ],
                None,
                0,
            );

            for (i, row) in rows.into_iter().enumerate() {
                let time = format!(
                    "{}–{}",
                    activity::time_label(row.start),
                    activity::time_label(row.end)
                );
                let duration = activity::duration_label(row.seconds);
                let steps = format!("{:.0}", row.steps);
                let distance = activity::distance_label(row.distance_km);
                let calories = activity::calories_label(row.calories_kcal);
                draw_session_row(
                    ui,
                    [&row.game, &duration, &steps, &distance, &calories],
                    Some(&time),
                    i,
                );
            }
        } else {
            for (i, row) in rows.into_iter().enumerate() {
                if i > 0 {
                    ui.separator();
                }

                ui.label(RichText::new(&row.game).strong());
                ui.label(weak(format!(
                    "{}–{}",
                    activity::time_label(row.start),
                    activity::time_label(row.end)
                )));
                ui.columns(2, |cols| {
                    stat(
                        &mut cols[0],
                        "Active time",
                        activity::duration_label(row.seconds),
                    );
                    stat(&mut cols[1], "Est. steps", format!("{:.0}", row.steps));
                });

                ui.columns(2, |cols| {
                    stat(
                        &mut cols[0],
                        "Est. distance",
                        activity::distance_label(row.distance_km),
                    );
                    stat(
                        &mut cols[1],
                        "Est. calories",
                        activity::calories_label(row.calories_kcal),
                    );
                });
            }
        }
    });
}

pub(super) fn activity_note(ui: &mut egui::Ui, error: Option<&str>) {
    ui.label(weak("Calories are estimated from observed steps × step length × body weight (0.5 kcal/kg/km). A measured step length is preferred; otherwise height estimates it. This level-walking model is not calibrated for VR treadmill use. Older records without calorie inputs remain unknown."));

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

fn desktop_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let mut regular = fonts.families[&egui::FontFamily::Proportional].clone();
    let mut semibold = regular.clone();

    for (query, name, family) in [
        ("sans-serif", "desktop-regular", &mut regular),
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

/// Draw precisely the measured fraction, without a nonzero-looking knob at zero.
pub(super) fn progress_track(ui: &mut egui::Ui, fraction: f32) {
    let (r, p) = ui.allocate_painter(Vec2::new(ui.available_width(), 8.0), egui::Sense::hover());
    let track = r.rect;
    p.rect_filled(track, 4.0, bg_deep());
    let fraction = fraction.clamp(0.0, 1.0);

    if fraction > 0.0 {
        let w = track.width() * fraction;
        p.rect_filled(
            egui::Rect::from_min_size(track.min, Vec2::new(w, track.height())),
            (w / 2.0).min(4.0),
            accent(),
        );
    }

    r.on_hover_text(format!("{:.0}% of daily goal", fraction * 100.0));
}

pub(super) fn set_theme(ctx: &egui::Context) {
    desktop_fonts(ctx);
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = bg_deep();
    visuals.window_fill = surface();
    visuals.window_stroke = Stroke::new(1.0, border());
    visuals.extreme_bg_color = bg_deep();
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
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, border());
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
        style.spacing.item_spacing = Vec2::new(SP_S, SP_XS + 2.0);
        style.spacing.interact_size.y = 30.0;
        style.spacing.button_padding = Vec2::new(SP_M, 5.0);
        style
            .text_styles
            .insert(egui::TextStyle::Body, egui::FontId::proportional(14.0));
        style
            .text_styles
            .insert(egui::TextStyle::Button, egui::FontId::proportional(13.0));
    });
}

// ───────────────────────────── building blocks ─────────────────────────────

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
        .stroke(Stroke::new(1.0, border()))
        .corner_radius(10.0)
        .inner_margin(egui::Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add_contents(ui);
        });
}

pub(super) fn tile_label(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(11.5).strong().color(faint()));
}

pub(super) fn stat(ui: &mut egui::Ui, label: &str, value: String) {
    ui.vertical(|ui| {
        tile_label(ui, label);
        ui.label(RichText::new(value).size(16.0).strong().color(text_main()));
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

/// Rounded button. `primary` = filled accent. `compact` = smaller.
pub(super) fn pill_button(
    ui: &mut egui::Ui,
    text: &str,
    primary: bool,
    compact: bool,
) -> egui::Response {
    ui.scope(|ui| {
        ui.spacing_mut().button_padding = if compact {
            Vec2::new(SP_L, 6.0)
        } else {
            Vec2::new(SP_XL - 2.0, 9.0)
        };

        let button = egui::Button::new(
            emphasis(text, if compact { 13.0 } else { 14.0 }).color(if primary {
                bg_deep()
            } else {
                text_main()
            }),
        )
        .corner_radius(5.0)
        .min_size(Vec2::new(0.0, if compact { 30.0 } else { 38.0 }));

        ui.add(if primary {
            button.fill(accent())
        } else {
            button
        })
        .on_hover_cursor(egui::CursorIcon::PointingHand)
    })
    .inner
}

/// Compact desktop tabs with focus and keyboard selection. Returns true when the selection changed.
pub(super) fn segmented(
    ui: &mut egui::Ui,
    salt: &str,
    labels: &[&str],
    selected: &mut usize,
) -> bool {
    let id = ui.scope_id().with(salt);
    let h = 30.0;

    if labels.is_empty() {
        return false;
    }

    let natural: Vec<f32> = labels
        .iter()
        .map(|l| {
            ui.painter()
                .layout_no_wrap(l.to_string(), egui::FontId::proportional(14.0), text_main())
                .size()
                .x
                + 20.0
        })
        .collect();
    let sum = natural.iter().sum::<f32>();
    let total = (sum + 8.0).min(ui.available_width()).max(8.0);
    let widths: Vec<f32> = natural.iter().map(|w| w * (total - 8.0) / sum).collect();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(total, h + 8.0), egui::Sense::hover());
    let mut rects = Vec::with_capacity(labels.len());
    let mut x = rect.left() + 4.0;

    for w in &widths {
        rects.push(egui::Rect::from_min_size(
            egui::pos2(x, rect.top() + 4.0),
            Vec2::new(*w, h),
        ));
        x += *w;
    }

    let sel = (*selected).min(labels.len() - 1);
    ui.painter().line_segment(
        [rect.left_bottom(), rect.right_bottom()],
        Stroke::new(1.0, border()),
    );
    let mut changed = false;

    for (i, label) in labels.iter().enumerate() {
        let resp = ui
            .interact(rects[i], id.with(("item", i)), egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);

        if (resp.clicked()
            || (resp.has_focus()
                && ui
                    .input(|i| i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Space))))
            && sel != i
        {
            *selected = i;
            changed = true;
        }
        let is_sel = *selected == i;
        let resp = resp.on_hover_text(*label);

        if resp.hovered() || resp.has_focus() {
            ui.painter()
                .rect_filled(rects[i].shrink(1.0), 5.0, surface_hi());
        }
        if resp.has_focus() {
            ui.painter().rect_stroke(
                rects[i].shrink(1.0),
                5.0,
                Stroke::new(1.0, accent()),
                egui::StrokeKind::Inside,
            );
        }
        if is_sel {
            let r = rects[i];
            ui.painter().line_segment(
                [r.left_bottom(), r.right_bottom()],
                Stroke::new(2.0, accent()),
            );
        }

        let color = if is_sel {
            accent()
        } else if resp.hovered() {
            text_main()
        } else {
            muted()
        };
        let p = ui.painter().with_clip_rect(rects[i]);
        let g = elide_text(
            &p,
            label,
            if is_sel {
                semibold_font(14.0)
            } else {
                egui::FontId::proportional(14.0)
            },
            color,
            (rects[i].width() - 6.0).max(1.0),
        );
        p.galley(rects[i].center() - g.size() / 2.0, g, color);
    }

    changed
}

/// Slim slider: thin track, accent fill, knob that grows on hover.
pub(super) fn deck_slider(
    ui: &mut egui::Ui,
    value: &mut f32,
    min: f32,
    max: f32,
    step: f32,
) -> egui::Response {
    let (rect, mut response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), 24.0),
        egui::Sense::click_and_drag(),
    );
    let track = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 12.0, rect.center().y - 3.0),
        egui::pos2(rect.right() - 12.0, rect.center().y + 3.0),
    );

    if (response.is_pointer_button_down_on() || response.dragged())
        && let Some(pointer) = response.interact_pointer_pos()
    {
        let fraction = ((pointer.x - track.left()) / track.width()).clamp(0.0, 1.0);
        let mut candidate = min + fraction * (max - min);

        if step > 0.0 {
            candidate = min + ((candidate - min) / step).round() * step;
        }

        let candidate = candidate.clamp(min, max);

        if (candidate - *value).abs() > f32::EPSILON {
            *value = candidate;
            response.mark_changed();
        }
    }
    if response.has_focus() && ui.is_enabled() {
        let delta = ui.input(|i| {
            i32::from(i.key_pressed(egui::Key::ArrowRight))
                - i32::from(i.key_pressed(egui::Key::ArrowLeft))
        });

        if delta != 0 {
            let increment = if step > 0.0 {
                step
            } else {
                (max - min) / 100.0
            };
            let next = (*value + increment * delta as f32).clamp(min, max);

            if next != *value {
                *value = next;
                response.mark_changed();
            }
        }
    }

    let fraction = if max > min {
        ((*value - min) / (max - min)).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let x = track.left() + fraction * track.width();
    let center_y = rect.center().y;
    let active = response.hovered() || response.dragged();
    let hover_growth = ui.ctx().animate_value_with_time(
        response.id.with("knob"),
        if active { 1.0 } else { 0.0 },
        0.14,
    );
    let painter = ui.painter();
    painter.rect_filled(track, 3.0, fa(Color32::WHITE, 24));
    painter.rect_filled(
        egui::Rect::from_min_max(track.min, egui::pos2(x, track.max.y)),
        3.0,
        accent(),
    );
    painter.circle_filled(egui::pos2(x, center_y), 6.0 + hover_growth, text_main());

    if response.has_focus() {
        painter.circle_stroke(egui::pos2(x, center_y), 9.0, Stroke::new(1.0, accent()));
    }

    response
}

/// Pill toggle switch with animated knob.
pub(super) fn deck_toggle(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(52.0, 30.0), egui::Sense::click());
    let mut response = response.on_hover_cursor(egui::CursorIcon::PointingHand);

    if response.clicked()
        || (response.has_focus()
            && ui.is_enabled()
            && ui.input(|i| i.key_pressed(egui::Key::Enter)))
    {
        *on = !*on;
        response.mark_changed();
    }
    let transition = ui.ctx().animate_bool_with_time(response.id, *on, 0.18);
    let hover = ui.ctx().animate_value_with_time(
        response.id.with("hover"),
        if response.hovered() { 1.0 } else { 0.0 },
        0.14,
    );
    let painter = ui.painter();

    if response.has_focus() || hover > 0.01 {
        painter.rect_stroke(
            rect.expand(2.0),
            17.0,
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

    painter.rect_filled(
        rect,
        15.0,
        mix(Color32::from_rgb(58, 66, 84), accent(), transition),
    );
    let knob_x = rect.left() + 15.0 + transition * (rect.width() - 30.0);
    painter.circle_filled(egui::pos2(knob_x, rect.center().y), 11.0, Color32::WHITE);

    response
}

pub(super) fn battery_bar(ui: &mut egui::Ui, frac: f32) {
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width().clamp(0.0, 80.0), 8.0),
        egui::Sense::hover(),
    );
    let f = ui.ctx().animate_value_with_time(
        ui.scope_id().with("battery_bar"),
        frac.clamp(0.0, 1.0),
        0.4,
    );
    let color = if f < 0.2 { warn() } else { good() };
    ui.painter().rect_filled(rect, 4.0, fa(Color32::WHITE, 24));
    ui.painter().rect_filled(
        egui::Rect::from_min_size(rect.min, Vec2::new(rect.width() * f, rect.height())),
        4.0,
        color,
    );
}

pub(super) fn paint_nav_icon(p: &egui::Painter, page: Page, c: egui::Pos2, col: Color32) {
    let stroke = Stroke::new(1.8, col);

    match page {
        Page::Live => {
            let pts = [
                (-9.0, 1.0),
                (-4.0, 1.0),
                (-1.5, -6.0),
                (2.0, 7.0),
                (4.5, 1.0),
                (9.0, 1.0),
            ]
            .iter()
            .map(|(x, y)| egui::pos2(c.x + x, c.y + y))
            .collect::<Vec<_>>();
            p.add(egui::Shape::line(pts, stroke));
        }
        Page::Settings => {
            for (dy, kx) in [(-6.0, -3.0), (0.0, 4.0), (6.0, -1.0)] {
                p.line_segment(
                    [
                        egui::pos2(c.x - 9.0, c.y + dy),
                        egui::pos2(c.x + 9.0, c.y + dy),
                    ],
                    stroke,
                );
                p.circle_filled(egui::pos2(c.x + kx, c.y + dy), 2.8, col);
            }
        }
        Page::Profile => {
            p.circle_stroke(c + Vec2::new(0.0, -5.0), 4.0, stroke);
            p.add(egui::Shape::line(
                vec![
                    c + Vec2::new(-8.0, 8.0),
                    c + Vec2::new(-6.0, 3.0),
                    c + Vec2::new(6.0, 3.0),
                    c + Vec2::new(8.0, 8.0),
                ],
                stroke,
            ));
        }
        Page::Device => {
            p.circle_stroke(c, 9.0, stroke);
            p.circle_stroke(c, 3.5, stroke);
            p.line_segment(
                [c + Vec2::new(-12.0, 0.0), c + Vec2::new(-6.0, 0.0)],
                stroke,
            );
            p.line_segment([c + Vec2::new(6.0, 0.0), c + Vec2::new(12.0, 0.0)], stroke);
        }
        Page::Games => {
            for (dx, dy) in [(-5.5, -5.5), (1.5, -5.5), (-5.5, 1.5), (1.5, 1.5)] {
                p.rect_stroke(
                    egui::Rect::from_min_size(egui::pos2(c.x + dx, c.y + dy), Vec2::splat(7.0)),
                    1.5,
                    stroke,
                    egui::StrokeKind::Inside,
                );
            }
        }
    }
}

/// Game art (via library_art) or a generated placeholder.
pub(super) fn paint_art(
    artwork: &mut library_art::LibraryArt,
    ui: &egui::Ui,
    entry: &LibraryEntry,
    rect: egui::Rect,
    radius: f32,
) {
    if !entry.custom
        && let Some(tex) = artwork.get(ui.ctx(), &entry.appid)
    {
        egui::Image::from_texture(tex)
            .corner_radius(radius)
            .paint_at(ui, rect);

        return;
    }
    let p = ui.painter();
    p.rect_filled(rect, radius, surface_hi());
    let c = rect.center();
    let scale = (rect.height() / 56.0).clamp(0.3, 1.3);
    let r = egui::Rect::from_center_size(c, Vec2::new(36.0, 20.0) * scale);
    let line = Stroke::new(1.4, muted());
    p.rect_stroke(r, 6.0, line, egui::StrokeKind::Inside);
    let d = c - Vec2::new(9.0, 0.0) * scale;
    p.line_segment(
        [
            d - Vec2::new(4.0, 0.0) * scale,
            d + Vec2::new(4.0, 0.0) * scale,
        ],
        line,
    );
    p.line_segment(
        [
            d - Vec2::new(0.0, 4.0) * scale,
            d + Vec2::new(0.0, 4.0) * scale,
        ],
        line,
    );
    p.circle_filled(c + Vec2::new(8.0, -2.0) * scale, 1.6 * scale, muted());
    p.circle_filled(c + Vec2::new(12.0, 2.0) * scale, 1.6 * scale, muted());
}

/// Small pill drawn straight onto a painter. Returns its width.
pub(super) fn paint_badge(
    painter: &egui::Painter,
    pos: egui::Pos2,
    text: &str,
    fill: Color32,
    text_color: Color32,
) -> f32 {
    let w = text.chars().count() as f32 * 6.6 + 18.0;
    let rect = egui::Rect::from_min_size(pos, Vec2::new(w, 20.0));
    painter.rect_filled(rect, 10.0, fill);
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        text,
        egui::FontId::proportional(10.5),
        text_color,
    );

    w
}

// ───────────────────────────── overview visuals ─────────────────────────────

/// Live joystick telemetry. All displayed values come from the actual runtime.
pub(super) fn ui_height(ui: &egui::Ui) -> f32 {
    ui.ctx().content_rect().height()
}

pub(super) fn overview_hero(
    ui: &mut egui::Ui,
    live: &LiveState,
    shown: f32,
    history: &VecDeque<f32>,
) {
    let extra = ((ui_height(ui) - 600.0) * 0.60).clamp(0.0, 110.0);
    let graph_h = 96.0 + extra;
    let stick_side = 76.0 + extra * 0.44;

    settings_card(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(emphasis("Live movement", 17.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (label, color) = if !live.connected {
                    ("Waiting for signal", muted())
                } else if live.sprinting {
                    ("Running", good())
                } else if live.moving {
                    ("Moving", good())
                } else {
                    ("Idle", good())
                };
                state_badge(ui, label, color);
            });
        });
        ui.add_space(if extra > 0.0 { 8.0 } else { 3.0 });

        ui.horizontal_top(|ui| {
            let available = ui.available_width();
            let gap = ui.spacing().item_spacing.x;
            let readings_w = if available >= 620.0 { 132.0 } else { 106.0 };
            let stick_w = stick_side + 14.0;
            let graph_w = (available - readings_w - stick_w - 2.0 * gap).max(100.0);

            ui.allocate_ui_with_layout(
                Vec2::new(readings_w, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(readings_w);
                    ui.label(weak("Joystick travel"));
                    ui.label(emphasis(
                        if live.connected {
                            format!("{shown:.0}%")
                        } else {
                            "—".into()
                        },
                        if extra > 0.0 { 36.0 } else { 26.0 },
                    ));
                    ui.add_space(if extra > 0.0 { 14.0 } else { 2.0 });
                    ui.label(weak("Cadence"));
                    ui.label(emphasis(
                        if live.connected {
                            format!("{} spm", live.cadence_spm)
                        } else {
                            "—".into()
                        },
                        if extra > 0.0 { 23.0 } else { 18.0 },
                    ));
                },
            );
            let (response, p) =
                ui.allocate_painter(Vec2::new(graph_w, graph_h), egui::Sense::hover());
            let g = egui::Rect::from_min_max(
                response.rect.min + Vec2::new(28.0, 6.0),
                response.rect.max - Vec2::new(5.0, 22.0),
            );
            p.rect_filled(g, 4.0, fa(bg_deep(), 95));

            for (f, label) in [(0.0, "0"), (0.5, "50"), (1.0, "100")] {
                let y = g.bottom() - g.height() * f;
                p.line_segment(
                    [egui::pos2(g.left(), y), egui::pos2(g.right(), y)],
                    Stroke::new(1.0, fa(border(), 155)),
                );
                p.text(
                    egui::pos2(g.left() - 5.0, y),
                    egui::Align2::RIGHT_CENTER,
                    label,
                    egui::FontId::proportional(11.0),
                    muted(),
                );
            }
            if live.connected && history.len() > 1 {
                let points: Vec<_> = history
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        egui::pos2(
                            g.right()
                                - (history.len() - 1 - i) as f32 * g.width()
                                    / (HISTORY_LEN - 1) as f32,
                            g.bottom() - g.height() * (v / 100.0).clamp(0.0, 1.0),
                        )
                    })
                    .collect();
                let clipped = p.with_clip_rect(g.expand(1.0));
                clipped.add(egui::Shape::line(points, Stroke::new(2.0, accent())));
            } else {
                p.text(
                    g.center(),
                    egui::Align2::CENTER_CENTER,
                    if live.connected {
                        "Collecting samples"
                    } else {
                        "Waiting for tracking"
                    },
                    egui::FontId::proportional(12.0),
                    muted(),
                );
            }

            p.text(
                g.left_bottom() + Vec2::new(0.0, 5.0),
                egui::Align2::LEFT_TOP,
                "15s ago",
                egui::FontId::proportional(11.0),
                muted(),
            );
            p.text(
                g.right_bottom() + Vec2::new(0.0, 5.0),
                egui::Align2::RIGHT_TOP,
                "Now",
                egui::FontId::proportional(11.0),
                muted(),
            );
            ui.allocate_ui_with_layout(
                Vec2::new(stick_w, 0.0),
                egui::Layout::top_down(egui::Align::Center),
                |ui| {
                    let (response, p) =
                        ui.allocate_painter(Vec2::splat(stick_side), egui::Sense::hover());
                    let c = response.rect.center();
                    let radius = stick_side * 0.44;
                    p.circle_filled(c, radius, bg_deep());
                    p.circle_stroke(c, radius, Stroke::new(1.0, border()));
                    p.circle_stroke(c, radius / 2.0, Stroke::new(1.0, border()));
                    p.line_segment(
                        [c - Vec2::new(radius, 0.0), c + Vec2::new(radius, 0.0)],
                        Stroke::new(1.0, border()),
                    );
                    p.line_segment(
                        [c - Vec2::new(0.0, radius), c + Vec2::new(0.0, radius)],
                        Stroke::new(1.0, border()),
                    );

                    if live.connected {
                        let stick = Vec2::new(live.stick[0], -live.stick[1]);
                        let pos = c + stick / stick.length().max(1.0) * radius;
                        p.line_segment([c, pos], Stroke::new(1.8, accent()));
                        p.circle_filled(pos, 4.5, accent());
                    }

                    ui.label(weak("Game input"));
                    response.on_hover_text(if live.connected {
                        format!("X {:+.2}   Y {:+.2}", live.stick[0], live.stick[1])
                    } else {
                        "No live input".into()
                    });
                },
            );
        });

        ui.label(weak(if live.connected {
            "Relative joystick output (%), not measured speed"
        } else {
            "Wake the direction sensor and move each shoe to begin tracking."
        }));
    });
}

// A radial asinh map preserves direction and expands the low-count region.
// Values beyond the labelled outer ring are explicitly identified as out of scale.
pub(super) fn foot_fraction(counts: f32) -> f32 {
    ((counts / 100.0).asinh() / (FOOT_RANGE / 100.0).asinh()).clamp(0.0, 1.0)
}

pub(super) fn foot_pad(
    ui: &mut egui::Ui,
    label: &str,
    xy: [i16; 2],
    grounded: bool,
    ready: bool,
    deadzone: f32,
) {
    ui.push_id(label, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(label).strong().size(15.0));
            state_badge(
                ui,
                if !ready {
                    "No signal"
                } else if grounded {
                    "Grounded"
                } else {
                    "Idle / lifted"
                },
                if !ready {
                    muted()
                } else if grounded {
                    good()
                } else {
                    faint()
                },
            );
        });
        let width = ui.available_width();
        let side = width.min(144.0);
        let (response, p) =
            ui.allocate_painter(Vec2::new(width, side + 20.0), egui::Sense::hover());
        let c = response.rect.center();
        let radius = (side * 0.5 - 10.0).max(4.0);
        p.circle_filled(c, radius, bg_deep());

        for counts in [100., 500., 2000., FOOT_RANGE] {
            let r = foot_fraction(counts) * radius;
            p.circle_stroke(c, r, Stroke::new(1.0, border()));
        }
        for v in [Vec2::new(1., 0.), Vec2::new(0., 1.)] {
            p.line_segment([c - v * radius, c + v * radius], Stroke::new(1.0, border()));
        }

        p.circle_stroke(
            c,
            foot_fraction(deadzone) * radius,
            Stroke::new(1.0, fa(warn(), 160)),
        );
        p.text(
            c + Vec2::new(0., -radius - 6.),
            egui::Align2::CENTER_BOTTOM,
            "6,000",
            egui::FontId::proportional(10.0),
            muted(),
        );
        let raw = Vec2::new(xy[0] as f32, -(xy[1] as f32));
        let mag = raw.length();

        if ready {
            let offset = if mag > 0.0 {
                raw / mag * foot_fraction(mag) * radius
            } else {
                Vec2::ZERO
            };
            let pos = c + offset;
            let col = if grounded { accent() } else { faint() };
            p.line_segment([c, pos], Stroke::new(1.5, fa(col, 140)));
            p.circle_filled(pos, 4.5, col);
        }
        if ready {
            ui.label(
                RichText::new(format!("X {:+}   Y {:+}", xy[0], xy[1]))
                    .monospace()
                    .size(13.0),
            );
            ui.label(weak(format!(
                "Magnitude {:.0} counts{}",
                mag,
                if mag > FOOT_RANGE {
                    " · outside chart scale"
                } else {
                    ""
                }
            )));
        } else {
            ui.label(weak("Waiting for shoe readings"));
        }
    });
}

#[cfg(test)]
mod display_tests {
    use super::*;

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
