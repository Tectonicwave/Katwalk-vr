//! Interactive shared controls.

use super::*;

/// Rounded button. `primary` = filled accent. `compact` = smaller.
pub(crate) fn pill_button(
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
pub(crate) fn segmented(
    ui: &mut egui::Ui,
    salt: &str,
    labels: &[&str],
    selected: &mut usize,
) -> bool {
    let id = ui.scope_id().with(salt);
    let h = 32.0;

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
                + 28.0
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
            let r = rects[i].shrink2(Vec2::new(8., 0.));
            ui.painter().line_segment(
                [
                    egui::pos2(r.left(), rect.bottom()),
                    egui::pos2(r.right(), rect.bottom()),
                ],
                Stroke::new(2.0, accent()),
            );
        }

        let color = if is_sel || resp.hovered() {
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
pub(crate) fn deck_slider(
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

    if (response.is_pointer_button_down_on()
        || response.dragged()
        || response.clicked_by(egui::PointerButton::Primary))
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
pub(crate) fn deck_toggle(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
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
