//! Optional, in-memory KAT account connection and read-only account snapshot.
use super::kat_account::{self, Account, AccountAction, CapabilityStatus, EthernetAdapter, Totals};
use super::secret::Secret;
use super::*;
use crate::ui_community::{self, CommunityUi, supplied};
#[derive(Clone, Copy, PartialEq, Eq)]
enum JobKind {
    Preview,
    Connect,
}

enum JobResult {
    Preview(Result<EthernetAdapter, String>),
    Connect(Result<Box<Account>, String>),
}

struct Pending {
    kind: JobKind,
    receiver: Receiver<JobResult>,
    discarded: bool,
}

#[derive(Default)]
pub(crate) struct AccountUi {
    email: Secret<String>,
    password: Secret<String>,
    adapter: Option<EthernetAdapter>,
    approved: bool,
    account: Option<Account>,
    ownership_window: Option<kat_account::OwnershipWindow>,
    history: history::HistoryView,
    connecting: Option<Arc<AtomicBool>>,
    pending: Option<Pending>,
    account_worker: Option<std::thread::JoinHandle<()>>,
    error: Option<String>,
    sign_in_open: bool,
    section: usize,
    community: CommunityUi,
}

impl AccountUi {
    fn clear_credentials(&mut self) {
        self.email.wipe();
        self.password.wipe();
    }

    pub(crate) fn update(&mut self, page: Page) {
        if page != Page::Profile
            && !self
                .pending
                .as_ref()
                .is_some_and(|job| job.kind == JobKind::Connect)
        {
            self.leave_profile();
        }
        self.poll();
        if let Some(account) = self.account.as_ref() {
            self.history
                .tick(account, !self.sign_in_open && self.pending.is_none());
        }
    }

    fn leave_profile(&mut self) {
        if self.sign_in_open {
            self.cancel_sign_in();
        }
    }

    fn cancel_sign_in(&mut self) {
        self.clear_credentials();
        self.adapter = None;
        self.approved = false;
        self.error = None;
        self.sign_in_open = false;
        if let Some(cancel) = self.connecting.take() {
            cancel.store(true, Ordering::Release);
        }
        // Cancellation stops the owned transport process, but cannot recall
        // bytes already sent. Keep the receiver until cleanup completes.
        if let Some(pending) = &mut self.pending {
            pending.discarded = true;
        }
    }

    fn disconnect(&mut self) {
        self.cancel_sign_in();
        self.reset_history();
        self.account = None;
    }

    fn reset_history(&mut self) {
        self.ownership_window = None;
        if let Some(scope) = self.account.as_ref().and_then(|a| a.scope.as_ref()) {
            scope.revoke();
        }
        self.history.stop();
        self.history = history::HistoryView::default();
    }

    fn launch(&mut self, kind: JobKind, task: impl FnOnce() -> JobResult + Send + 'static) {
        debug_assert!(self.pending.is_none());
        let (sender, receiver) = mpsc::channel();
        match std::thread::Builder::new()
            .name("kat-account".into())
            .spawn(move || {
                let result = task();
                let _ = sender.send(result);
            }) {
            Ok(worker) => {
                self.account_worker = Some(worker);
                self.pending = Some(Pending {
                    kind,
                    receiver,
                    discarded: false,
                });
            }
            Err(_) => self.error = Some("Could not start account worker. Try again.".into()),
        }
    }

    fn preview(&mut self) {
        if self.pending.is_some() || self.history.busy() {
            return;
        }
        self.cancel_sign_in();
        self.sign_in_open = true;
        self.launch(JobKind::Preview, || {
            JobResult::Preview(kat_account::ethernet_adapter())
        });
    }

    fn take_login(&mut self) -> Option<(Secret<String>, Secret<String>, EthernetAdapter)> {
        if self.pending.is_some()
            || self.history.busy()
            || !self.approved
            || self.email.trim().is_empty()
            || self.password.is_empty()
        {
            return None;
        }
        let adapter = self.adapter.take()?;
        let email = std::mem::take(&mut self.email);
        let password = std::mem::take(&mut self.password);
        self.approved = false;
        self.error = None;
        Some((email, password, adapter))
    }

    fn connect(&mut self) {
        let Some((email, password, adapter)) = self.take_login() else {
            return;
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        self.connecting = Some(cancelled.clone());
        self.launch(JobKind::Connect, move || {
            JobResult::Connect(
                kat_account::connect(email, password, adapter, cancelled).map(Box::new),
            )
        });
    }

    pub(crate) fn poll(&mut self) {
        self.community.poll();
        if let Some(account) = self.account.as_mut() {
            self.history.poll(account);
        }
        let Some(pending) = &self.pending else {
            return;
        };
        let result = match pending.receiver.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => None,
        };
        self.connecting = None;
        let discarded = pending.discarded;
        self.pending = None;
        let result = if self
            .account_worker
            .take()
            .is_some_and(|worker| worker.join().is_err())
        {
            None
        } else {
            result
        };
        if discarded {
            return;
        }
        match result {
            Some(JobResult::Preview(Ok(adapter))) => self.adapter = Some(adapter),
            Some(JobResult::Connect(Ok(mut account))) => {
                self.reset_history();
                self.history
                    .initial_failure(account.initial_history_error.take());
                self.ownership_window = account.scope.as_ref().and_then(|s| s.ownership_window());
                self.account = Some(*account);
                self.sign_in_open = false;
            }
            // Backend contract: errors contain fixed, sanitized messages,
            // never raw server bodies, credentials or tokens.
            Some(JobResult::Preview(Err(error)) | JobResult::Connect(Err(error))) => {
                self.error = Some(error);
            }
            None => self.error = Some("Account worker ended without a result. Try again.".into()),
        }
    }

    /// One effective display identity; never changes the stored local profile.
    pub(crate) fn display_name<'a>(&'a self, local: &'a str) -> &'a str {
        self.account
            .as_ref()
            .map(|account| account.name.trim())
            .filter(|name| !name.is_empty())
            .unwrap_or(local)
    }

    #[allow(
        dead_code,
        reason = "Optional profile extension consumes login continuity"
    )]
    pub(super) fn covers_observation(&self, start_ms: u64, end_ms: u64) -> bool {
        self.ownership_window.as_ref().is_some_and(|window| {
            window.covers(
                self.account
                    .as_ref()
                    .and_then(|account| account.scope.as_ref()),
                start_ms,
                end_ms,
            )
        })
    }

    pub(crate) fn linked(&self) -> bool {
        self.account.is_some()
    }

    pub(crate) fn local_profile_to_save(
        &self,
        stored: &activity::Profile,
        draft: &activity::Profile,
    ) -> activity::Profile {
        let mut profile = draft.clone();
        if self.linked() {
            // The hidden local display name is not editable while linked.
            profile.name = stored.name.clone();
        }
        profile
    }

    pub(crate) fn header_control(&mut self, ui: &mut egui::Ui) {
        if self.linked() {
            let active = self
                .account
                .as_ref()
                .and_then(|a| a.scope.as_ref())
                .is_some_and(|s| s.active());
            state_badge(
                ui,
                if active { "Connected" } else { "Snapshot" },
                if active { good() } else { muted() },
            );
            if self.sign_in_open {
                if pill_button(ui, "Cancel refresh", false, true).clicked() {
                    self.cancel_sign_in();
                }
            } else if ui
                .add_enabled_ui(self.pending.is_none() && !self.history.busy(), |ui| {
                    pill_button(ui, "Sign in again", false, true)
                })
                .inner
                .clicked()
            {
                self.sign_in_open = true;
            }
            if pill_button(ui, "Disconnect", false, true)
                .on_hover_text(
                    "Drops the local snapshot; does not log out of the official service.",
                )
                .clicked()
            {
                self.disconnect();
            }
        } else if self.sign_in_open || self.pending.is_some() {
            if pill_button(ui, "Cancel sign-in", false, true).clicked() {
                self.disconnect();
            }
        } else if pill_button(ui, "Sign in to KAT", false, true).clicked() {
            self.sign_in_open = true;
        }
    }

    pub(crate) fn edit_local_name(&self) -> bool {
        !self.linked()
    }
    pub(crate) fn show(&mut self, ui: &mut egui::Ui) {
        segmented(
            ui,
            "kat-community-section",
            &[
                "Games",
                "Help forum",
                "Notifications",
                "Walker Ranking",
                "Mods",
                "Feedback",
            ],
            &mut self.section,
        );
        ui.add_space(SP_M);
        match self.section {
            0..=2 => self.community.show_feed(ui, self.section),
            3 => self.show_ranking(ui),
            4 => {
                settings_card(ui, |ui| {
                    ui.label(emphasis("Mods", 17.0));
                    ui.label(weak("Mod catalogue and downloads are unavailable. No verified service integration."));
                })
            }
            _ => settings_card(ui, |ui| {
                ui.label(emphasis("Feedback", 17.0));
                ui.label(weak(if self.linked() {
                    "Feedback submission unavailable."
                } else {
                    "Sign in required"
                }));
            }),
        }
    }

    pub(crate) fn show_achievement_summary(&self, ui: &mut egui::Ui) -> bool {
        let mut open = false;
        settings_card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(emphasis("Achievements", 16.0));
                if let Some(account) = &self.account {
                    let points = account
                        .points
                        .map(points_label)
                        .unwrap_or_else(|| "Not returned".into());
                    ui.label(weak(format!("Account points: {points}")));
                }
                if pill_button(ui, "Achievement Center", false, true).clicked() {
                    open = true;
                }
            });
            ui.label(weak(if self.linked() {
                "Live achievement records unavailable."
            } else {
                "Sign in required"
            }));
        });
        open
    }

    pub(crate) fn show_achievement_center(&self, ui: &mut egui::Ui) {
        settings_card(ui, |ui| {
            ui.label(emphasis("Achievement Center", 17.0));
            ui.label(weak(if self.linked() {
                "Live achievement records unavailable."
            } else {
                "Sign in required"
            }));

            ui_community::achievement_catalogue(ui);
        });
    }

    fn show_ranking(&self, ui: &mut egui::Ui) {
        settings_card(ui, |ui| {
            ui.label(emphasis("Walker Ranking", 17.0));
            ui.label(weak(if self.linked() {
                "Live ranking unavailable."
            } else {
                "Sign in required"
            }));
        });
    }

    pub(crate) fn show_account(&mut self, ui: &mut egui::Ui) {
        if !self.sign_in_open && self.pending.is_none() {
            return;
        }
        settings_card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(emphasis(
                    if self.linked() {
                        "Refresh or switch account"
                    } else {
                        "Sign in to KAT"
                    },
                    17.0,
                ));
                state_badge(ui, "Optional", muted());
            });
            ui.label(weak("Remote account data is read-only and separate from your local walk history and personal details."));
            if self.linked() {
                ui.label(weak("Re-enter credentials and approve the adapter. The previous snapshot stays visible until a new login succeeds."));
            }
            ui.add_space(SP_S);

            if let Some(pending) = &self.pending {
                ui.horizontal_wrapped(|ui| {
                    ui.spinner();
                    ui.label(if pending.discarded {
                        "Cancelling request and cleaning up…"
                    } else if pending.kind == JobKind::Preview {
                        "Checking local Ethernet adapter…"
                    } else {
                        "Connecting to KAT account…"
                    });
                });
                if !pending.discarded && pill_button(ui, "Cancel request", false, true).clicked() {
                    self.cancel_sign_in();
                }
            } else if self.sign_in_open {
                self.login_form(ui);
            }

            if let Some(error) = &self.error {
                ui.label(RichText::new(error).color(warn()));
            }
            ui.add_space(SP_S);
            ui.label(weak("KAT history can refresh for one hour after sign-in. Your account ID stays in memory for these reads. Disconnect to stop. Local walks stay on this computer."));
        });
    }

    pub(crate) fn show_details(&mut self, ui: &mut egui::Ui) -> bool {
        let mut open = false;
        settings_card(ui, |ui| {
            if let Some(account) = &self.account {
                account_details(ui, account);
            } else {
                ui.label(emphasis("KAT account details", 16.0));
                ui.label(weak("Sign in required"));
            }
            ui.add_space(SP_S);
            if pill_button(ui, "Avatar selector", false, true).clicked() {
                open = true;
            }
        });
        open
    }

    pub(crate) fn show_avatar_selector(&self, ui: &mut egui::Ui) {
        settings_card(ui, |ui| {
            ui.label(emphasis("KAT account avatar", 17.0));
            if let Some(account) = &self.account {
                ui.label(weak(format!(
                    "Login snapshot avatar: {}",
                    avatar_label(account.avatar.as_deref())
                )));
                ui.label(weak("Avatar catalogue and selection unavailable."));
            } else {
                ui.label(weak("Sign in required to see your current avatar. The avatar catalogue and selection are unavailable."));
            }
        });
    }

    pub(crate) fn show_points_tasks(&self, ui: &mut egui::Ui) {
        settings_card(ui, |ui| {
            ui.label(emphasis("Points & Daily Tasks", 17.0));
            if let Some(account) = &self.account {
                stat(
                    ui,
                    "Account points · login snapshot",
                    account
                        .points
                        .map(points_label)
                        .unwrap_or_else(|| "Not returned".into()),
                );
                ui.label(weak(capability_detail(AccountAction::Points)));
                ui.separator();
                ui.label(emphasis("Daily tasks & rewards", 15.0));
                ui.label(weak("Daily tasks and rewards unavailable."));
            } else {
                ui.label(weak("Sign in required to see your points balance. Daily tasks and rewards are unavailable."));
            }
        });
    }

    pub(crate) fn show_history(
        &mut self,
        ui: &mut egui::Ui,
        local: &crate::session::api::ActivityView,
    ) {
        if let Some(account) = self.account.as_ref() {
            self.history.show(
                ui,
                account,
                local,
                !self.sign_in_open && self.pending.is_none(),
            );
        }
    }

    pub(crate) fn show_totals(&self, ui: &mut egui::Ui) -> bool {
        let mut open = false;
        if let Some(account) = &self.account {
            settings_card(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(emphasis("KAT server totals", 16.0));
                    if pill_button(ui, "Compare history", false, true).clicked() {
                        open = true;
                    }
                });
                account_totals(ui, account);
            });
        }
        open
    }

    fn login_form(&mut self, ui: &mut egui::Ui) {
        ui.label(weak("Login sends your account credentials and the actual Ethernet MAC address shown below to the KAT service. Nothing is sent until you approve the adapter and select Connect. No credentials or KAT history are saved to disk."));
        if self.adapter.is_none() {
            if pill_button(ui, "Check Ethernet adapter", true, true).clicked() {
                self.preview();
            }
            return;
        }
        if let Some(adapter) = &self.adapter {
            ui.label(RichText::new(format!("Adapter: {}", truncate(&adapter.name, 48))).strong());
            ui.label(format!("MAC: {}", adapter.mac));
        }
        ui.checkbox(
            &mut self.approved,
            "I approve sending this Ethernet MAC on login",
        );
        ui.add_space(SP_S);
        credential_field(ui, "Email", &mut self.email, false);
        credential_field(ui, "Password", &mut self.password, true);
        let enabled = self.approved && !self.email.trim().is_empty() && !self.password.is_empty();
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled_ui(enabled, |ui| pill_button(ui, "Connect", true, true))
                .inner
                .clicked()
            {
                self.connect();
            }
            if pill_button(ui, "Clear / cancel", false, true).clicked() {
                self.cancel_sign_in();
            }
        });
    }
}

impl Drop for AccountUi {
    fn drop(&mut self) {
        self.disconnect();
        if let Some(worker) = self.account_worker.take()
            && worker.join().is_err()
        {
            eprintln!("KAT account worker stopped unexpectedly during shutdown.");
        }
    }
}

fn tile_label(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(11.5).strong().color(faint()));
}

fn stat(ui: &mut egui::Ui, label: &str, value: String) {
    ui.vertical(|ui| {
        tile_label(ui, label);
        ui.label(RichText::new(value).size(16.0).strong().color(text_main()));
    });
}

fn credential_field(ui: &mut egui::Ui, label: &str, value: &mut String, password: bool) {
    ui.label(weak(label));
    let width = ui.available_width().min(440.0);
    let mut output = egui::TextEdit::singleline(value)
        .id_salt(("kat-account", label))
        .password(password)
        .desired_width(width)
        .show(ui);
    // egui also feeds password text to its undoer. Do not retain a second
    // credential copy in widget history, including when a form is hidden.
    output.state.clear_undoer();
    output.state.store(ui.ctx(), output.response.id);
    ui.add_space(SP_S);
}

fn number(value: f64, precision: usize) -> String {
    if !value.is_finite() || value < 0.0 {
        "Unavailable".into()
    } else if value >= 1e12 {
        format!("{value:.2e}")
    } else {
        format!("{value:.precision$}")
    }
}

fn account_details(ui: &mut egui::Ui, account: &Account) {
    ui.label(emphasis("KAT account details", 16.0));
    ui.label(weak(
        "Read-only login snapshot · not used for local walk estimates.",
    ));
    if account.name.trim().is_empty() {
        ui.label(weak(
            "Account name unavailable; showing local name in header.",
        ));
    }
    let details = account_detail_rows(account);
    ui.add_space(SP_S);
    let columns = if ui.available_width() >= 300.0 { 2 } else { 1 };
    for row in details.chunks(columns) {
        ui.columns(columns, |cols| {
            for ((label, value), col) in row.iter().zip(cols) {
                col.label(weak(*label));
                col.add(egui::Label::new(value.as_str()).wrap());
            }
        });
        ui.add_space(SP_XS);
    }
    ui.label(weak("Server measurements and codes are shown as supplied; measurement units and code meanings are not verified."));
    ui.label(weak("Avatar selection unavailable."));
    ui.label(weak(format!(
        "Login token field: {}. Upload authorization has not been verified.",
        account.login_token_status.label()
    )));
    ui.label(weak(
        "Remote editing, activity uploads and saved sign-in are unavailable.",
    ));
}

fn account_detail_rows(account: &Account) -> Vec<(&'static str, String)> {
    let mut rows = vec![
        (
            "Account points",
            account
                .points
                .map(points_label)
                .unwrap_or_else(|| "Not returned".into()),
        ),
        ("Avatar identifier", avatar_label(account.avatar.as_deref())),
    ];
    for (label, value) in [
        ("Country", &account.country),
        ("Gender", &account.gender),
        ("Birthday", &account.birthday),
        ("Shoe size (raw)", &account.shoe_size),
        ("Height (raw)", &account.height),
        ("Weight (raw)", &account.weight),
        ("Waistline (raw)", &account.waistline),
        ("Membership type (raw)", &account.membership_type),
        ("Unit type (raw)", &account.unit_type),
        ("Registered (raw)", &account.registered_at),
    ] {
        if let Some(value) = supplied(value.as_deref()) {
            rows.push((label, value.to_owned()));
        }
    }
    rows
}

fn points_label(points: f64) -> String {
    if !points.is_finite() || points < 0.0 {
        "Unavailable".into()
    } else if points >= 1e12 || (points > 0.0 && points < 1e-6) {
        format!("{points:e}")
    } else {
        points.to_string()
    }
}

fn avatar_label(value: Option<&str>) -> String {
    match supplied(value) {
        None => "Not returned".into(),
        Some(id) if id.chars().all(|c| c.is_ascii_digit()) => truncate(id, 80),
        // A reference may be a signed URL or another opaque value. Do not
        // display or fetch the raw reference unless its format is verified.
        Some(_) => "Reference returned (not displayed)".into(),
    }
}

fn capability_detail(action: AccountAction) -> &'static str {
    kat_account::ACCOUNT_CAPABILITIES
        .iter()
        .find(|c| c.action == action)
        .map(|c| match c.status {
            CapabilityStatus::SessionRead => c.detail,
            CapabilityStatus::VerifiedSnapshot => {
                "Only verified snapshot fields are available here."
            }
            CapabilityStatus::MetadataOnly | CapabilityStatus::AuthenticationUnverified => c.detail,
        })
        .unwrap_or("No verified data or access.")
}

fn account_totals(ui: &mut egui::Ui, account: &Account) {
    let history = &account.history;
    ui.label(weak(format!(
        "{} · Server totals are separate from local walks",
        history.date
    )));
    let periods = [
        ("Day", history.today()),
        ("Month", history.month()),
        ("Lifetime", history.lifetime.as_ref()),
    ];
    if ui.available_width() >= 500.0 {
        ui.columns(3, |cols| {
            for ((label, totals), col) in periods.iter().zip(cols) {
                remote_period(col, label, *totals);
            }
        });
    } else {
        for (label, totals) in periods {
            ui.separator();
            remote_period(ui, label, totals);
        }
    }
}

fn remote_period(ui: &mut egui::Ui, title: &str, totals: Option<&Totals>) {
    ui.label(emphasis(title, 14.0));
    let Some(totals) = totals else {
        ui.label(weak("Not returned by service"));
        return;
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(emphasis(number(totals.steps, 0), 24.0));
        ui.label(weak("steps"));
    });
    let values = [
        ("Hours", number(totals.hours, 2)),
        ("Distance (km)", number(totals.distance_km, 2)),
        ("Calories", number(totals.calories, 0)),
    ];
    for (label, value) in values {
        ui.horizontal_wrapped(|ui| {
            ui.label(weak(label));
            ui.label(RichText::new(value).strong());
        });
    }
}

#[cfg(test)]
mod tests {
    macro_rules! account_fixture {
        ($($field:ident: $value:expr,)* ..Default::default()) => {{
            let mut ui = AccountUi::default();
            $(ui.$field = $value;)*
            ui
        }};
    }

    use super::*;

    #[test]
    fn account_only_pages_are_passive_and_header_is_the_only_sign_in_entry() {
        fn collect(shape: &egui::epaint::Shape, labels: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(text) => labels.push(text.galley.text().to_string()),
                egui::epaint::Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect(shape, labels);
                    }
                }
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        set_theme(&ctx);
        let mut account_ui = AccountUi::default();
        for view in 0..7 {
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(980.0, 1500.0),
                    )),
                    ..Default::default()
                },
                |root| {
                    egui::CentralPanel::default().show(root, |ui| match view {
                        0 => account_ui.header_control(ui),
                        1 => account_ui.show_ranking(ui),
                        2 => account_ui.show_achievement_center(ui),
                        3 => account_ui.show_avatar_selector(ui),
                        4 => account_ui.show_points_tasks(ui),
                        5 => {
                            account_ui.show_details(ui);
                        }
                        _ => {
                            account_ui.section = 5;
                            account_ui.show(ui);
                        }
                    });
                },
            );
            let mut labels = Vec::new();
            for clipped in &output.shapes {
                collect(&clipped.shape, &mut labels);
            }
            let labels = labels.join("\n");
            if view == 0 {
                assert_eq!(labels.matches("Sign in to KAT").count(), 1, "{labels}");
            } else {
                assert!(labels.contains("Sign in required"), "{labels}");
                assert!(!labels.contains("Sign in to KAT"), "{labels}");
            }
            for forbidden in [
                "Browse",
                "Import cache",
                "Clear cache",
                "Select image directory",
                "cache file path",
                "Import MedalInfo",
                "Import AvatarInfo",
            ] {
                assert!(!labels.contains(forbidden), "{labels}");
            }
            output.drop_without_applying_deltas();
        }
        assert!(!account_ui.sign_in_open && account_ui.pending.is_none());
        assert!(account_ui.account.is_none());
    }

    #[test]
    fn achievement_reference_and_unavailable_views_fit_without_account_or_network() {
        assert_eq!(
            ui_community::ACHIEVEMENT_GROUPS.map(|(_, entries)| entries.len()),
            [10, 10, 8, 5]
        );
        assert_eq!(
            ui_community::ACHIEVEMENT_GROUPS[1].1.last(),
            Some(&"10M steps")
        );
        assert_eq!(
            ui_community::ACHIEVEMENT_GROUPS[2].1.last(),
            Some(&"5000 h")
        );
        let mut account_ui = account_fixture! {
        section: 3,
        ..Default::default()};
        for width in [360.0_f32, 640.0, 980.0] {
            let ctx = egui::Context::default();
            set_theme(&ctx);
            for view in 0..6 {
                let output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            Vec2::new(width, 650.0),
                        )),
                        ..Default::default()
                    },
                    |root| {
                        egui::CentralPanel::default().show(root, |ui| {
                            egui::ScrollArea::vertical().show(ui, |ui| {
                                let available = ui.available_width();
                                ui.set_min_width(available);
                                match view {
                                    0 => {
                                        assert!(!account_ui.show_achievement_summary(ui));
                                    }
                                    1 => account_ui.show_achievement_center(ui),
                                    2 => account_ui.show(ui),
                                    3 => {
                                        assert!(!account_ui.show_details(ui));
                                    }
                                    4 => account_ui.show_avatar_selector(ui),
                                    _ => account_ui.show_points_tasks(ui),
                                }
                                assert!(ui.min_rect().width() <= available + 2.0);
                            });
                        });
                    },
                );
                output.drop_without_applying_deltas();
            }
        }
        assert!(account_ui.account.is_none() && account_ui.pending.is_none());
    }

    #[test]
    fn points_and_avatar_labels_distinguish_known_missing_and_unverified() {
        let mut account = example_account();
        account.points = Some(12.5);
        account.avatar = Some("7".into());
        let rows = account_detail_rows(&account);
        assert!(rows.contains(&("Account points", "12.5".into())));
        assert!(rows.contains(&("Avatar identifier", "7".into())));
        account.points = None;
        account.avatar = None;
        let rows = account_detail_rows(&account);
        assert!(rows.contains(&("Account points", "Not returned".into())));
        assert!(rows.contains(&("Avatar identifier", "Not returned".into())));
        assert_eq!(points_label(0.0), "0");
        assert_eq!(points_label(f64::NAN), "Unavailable");
        assert_eq!(
            avatar_label(Some("https://example.invalid/image?token=secret")),
            "Reference returned (not displayed)"
        );
    }

    #[test]
    fn refresh_keeps_snapshot_on_failure_cancel_and_requires_new_consent() {
        let mut ui = account_fixture! {
        account: Some(example_account()),
        sign_in_open: true,
        email: Secret::new("fixture".into()),
        password: Secret::new("test-only".into()),
        adapter: Some(EthernetAdapter {
            name: "example".into(),
            mac: "02:00:00:00:00:01".into(),
        }),
        ..Default::default()};
        assert!(ui.take_login().is_none());
        ui.approved = true;
        let (_, password, _) = ui.take_login().unwrap();
        assert_eq!(password.as_str(), "test-only");
        assert!(ui.password.is_empty() && !ui.approved && ui.adapter.is_none());
        let (tx, rx) = mpsc::channel();
        ui.pending = Some(Pending {
            kind: JobKind::Connect,
            receiver: rx,
            discarded: false,
        });
        tx.send(JobResult::Connect(Err("Fixture failure".into())))
            .ok()
            .unwrap();
        ui.poll();
        assert!(ui.linked() && ui.sign_in_open);
        assert_eq!(ui.error.as_deref(), Some("Fixture failure"));
        assert_eq!(ui.display_name("Local"), "Synthetic test account");
        let (tx, rx) = mpsc::channel();
        ui.pending = Some(Pending {
            kind: JobKind::Connect,
            receiver: rx,
            discarded: false,
        });
        let mut replacement = example_account();
        replacement.name = "Other account".into();
        ui.cancel_sign_in();
        tx.send(JobResult::Connect(Ok(Box::new(replacement.clone()))))
            .ok()
            .unwrap();
        ui.poll();
        assert_eq!(ui.display_name("Local"), "Synthetic test account");
        assert!(!ui.sign_in_open && ui.error.is_none());
        let (tx, rx) = mpsc::channel();
        ui.pending = Some(Pending {
            kind: JobKind::Connect,
            receiver: rx,
            discarded: false,
        });
        ui.sign_in_open = true;
        tx.send(JobResult::Connect(Ok(Box::new(replacement))))
            .ok()
            .unwrap();
        ui.poll();
        assert_eq!(ui.display_name("Local"), "Other account");
        assert!(!ui.sign_in_open);
        ui.disconnect();
        assert_eq!(ui.display_name("Local"), "Local");
    }

    #[test]
    fn account_detail_rows_keep_raw_values_without_duplicate_identity() {
        let mut account = example_account();
        account.height = Some("180".into());
        account.weight = Some(" 90 ".into());
        account.shoe_size = Some(" ".into());
        account.membership_type = Some("2".into());
        let rows = account_detail_rows(&account);
        assert!(rows.contains(&("Height (raw)", "180".into())));
        assert!(rows.contains(&("Weight (raw)", "90".into())));
        assert!(rows.contains(&("Membership type (raw)", "2".into())));
        assert!(!rows.iter().any(|(label, value)| label.contains("name")
            || label.contains("Shoe size")
            || value == &account.name));
    }

    #[test]
    fn cancelled_pending_result_cannot_restore_adapter() {
        let (sender, receiver) = mpsc::channel();
        let mut ui = account_fixture! {
        email: Secret::new("example".into()),
        password: Secret::new("test-only".into()),
        approved: true,
        pending: Some(Pending {
            kind: JobKind::Preview,
            receiver,
            discarded: false,
        }),
        ..Default::default()};
        ui.disconnect();
        assert!(ui.email.is_empty() && ui.password.is_empty());
        assert!(!ui.approved);
        assert!(ui.pending.as_ref().unwrap().discarded);
        sender
            .send(JobResult::Preview(Ok(EthernetAdapter {
                name: "example".into(),
                mac: "02:00:00:00:00:01".into(),
            })))
            .ok()
            .unwrap();
        ui.poll();
        assert!(ui.adapter.is_none() && ui.pending.is_none());
    }

    #[test]
    fn shutdown_revokes_pending_and_connected_sessions_and_joins_worker() {
        let pending = Arc::new(AtomicBool::new(false));
        let worker_cancel = pending.clone();
        let session = kat_account::ReadScope::fixture();
        let mut ui = AccountUi::default();
        let mut account = example_account();
        account.scope = Some(session.clone());
        ui.account = Some(account);
        ui.connecting = Some(pending.clone());
        ui.account_worker = Some(std::thread::spawn(move || {
            while !worker_cancel.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
        }));
        drop(ui);
        assert!(pending.load(Ordering::Acquire) && !session.active());
    }

    #[test]
    fn leaving_profile_discards_the_form() {
        let mut ui = account_fixture! {
        email: Secret::new("fixture".into()),
        password: Secret::new("test-only".into()),
        sign_in_open: true,
        approved: true,
        ..Default::default()};
        let cancelled = Arc::new(AtomicBool::new(false));
        ui.connecting = Some(cancelled.clone());
        ui.leave_profile();
        assert!(cancelled.load(Ordering::Acquire));
        assert!(!ui.sign_in_open && !ui.approved);
        assert!(ui.email.is_empty() && ui.password.is_empty());
    }

    #[test]
    fn credentials_require_explicit_adapter_approval() {
        let mut ui = account_fixture! {
        email: Secret::new("example".into()),
        password: Secret::new("test-only".into()),
        adapter: Some(EthernetAdapter {
            name: "example".into(),
            mac: "02:00:00:00:00:01".into(),
        }),
        ..Default::default()};
        assert!(ui.take_login().is_none());
        assert!(ui.pending.is_none());
        assert_eq!(ui.password.as_str(), "test-only");
        assert!(ui.adapter.is_some());
        ui.approved = true;
        let (email, password, approved) = ui.take_login().unwrap();
        assert_eq!(email.as_str(), "example");
        assert_eq!(password.as_str(), "test-only");
        assert_eq!(approved.mac, "02:00:00:00:00:01");
        assert!(ui.email.is_empty() && ui.password.is_empty());
        assert!(ui.adapter.is_none() && !ui.approved);
        assert!(ui.pending.is_none());
    }

    #[test]
    fn numeric_unknowns_are_not_reported_as_zero() {
        assert_eq!(number(f64::NAN, 0), "Unavailable");
        assert_eq!(number(-1.0, 2), "Unavailable");
        assert_eq!(number(0.0, 0), "0");
        assert_eq!(number(1.25, 2), "1.25");
    }

    fn example_account() -> Account {
        Account {
            name: "Synthetic test account".into(),
            login_token_status: kat_account::LoginTokenStatus::NotObserved,
            avatar: None,
            points: Some(120.0),
            scope: None,
            initial_history_error: None,
            history: kat_account::History {
                date: "2026-12-12".into(),
                days: [(
                    "2026-12-12".into(),
                    Totals {
                        steps: 100.,
                        hours: 0.5,
                        distance_km: 0.1,
                        calories: 20.,
                    },
                )]
                .into(),
                ..Default::default()
            },
            country: Some("test".into()),
            gender: None,
            birthday: None,
            shoe_size: None,
            height: None,
            weight: None,
            waistline: None,
            membership_type: None,
            unit_type: None,
            registered_at: None,
        }
    }

    #[test]
    fn unified_identity_and_local_history_survive_link_and_disconnect() {
        let directory =
            std::env::temp_dir().join(format!("katwalk-profile-identity-{}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        let mut local = activity::Activity::load(directory.clone());
        local
            .save_profile(activity::Profile {
                name: "Offline walker".into(),
                height_cm: "180".into(),
                weight_kg: "90".into(),
                step_cm: "75".into(),
                goal_minutes: "30".into(),
            })
            .unwrap();
        local.sessions.push(activity::Session {
            start: 100,
            end: 160,
            day: "2026-12-12".into(),
            game: "Walk".into(),
            seconds: 60.0,
            steps: 85.0,
            distance_km: Some(0.06375),
            calories_kcal: Some(2.5),
            method: activity::FitnessMethod::LegacyCadence,
        });
        let mut ui = AccountUi::default();
        assert_eq!(ui.display_name(&local.profile.name), "Offline walker");
        let saved = std::fs::read(directory.join("fitness_profile.tsv")).unwrap();
        let (sender, receiver) = mpsc::channel();
        ui.pending = Some(Pending {
            kind: JobKind::Connect,
            receiver,
            discarded: false,
        });
        sender
            .send(JobResult::Connect(Ok(Box::new(example_account()))))
            .ok()
            .unwrap();
        ui.poll();
        assert!(ui.linked());
        assert_eq!(
            ui.display_name(&local.profile.name),
            "Synthetic test account"
        );
        assert_eq!(
            std::fs::read(directory.join("fitness_profile.tsv")).unwrap(),
            saved
        );
        let mut draft = local.profile.clone();
        draft.name = "Uncommitted offline edit".into();
        draft.goal_minutes = "40".into();
        local
            .save_profile(ui.local_profile_to_save(&local.profile, &draft))
            .unwrap();
        assert_eq!(local.profile.name, "Offline walker");
        assert_eq!(local.profile.goal_minutes, "40");
        assert_eq!(local.profile.step_cm, "75");
        assert_eq!(activity::Totals::from(local.sessions.iter()).steps, 85.0);
        assert_eq!(
            ui.account.as_ref().unwrap().history.today().unwrap().steps,
            100.0
        );
        ui.disconnect();
        assert!(!ui.linked());
        assert_eq!(ui.display_name(&local.profile.name), "Offline walker");
        assert_eq!(activity::Totals::from(local.sessions.iter()).steps, 85.0);
        assert_eq!(local.profile.goal_minutes, "40");
        assert_eq!(
            ui.local_profile_to_save(&local.profile, &draft).name,
            "Uncommitted offline edit"
        );
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn account_preview_and_snapshot_fit_narrow_profile_without_io() {
        let adapter = EthernetAdapter {
            name: "example".into(),
            mac: "02:00:00:00:00:01".into(),
        };
        let account = example_account();
        for mut account_ui in [
            AccountUi::default(),
            account_fixture! {
            adapter: Some(adapter),
            sign_in_open: true,
            ..Default::default()},
            account_fixture! {
            account: Some(account),
            ..Default::default()},
        ] {
            for width in [360.0_f32, 640.0] {
                let ctx = egui::Context::default();
                set_theme(&ctx);
                let output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            Vec2::new(width, 650.0),
                        )),
                        ..Default::default()
                    },
                    |root| {
                        egui::CentralPanel::default().show(root, |ui| {
                            egui::ScrollArea::vertical().show(ui, |ui| {
                                let available = ui.available_width();
                                ui.set_min_width(available);
                                ui.horizontal_wrapped(|ui| account_ui.header_control(ui));
                                account_ui.show_account(ui);
                                account_ui.show_details(ui);
                                account_ui.show_totals(ui);
                                assert!(ui.min_rect().width() <= available + 2.0);
                            });
                        });
                    },
                );
                output.drop_without_applying_deltas();
                assert!(account_ui.pending.is_none());
            }
        }
    }
}
