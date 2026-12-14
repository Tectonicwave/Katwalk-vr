//! Desktop navigation and responsive frame. Page content owns its own scroll position.
use super::*;

const DESTINATIONS: [(Page, &str); 6] = [
    (Page::Live, "Home"),
    (Page::Games, "Library"),
    (Page::Device, "Devices"),
    (Page::Settings, "Movement"),
    (Page::Vr, "VR overlays"),
    (Page::Community, "Community"),
];

// The window icon and wordmark share the same geometry.
const MARK: [[(f32, f32); 4]; 3] = [
    [(0., 12.), (6., -12.), (13., -12.), (7., 12.)],
    [(10., 0.), (23., -12.), (32., -12.), (16., 3.)],
    [(11., 2.), (16., -3.), (27., 12.), (18., 12.)],
];

pub(super) fn window_icon() -> egui::IconData {
    let image = image::RgbaImage::from_fn(128, 128, |x, y| {
        let (x, y) = ((x as f32 - 16.) / 3., (y as f32 - 64.) / 3.);
        let inside = MARK.iter().any(|points| {
            (0..4).all(|i| {
                let (ax, ay) = points[i];
                let (bx, by) = points[(i + 1) % 4];
                (bx - ax) * (y - ay) >= (by - ay) * (x - ax)
            })
        });
        image::Rgba(if inside { accent() } else { bg_deep() }.to_array())
    });
    egui::IconData {
        rgba: image.into_raw(),
        width: 128,
        height: 128,
    }
}

fn brand(ui: &mut egui::Ui) {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(132., 36.), egui::Sense::hover());
    let p = ui.painter();
    let at = |x, y| rect.left_center() + Vec2::new(x, y);
    for points in MARK {
        p.add(egui::Shape::convex_polygon(
            points.map(|(x, y)| at(x, y)).to_vec(),
            accent(),
            Stroke::NONE,
        ));
    }
    p.text(
        at(41., -1.),
        egui::Align2::LEFT_CENTER,
        "KAT Walk",
        display_font(18.),
        text_main(),
    );
    response.on_hover_text(concat!(
        "KAT Walk for Linux  ·  ",
        env!("CARGO_PKG_VERSION")
    ));
}

fn destination(ui: &mut egui::Ui, page: Page, label: &str, selected: bool, icon: bool) -> bool {
    let font = semibold_font(14.);
    let w = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), text_main())
        .size()
        .x;
    let size = Vec2::new(w + if icon { 53. } else { 24. }, 36.);
    let (r, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let hover =
        ui.ctx()
            .animate_bool_with_time(response.id.with("hover"), response.hovered(), 0.12);
    let active = ui
        .ctx()
        .animate_bool_with_time(response.id.with("current"), selected, 0.13);
    let p = ui.painter();
    p.rect_filled(
        r,
        7.,
        mix(
            mix(bg_deep(), surface_hi(), hover * 0.62),
            Color32::from_rgb(56, 57, 65),
            active,
        ),
    );
    if response.has_focus() {
        p.rect_stroke(r, 7., Stroke::new(1., accent()), egui::StrokeKind::Inside);
    }
    let color = mix(muted(), text_main(), active.max(hover));
    if icon {
        paint_nav_icon(p, page, r.left_center() + Vec2::new(21., 0.), color);
    }
    p.text(
        r.right_center() - Vec2::new(12., 0.),
        egui::Align2::RIGHT_CENTER,
        label,
        font,
        color,
    );
    response.clicked()
}

impl KatwalkApp {
    fn navigation(&mut self, ui: &mut egui::Ui) {
        let text_width = DESTINATIONS
            .iter()
            .map(|(_, label)| {
                ui.painter()
                    .layout_no_wrap((*label).to_owned(), semibold_font(14.), text_main())
                    .size()
                    .x
            })
            .sum::<f32>();
        let wide = ui.available_width() >= text_width + 705.;
        ui.spacing_mut().item_spacing.x = 4.;
        ui.horizontal_centered(|ui| {
            brand(ui);
            ui.add_space(if wide { 18. } else { 6. });
            for (page, label) in DESTINATIONS {
                if destination(ui, page, label, self.page == page, wide) {
                    self.page = page;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if destination(
                    ui,
                    Page::Profile,
                    "Profile",
                    self.page == Page::Profile,
                    wide,
                ) {
                    self.page = Page::Profile;
                }
                if wide {
                    ui.add_space(6.);
                    ui.separator();
                    ui.add_space(6.);
                }
                self.updates.navigation(ui);
            });
        });
    }
    pub(super) fn render_shell(&mut self, root: &mut egui::Ui, live: &LiveState, now: f64) {
        let ctx = root.ctx().clone();
        let size = root.max_rect().size();
        let inset = (size.x * 0.027).clamp(18., 44.) as i8;
        let padding = if size.y < 700. { 12 } else { 20 };
        #[cfg(test)]
        let full = root.max_rect();
        // Flat surfaces keep the desktop chrome quiet and the instruments legible.
        root.painter().rect_filled(root.max_rect(), 0.0, bg_top());
        let footer = egui::Panel::bottom("status")
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(bg_deep())
                    .inner_margin(egui::Margin::symmetric(inset.min(24), 6)),
            )
            .show(root, |ui| self.status_bar(ui, live, now));
        let footer_rect = footer.response.rect;
        #[cfg(test)]
        if full.width() >= 899.0 {
            assert!(
                footer_rect.width() >= full.width() - 2.0,
                "footer not full width: {footer_rect:?} {full:?}"
            );
            assert!(
                footer_rect.height() <= 55.0,
                "footer wrapped or grew: {footer_rect:?}"
            );
        }

        root.painter().hline(
            footer_rect.x_range(),
            footer_rect.top(),
            Stroke::new(1.0, border()),
        );
        egui::Panel::top("navigation")
            .resizable(false)
            .exact_size(if size.y < 700. { 54. } else { 64. })
            .frame(
                egui::Frame::new()
                    .fill(bg_deep())
                    .inner_margin(egui::Margin::symmetric(inset, 0)),
            )
            .show(root, |ui| {
                if self.calibration.active() {
                    ui.disable();
                }
                self.navigation(ui);
            });
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(Color32::TRANSPARENT)
                    .inner_margin(egui::Margin::symmetric(inset, padding)),
            )
            .show(root, |ui| {
                let mut body = ui.max_rect();
                let excess = (body.width() - 1520.).max(0.) / 2.;
                body = body.shrink2(Vec2::new(excess, 0.));
                let mut content = ui.new_child(egui::UiBuilder::new().max_rect(body));
                let ui = &mut content;
                let _scroll = egui::ScrollArea::vertical()
                    .id_salt((
                        "page",
                        self.page as u8,
                        self.settings_mode,
                        self.tuning_tab,
                        self.profile_mode,
                    ))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());

                        if self.page != Page::Live && self.page != Page::Profile {
                            let title = match self.page {
                                Page::Settings => "Movement settings",
                                Page::Games => "Game library",
                                Page::Device => "Devices",
                                Page::Vr => "VR wrist overlay",
                                Page::Community => "Community",
                                _ => unreachable!(),
                            };
                            ui.label(RichText::new(title).font(display_font(if size.y < 700. {
                                23.
                            } else {
                                27.
                            })));
                            ui.add_space(if size.y < 700. { 4. } else { 10. });
                        }
                        match self.page {
                            Page::Live => self.dashboard_page(ui, live, &ctx),
                            Page::Device => self.device_page(ui, live),
                            Page::Profile => self.user_profile_page(ui),
                            Page::Settings => self.settings_page(ui, live, ctx.input(|i| i.time)),
                            Page::Games => self.games_page(ui, live),
                            Page::Vr => self.vr_ui.show(ui, live),
                            Page::Community => self.profile_ui.show(ui),
                        }
                    });
                #[cfg(test)]
                if full.width() >= 899.0 {
                    assert!(
                        _scroll.content_size.x <= _scroll.inner_rect.width() + 2.0,
                        "page exceeds horizontal viewport: {:?} {:?}",
                        _scroll.content_size,
                        _scroll.inner_rect
                    );

                    if self.page == Page::Live {
                        assert!(
                            _scroll.content_size.y <= _scroll.inner_rect.height() + 2.0,
                            "dashboard below fold: {:?} {:?}",
                            _scroll.content_size,
                            _scroll.inner_rect
                        );
                    }
                }
            });

        if now < self.notice_until {
            egui::Area::new(egui::Id::unique("katwalk-notice"))
                .anchor(
                    egui::Align2::RIGHT_BOTTOM,
                    Vec2::new(-18.0, -(footer_rect.height() + 10.0)),
                )
                .order(egui::Order::Foreground)
                .show(&ctx, |ui| {
                    egui::Frame::new()
                        .fill(surface_hi())
                        .stroke(Stroke::new(1.0, border()))
                        .corner_radius(8.0)
                        .inner_margin(egui::Margin::symmetric(14, 10))
                        .show(ui, |ui| {
                            ui.set_max_width(360.0);
                            ui.label(RichText::new(&self.notice).size(13.0));
                        });
                });
        }
    }
}
