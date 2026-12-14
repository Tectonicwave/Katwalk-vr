//! Shared painting and movement displays.

use super::*;

pub(crate) fn paint_nav_icon(p: &egui::Painter, page: Page, c: egui::Pos2, col: Color32) {
    let stroke = Stroke::new(1.55, col);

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
        Page::Community => {
            for dx in [-4., 5.] {
                p.circle_stroke(c + Vec2::new(dx, -4.), 3., stroke);
            }
            p.add(egui::Shape::line(
                vec![
                    c + Vec2::new(-10., 7.),
                    c + Vec2::new(-9., 4.),
                    c + Vec2::new(-6., 2.),
                    c + Vec2::new(-2., 2.),
                    c + Vec2::new(1., 4.),
                    c + Vec2::new(2., 7.),
                ],
                stroke,
            ));
            p.add(egui::Shape::line(
                vec![
                    c + Vec2::new(4., 2.),
                    c + Vec2::new(7., 2.),
                    c + Vec2::new(10., 4.),
                    c + Vec2::new(11., 7.),
                ],
                stroke,
            ));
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
        Page::Vr => {
            p.rect_stroke(
                egui::Rect::from_center_size(c, Vec2::new(21.0, 13.0)),
                4.0,
                stroke,
                egui::StrokeKind::Inside,
            );
            for x in [-5.0, 5.0] {
                p.circle_stroke(c + Vec2::new(x, 0.0), 2.5, stroke);
            }
        }
        Page::Games => {
            for (dx, dy) in [(-8.0, -8.0), (1.0, -8.0), (-8.0, 1.0), (1.0, 1.0)] {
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
pub(crate) fn paint_art(
    artwork: &mut library_art::LibraryArt,
    ui: &egui::Ui,
    entry: &LibraryEntry,
    rect: egui::Rect,
    radius: f32,
) {
    if !entry.custom
        && let Some(tex) = artwork.get(ui.ctx(), &entry.appid, rect.height() > rect.width())
    {
        let size = tex.resolution_vec2();
        let scale = (rect.width() / size.x).min(rect.height() / size.y);
        let target = egui::Rect::from_center_size(rect.center(), size * scale);
        if (target.width() - rect.width()).abs() > 1.
            || (target.height() - rect.height()).abs() > 1.
        {
            ui.painter().rect_filled(rect, radius, surface_hi());
        }
        egui::Image::from_texture(tex)
            .corner_radius(radius)
            .paint_at(ui, target);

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
pub(crate) fn paint_badge(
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

/// Live joystick telemetry. All displayed values come from the actual runtime.
fn ui_height(ui: &egui::Ui) -> f32 {
    ui.ctx().content_rect().height()
}

pub(crate) fn overview_hero(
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

pub(crate) fn foot_pad(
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
