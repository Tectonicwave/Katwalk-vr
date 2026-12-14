//! Guest community content and reference catalogue.
use super::*;
use crate::kat_community::{self, CommunityError, GameCategory, HelpEntry, NotificationEntry};
use crate::notification_state::{NotificationState, NotificationStatus};
#[derive(Default)]
enum Feed<T> {
    #[default]
    Unloaded,
    Loading(Receiver<Result<Vec<T>, CommunityError>>),
    Ready(Vec<T>),
    Failed(String),
}

impl<T: Send + 'static> Feed<T> {
    fn ensure_loaded(&mut self, fetch: fn() -> Result<Vec<T>, CommunityError>) {
        if matches!(self, Self::Unloaded) {
            self.refresh(fetch);
        }
    }

    fn refresh(&mut self, fetch: fn() -> Result<Vec<T>, CommunityError>) {
        if matches!(self, Self::Loading(_)) {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        *self = match std::thread::Builder::new()
            .name("kat-community".into())
            .spawn(move || {
                let _ = sender.send(fetch());
            }) {
            Ok(_) => Self::Loading(receiver),
            Err(_) => Self::Failed("Could not start community worker. Try again.".into()),
        };
    }

    fn poll(&mut self) {
        if let Self::Loading(receiver) = self {
            *self = match receiver.try_recv() {
                Ok(Ok(entries)) => Self::Ready(entries),
                Ok(Err(error)) => Self::Failed(error.to_string()),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    Self::Failed("Community worker ended without a result. Try again.".into())
                }
            };
        }
    }

    fn show(
        &mut self,
        ui: &mut egui::Ui,
        title: &str,
        fetch: fn() -> Result<Vec<T>, CommunityError>,
        render: impl FnOnce(&mut egui::Ui, &[T]),
    ) {
        self.ensure_loaded(fetch);
        let loading = matches!(self, Self::Loading(_));
        let button = if matches!(self, Self::Failed(_)) {
            "Retry"
        } else {
            "Refresh"
        };
        let mut reload = |ui: &mut egui::Ui| {
            if ui
                .add_enabled_ui(!loading, |ui| pill_button(ui, button, false, true))
                .inner
                .clicked()
            {
                self.refresh(fetch);
            }
        };
        if ui.available_width() >= 510. {
            ui.horizontal(|ui| {
                ui.label(emphasis(title, 17.));
                ui.label(weak("Public feed from KAT"));
                ui.with_layout(
                    egui::Layout::right_to_left(egui::Align::Center),
                    &mut reload,
                );
            });
        } else {
            ui.label(emphasis(title, 17.));
            reload(ui);
        }
        ui.add_space(SP_S);
        match self {
            Self::Unloaded => {
                ui.label(weak("Not loaded."));
            }
            Self::Loading(_) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Loading…");
                });
            }
            Self::Failed(error) => {
                ui.label(RichText::new(error.as_str()).color(warn()));
            }
            Self::Ready(entries) if entries.is_empty() => {
                ui.label(weak("No entries returned by the service."));
            }
            Self::Ready(entries) => render(ui, entries),
        }
    }
}

struct CommunityFetchers {
    games: fn() -> Result<Vec<GameCategory>, CommunityError>,
    help: fn() -> Result<Vec<HelpEntry>, CommunityError>,
    notifications: fn() -> Result<Vec<NotificationEntry>, CommunityError>,
}

impl Default for CommunityFetchers {
    fn default() -> Self {
        // Headless tests never call network services. Fixture functions
        // exercise the same worker and polling state machine.
        if cfg!(test) {
            fn empty<T>() -> Result<Vec<T>, CommunityError> {
                Ok(Vec::new())
            }
            return Self {
                games: empty,
                help: empty,
                notifications: empty,
            };
        }
        Self {
            games: kat_community::fetch_games,
            help: kat_community::fetch_help,
            notifications: kat_community::fetch_notifications,
        }
    }
}

#[test]
fn default_test_fetchers_remain_offline() {
    let fetchers = CommunityFetchers::default();
    assert_eq!((fetchers.games)(), Ok(Vec::new()));
    assert_eq!((fetchers.help)(), Ok(Vec::new()));
    assert_eq!((fetchers.notifications)(), Ok(Vec::new()));
}

#[derive(Default)]
pub(super) struct CommunityUi {
    games: Feed<GameCategory>,
    help: Feed<HelpEntry>,
    notifications: Feed<NotificationEntry>,
    notification_ui: NotificationUi,
    fetchers: CommunityFetchers,
    game_grid: crate::ui_community_games::GameGrid,
}
impl CommunityUi {
    pub(super) fn poll(&mut self) {
        self.games.poll();
        self.help.poll();
        self.notifications.poll();
    }
    pub(crate) fn show_feed(&mut self, ui: &mut egui::Ui, section: usize) {
        match section {
            0 => settings_card(ui, |ui| {
                self.games.show(
                    ui,
                    "KAT game catalogue",
                    self.fetchers.games,
                    |ui, entries| self.game_grid.show(ui, entries),
                )
            }),
            1 => settings_card(ui, |ui| {
                self.help
                    .show(ui, "KAT help", self.fetchers.help, help_entries)
            }),
            2 => settings_card(ui, |ui| {
                self.notification_ui.ensure_loaded();
                ui.label(weak("Public announcements, not your account inbox. Archive and Hide are local only; neither deletes anything on KAT."));
                self.notifications.show(
                    ui,
                    "KAT public announcements",
                    self.fetchers.notifications,
                    |ui, entries| self.notification_ui.show(ui, entries),
                )
            }),
            _ => unreachable!("invalid feed"),
        }
    }
}
pub(crate) fn achievement_catalogue(ui: &mut egui::Ui) {
    ui.label(weak(
        "Reference catalogue from the official KAT app. Personal progress is unavailable.",
    ));
    ui.add_space(SP_S);
    for (name, entries) in ACHIEVEMENT_GROUPS {
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.label(emphasis(name, 16.0));
            ui.label(weak(format!("{} catalogue entries", entries.len())));
        });

        ui.add_space(SP_XS);
        achievement_tiles(ui, entries);
        ui.add_space(SP_M);
    }
}
// Remote strings are ordinary egui labels, never HTML, markdown, hyperlinks,
// images, or commands. Keep the service's wording and metadata as returned.
fn remote_text(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(text).wrap());
}

pub(crate) fn supplied(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

fn help_content(entry: &HelpEntry) -> impl Iterator<Item = &str> {
    entry
        .content
        .as_deref()
        .into_iter()
        .chain(
            entry
                .sections
                .iter()
                .filter_map(|section| section.content.as_deref()),
        )
        .filter_map(|content| supplied(Some(content)))
}

fn help_entries(ui: &mut egui::Ui, entries: &[HelpEntry]) {
    ui.label(weak(
        "Published help · plain text only. Links and embedded media are inactive.",
    ));
    let enabled: Vec<_> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.enabled != 0)
        .collect();
    if enabled.is_empty() {
        ui.label(weak("No enabled help articles returned."));
    }
    for (index, entry) in enabled {
        let title = supplied(Some(&entry.title)).unwrap_or("Untitled article");
        ui.separator();
        egui::CollapsingHeader::new(truncate(title, 60).replace('？', "?"))
            .id_salt(("community-help", entry.id, index))
            .default_open(false)
            .show(ui, |ui| {
                if title.chars().count() > 60 {
                    remote_text(ui, title);
                }
                if let Some(published) = supplied(entry.published.as_deref()) {
                    ui.add(egui::Label::new(weak(format!("Published: {published}"))).wrap());
                }
                let mut content = help_content(entry).peekable();
                if content.peek().is_none() {
                    ui.label(weak("No text content returned."));
                }
                for (index, section) in content.enumerate() {
                    if index != 0 {
                        ui.add_space(SP_S);
                    }
                    remote_text(ui, section);
                }
            });
    }
}

#[derive(Default)]
struct NotificationUi {
    state: Option<NotificationState>,
    filter: usize,
    action_error: Option<String>,
}

impl NotificationUi {
    fn ensure_loaded(&mut self) {
        // Other community views do not touch notification storage.
        // Headless tests supply a temporary fixture explicitly.
        #[cfg(not(test))]
        if self.state.is_none() {
            self.state = Some(NotificationState::load(
                Store::path().with_file_name("notification_state.tsv"),
            ));
        }
    }

    fn status(&self, id: &str) -> NotificationStatus {
        self.state
            .as_ref()
            .map(|state| state.status(id))
            .unwrap_or(NotificationStatus::Visible)
    }

    fn change_status(&mut self, id: &str, status: NotificationStatus) {
        self.action_error = match self.state.as_mut() {
            Some(state) => match status {
                NotificationStatus::Visible => state.restore(id),
                NotificationStatus::Archived => state.archive(id),
                NotificationStatus::Hidden => state.hide(id),
            }
            .err(),
            None => Some("Local notification storage is unavailable.".into()),
        };
    }

    fn show(&mut self, ui: &mut egui::Ui, entries: &[NotificationEntry]) {
        segmented(
            ui,
            "public-notification-filter",
            &["Inbox", "Archived", "Hidden", "All"],
            &mut self.filter,
        );
        ui.label(weak(
            "Filters apply to announcements returned by the latest feed.",
        ));
        if let Some(error) = self.state.as_ref().and_then(NotificationState::error) {
            ui.label(RichText::new(error).color(warn()));
        }
        if self.state.is_none() {
            ui.label(weak("Local notification controls unavailable."));
        }
        if let Some(error) = &self.action_error {
            ui.label(RichText::new(error).color(warn()));
        }
        let mut shown = false;
        for (index, entry) in entries.iter().enumerate() {
            let status = self.status(&entry.id);
            if !notification_filter_matches(self.filter, status) {
                continue;
            }
            shown = true;
            ui.separator();
            ui.push_id((&entry.id, index), |ui| {
                ui.add(
                    egui::Label::new(emphasis(
                        supplied(Some(&entry.title)).unwrap_or("Untitled announcement"),
                        15.0,
                    ))
                    .wrap(),
                );
                if let Some(subtitle) = supplied(Some(&entry.subtitle)) {
                    remote_text(ui, subtitle);
                }
                ui.horizontal_wrapped(|ui| {
                    if let Some(created) = supplied(Some(&entry.created)) {
                        ui.label(weak(format!("Created: {created}")));
                    }
                    ui.label(weak(format!("Device code: {}", entry.device_type)));
                    if entry.forced {
                        ui.label(weak("Service marked forced"));
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    match status {
                        NotificationStatus::Visible => {}
                        NotificationStatus::Archived => {
                            ui.label(weak("Archived locally"));
                        }
                        NotificationStatus::Hidden => {
                            ui.label(weak("Hidden locally"));
                        }
                    }
                    ui.add_enabled_ui(self.state.is_some(), |ui| {
                        if status == NotificationStatus::Visible {
                            if pill_button(ui, "Archive", false, true).clicked() {
                                self.change_status(&entry.id, NotificationStatus::Archived);
                            }
                        } else if pill_button(ui, "Restore", false, true).clicked() {
                            self.change_status(&entry.id, NotificationStatus::Visible);
                        }
                        if status != NotificationStatus::Hidden
                            && pill_button(ui, "Hide (local)", false, true).clicked()
                        {
                            self.change_status(&entry.id, NotificationStatus::Hidden);
                        }
                    });
                });
                ui.add_space(SP_S);
            });
        }
        if !shown {
            ui.label(weak("No announcements in this filter."));
        }
    }
}

fn notification_filter_matches(filter: usize, status: NotificationStatus) -> bool {
    match filter {
        0 => status == NotificationStatus::Visible,
        1 => status == NotificationStatus::Archived,
        2 => status == NotificationStatus::Hidden,
        _ => true,
    }
}

// User-provided screenshot reference only, never an earned/total progress
// value. Names and thresholds transcribed from the supplied UI screenshots;
// the truncated C2 Plus Enhanced title is explicitly marked as such.
pub(crate) const ACHIEVEMENT_GROUPS: [(&str, &[&str]); 4] = [
    (
        "Device Pioneer",
        &[
            "Walk C3 Ultra",
            "Walk C3 Core",
            "Walk C2 Plus Enhanced (title truncated)",
            "Sit Module",
            "VR Armband",
            "Walk C",
            "Walk C2",
            "Walk C2 Core",
            "loco S",
            "loco",
        ],
    ),
    (
        "Mileage Legends",
        &[
            "100 steps",
            "10K steps",
            "50K steps",
            "100K steps",
            "200K steps",
            "500K steps",
            "1M steps",
            "2M steps",
            "5M steps",
            "10M steps",
        ],
    ),
    (
        "Time Alchemist",
        &[
            "10 min", "10 h", "50 h", "100 h", "200 h", "500 h", "1000 h", "5000 h",
        ],
    ),
    (
        "KAT Vanguard",
        &[
            "Profile",
            "Contributor",
            "10th Anniversary",
            "Black Friday",
            "Glowing Festive Pine",
        ],
    ),
];

fn achievement_columns(width: f32) -> usize {
    (((width + SP_S) / (132.0 + SP_S)).floor() as usize).clamp(1, 6)
}

fn achievement_tiles(ui: &mut egui::Ui, entries: &[&str]) {
    let width = ui.available_width();
    let columns = achievement_columns(width);
    let tile_width = (width - SP_S * (columns - 1) as f32) / columns as f32;
    let wrap_width = (tile_width - 2.0 * SP_S).max(1.0);
    let titles: Vec<_> = entries
        .iter()
        .map(|entry| {
            let size = if entry.starts_with(|c: char| c.is_ascii_digit()) {
                18.0
            } else {
                15.0
            };
            ui.painter().layout(
                (*entry).to_owned(),
                semibold_font(size),
                text_main(),
                wrap_width,
            )
        })
        .collect();
    let title_height = titles.iter().map(|g| g.size().y).fold(0.0_f32, f32::max);
    let tile_height = (2.0 * SP_S + title_height).max(42.0);
    // A uniform neutral tile treatment. These catalogue labels are not
    // interactive badges and have no earned, locked or progress state.
    for row in titles.chunks(columns) {
        let (response, painter) =
            ui.allocate_painter(Vec2::new(width, tile_height), egui::Sense::hover());
        for (column, title) in row.iter().enumerate() {
            let rect = egui::Rect::from_min_size(
                response.rect.min + Vec2::new(column as f32 * (tile_width + SP_S), 0.0),
                Vec2::new(tile_width, tile_height),
            );
            painter.hline(rect.x_range(), rect.bottom(), Stroke::new(1., border()));
            painter.galley(
                egui::pos2(rect.left() + SP_S, rect.top() + SP_S),
                title.clone(),
                text_main(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_notification_filters_and_local_actions_survive_reload() {
        let directory = std::env::temp_dir().join(format!(
            "katwalk-notification-ui-test-{}",
            std::process::id()
        ));
        std::fs::create_dir(&directory).unwrap();
        let path = directory.join("notification_state.tsv");
        let mut view = NotificationUi {
            state: Some(NotificationState::load(path.clone())),
            ..Default::default()
        };
        assert_eq!(view.filter, 0);
        assert_eq!(view.status("fixture-a"), NotificationStatus::Visible);
        view.change_status("fixture-a", NotificationStatus::Archived);
        assert!(view.action_error.is_none());
        view.change_status("fixture-b", NotificationStatus::Hidden);
        assert!(view.action_error.is_none());
        view.state = Some(NotificationState::load(path));
        assert_eq!(view.status("fixture-a"), NotificationStatus::Archived);
        assert_eq!(view.status("fixture-b"), NotificationStatus::Hidden);
        for (filter, status) in [
            (0, NotificationStatus::Visible),
            (1, NotificationStatus::Archived),
            (2, NotificationStatus::Hidden),
        ] {
            assert!(notification_filter_matches(filter, status));
            assert!(notification_filter_matches(3, status));
            for other in 0..3 {
                assert_eq!(notification_filter_matches(other, status), other == filter);
            }
        }
        view.change_status("fixture-a", NotificationStatus::Visible);
        assert!(view.action_error.is_none());
        assert_eq!(view.status("fixture-a"), NotificationStatus::Visible);
        let entries = [NotificationEntry {
            id: "fixture-b".into(),
            title: "Fixture announcement".into(),
            subtitle: "Literal text".into(),
            created: "Fixture date".into(),
            device_type: 0,
            forced: true,
        }];
        let ctx = egui::Context::default();
        set_theme(&ctx);
        for filter in 0..4 {
            view.filter = filter;
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(360.0, 650.0),
                    )),
                    ..Default::default()
                },
                |root| {
                    egui::CentralPanel::default().show(root, |ui| {
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            let available = ui.available_width();
                            ui.set_min_width(available);
                            view.show(ui, &entries);
                            assert!(ui.min_rect().width() <= available + 2.0);
                        });
                    });
                },
            );
            output.drop_without_applying_deltas();
        }
        assert_eq!(view.status("fixture-b"), NotificationStatus::Hidden);
        view.change_status("fixture-b", NotificationStatus::Visible);
        assert_eq!(view.status("fixture-b"), NotificationStatus::Visible);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn achievement_grid_adapts_columns_without_exceeding_available_width() {
        for (width, expected) in [(120.0, 1), (300.0, 2), (600.0, 4), (900.0, 6), (1400.0, 6)] {
            let columns = achievement_columns(width);
            assert_eq!(columns, expected);
            let tile_width = (width - SP_S * (columns - 1) as f32) / columns as f32;
            assert!(tile_width >= 132.0_f32.min(width));
            assert!(
                (tile_width * columns as f32 + SP_S * (columns - 1) as f32 - width).abs() < 0.01
            );
        }
    }

    #[test]
    fn help_content_keeps_literal_nonempty_sections_in_source_order() {
        use crate::kat_community::HelpSection;
        let entry = HelpEntry {
            id: 7,
            title: "Test".into(),
            published: None,
            enabled: 1,
            content: Some(" Intro ".into()),
            sections: vec![
                HelpSection { content: None },
                HelpSection {
                    content: Some("  ".into()),
                },
                HelpSection {
                    content: Some("<a href='https://example.invalid'>text</a>".into()),
                },
                HelpSection {
                    content: Some("Last".into()),
                },
            ],
        };
        assert_eq!(
            help_content(&entry).collect::<Vec<_>>(),
            vec![
                "Intro",
                "<a href='https://example.invalid'>text</a>",
                "Last"
            ]
        );
    }

    #[test]
    fn guest_feeds_poll_independently() {
        let (game_tx, game_rx) = mpsc::channel();
        let (help_tx, help_rx) = mpsc::channel();
        let (notice_tx, notice_rx) = mpsc::channel();
        let mut community = CommunityUi {
            games: Feed::Loading(game_rx),
            help: Feed::Loading(help_rx),
            notifications: Feed::Loading(notice_rx),
            ..Default::default()
        };
        community.poll();
        assert!(matches!(community.games, Feed::Loading(_)));
        game_tx
            .send(Ok(vec![GameCategory {
                id: 3,
                name: "Synthetic".into(),
                sort: 0,
                games: vec![],
            }]))
            .unwrap();
        help_tx.send(Err(CommunityError::Refused)).unwrap();
        drop(notice_tx);
        community.poll();
        assert!(
            matches!(&community.games, Feed::Ready(rows) if rows.len() == 1 && rows[0].id == 3)
        );
        assert!(
            matches!(&community.help, Feed::Failed(error) if error == &CommunityError::Refused.to_string())
        );
        assert!(matches!(community.notifications, Feed::Failed(_)));
    }

    #[test]
    fn guest_refresh_does_not_replace_active_worker() {
        let (tx, rx) = mpsc::channel();
        let mut feed: Feed<GameCategory> = Feed::Loading(rx);
        feed.refresh(|| panic!("duplicate refresh must not launch"));
        tx.send(Ok(vec![])).unwrap();
        feed.poll();
        assert!(matches!(feed, Feed::Ready(rows) if rows.is_empty()));
    }

    #[test]
    fn guest_sections_load_once_on_open_and_render_typed_rows() {
        use crate::kat_community::{GameEntry, HelpSection};
        let mut community = CommunityUi::default();
        let ctx = egui::Context::default();
        set_theme(&ctx);
        assert!(matches!(community.games, Feed::Unloaded));
        assert!(matches!(community.help, Feed::Unloaded));
        assert!(matches!(community.notifications, Feed::Unloaded));
        for section in 0..3 {
            let output = ctx.run_ui(egui::RawInput::default(), |root| {
                egui::CentralPanel::default().show(root, |ui| community.show_feed(ui, section));
            });
            output.drop_without_applying_deltas();
            assert!(matches!(community.games, Feed::Loading(_)));
            if section == 0 {
                assert!(matches!(community.help, Feed::Unloaded));
                assert!(matches!(community.notifications, Feed::Unloaded));
            } else if section == 1 {
                assert!(matches!(community.help, Feed::Loading(_)));
                assert!(matches!(community.notifications, Feed::Unloaded));
            }
        }
        assert!(matches!(community.notifications, Feed::Loading(_)));
        community.games = Feed::Ready(vec![GameCategory {
            id: 1,
            name: "Synthetic category".into(),
            sort: 2,
            games: vec![GameEntry {
                id: "example".into(),
                name: "Synthetic game".into(),
                description: Some("<img src='https://example.invalid/image'>".into()),
                developer: None,
                recommendation: Some(0.5),
                image_url: None,
            }],
        }]);
        community.help = Feed::Ready(vec![HelpEntry {
            id: 1,
            title: "Synthetic help".into(),
            published: None,
            enabled: 1,
            content: Some("<a href='https://example.invalid'>text</a>".into()),
            sections: vec![HelpSection {
                content: Some("Synthetic section".into()),
            }],
        }]);
        community.notifications = Feed::Ready(vec![NotificationEntry {
            id: "example".into(),
            title: "Synthetic notice".into(),
            subtitle: "https://example.invalid".into(),
            created: "Synthetic date".into(),
            device_type: 0,
            forced: true,
        }]);
        for section in 0..3 {
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(360.0, 650.0),
                    )),
                    ..Default::default()
                },
                |root| {
                    egui::CentralPanel::default().show(root, |ui| {
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            let available = ui.available_width();
                            ui.set_min_width(available);
                            community.show_feed(ui, section);
                            assert!(ui.min_rect().width() <= available + 2.0);
                        });
                    });
                },
            );
            output.drop_without_applying_deltas();
        }
        assert!(matches!(community.games, Feed::Ready(ref rows) if rows[0].id == 1));
        assert!(matches!(community.help, Feed::Ready(ref rows) if rows[0].id == 1));
        assert!(
            matches!(community.notifications, Feed::Ready(ref rows) if rows[0].id == "example")
        );
    }
}
