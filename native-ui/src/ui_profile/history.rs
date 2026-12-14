//! In-memory, account-scoped KAT history. A step difference is never a write receipt.
use super::kat_account::{Account, History, ReadScope, Totals};
use super::*;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_secs(300);
const PAGE_SIZE: usize = 12;

#[derive(Default)]
pub(super) struct HistoryView {
    job: Option<Receiver<Result<History, String>>>,
    scope: Option<ReadScope>,
    worker: Option<std::thread::JoinHandle<()>>,
    error: Option<String>,
    automatic: bool,
    baseline: Option<(f64, Instant)>,
    group: usize,
    metric: usize,
    page: usize,
}

impl HistoryView {
    pub(super) fn initial_failure(&mut self, error: Option<String>) {
        self.error = error;
        self.automatic = false;
    }

    pub(super) fn busy(&self) -> bool {
        self.job.is_some()
    }

    // Used on account changes, expiry and orderly application shutdown.
    // Revoke before joining so an in-flight curl is interrupted.
    pub(super) fn stop(&mut self) {
        if let Some(scope) = self.scope.take() {
            scope.revoke();
        }
        self.job = None;
        self.automatic = false;
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            self.error = Some("History worker stopped unexpectedly.".into());
        }
    }

    pub(super) fn poll(&mut self, account: &mut Account) {
        let active = account.scope.as_ref().is_some_and(|s| s.active());
        let same_session = account
            .scope
            .as_ref()
            .zip(self.scope.as_ref())
            .is_some_and(|(current, running)| current.same_session(running));
        if !active {
            account.scope = None;
            self.stop();
            return;
        }
        if self.busy() && !same_session {
            self.stop();
            self.error = Some("Discarded a history result from a different session.".into());
            return;
        }
        let Some(job) = self.job.as_ref() else { return };
        let result = match job.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("The history request stopped.".into()),
        };
        self.job = None;
        self.scope = None;
        let result = if self
            .worker
            .take()
            .is_some_and(|worker| worker.join().is_err())
        {
            Err("History worker stopped unexpectedly.".into())
        } else {
            result
        };
        // A response queued immediately before revocation must not be published.
        if !account.scope.as_ref().is_some_and(|s| s.active()) {
            account.scope = None;
            self.automatic = false;
            return;
        }
        match result {
            Ok(history) => {
                if self.baseline.is_none() {
                    self.set_baseline(&account.history);
                }
                account.history = history;
                self.error = None;
            }
            Err(e) => {
                self.error = Some(e);
                self.automatic = false;
            }
        }
    }

    fn due(&self, account: &Account, available: bool) -> bool {
        available
            && self.automatic
            && !self.busy()
            && account.scope.as_ref().is_some_and(|s| s.active())
            && account
                .history
                .received
                .is_none_or(|at| at.elapsed() >= REFRESH)
    }

    pub(super) fn tick(&mut self, account: &Account, available: bool) {
        if self.due(account, available) {
            self.refresh(account);
        }
    }

    fn refresh(&mut self, account: &Account) {
        let Some(scope) = account.scope.as_ref().filter(|s| s.active()).cloned() else {
            return;
        };
        if self.busy() {
            return;
        }
        let (sender, rx) = mpsc::channel();
        let request_scope = scope.clone();
        self.error = None;
        match std::thread::Builder::new()
            .name("kat-history".into())
            .spawn(move || {
                let _ = sender.send(request_scope.refresh());
            }) {
            Ok(worker) => {
                self.job = Some(rx);
                self.scope = Some(scope);
                self.worker = Some(worker);
            }
            Err(_) => {
                self.automatic = false;
                self.error = Some("Could not start the history request.".into());
            }
        }
    }

    fn set_baseline(&mut self, history: &History) {
        self.baseline = history
            .lifetime
            .zip(history.received)
            .map(|(total, time)| (total.steps, time));
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        account: &Account,
        local: &crate::session::api::ActivityView,
        available: bool,
    ) {
        let history = &account.history;
        if self.baseline.is_none() {
            self.set_baseline(history);
        }
        let active = account.scope.as_ref().is_some_and(|s| s.active());
        let busy = self.job.is_some();
        let can_refresh = available && active && !busy;
        let mut request = false;
        ui.horizontal_wrapped(|ui| {
            ui.label(emphasis("Server history", 19.));
            ui.label(weak(format!("Last read {}", age(history.received))));
            if busy {
                ui.spinner();
                ui.label(weak("Refreshing…"));
            }
            request = ui
                .add_enabled_ui(can_refresh, |ui| pill_button(ui, "Refresh now", true, true))
                .inner
                .clicked();
            ui.add_enabled(
                can_refresh || self.automatic,
                egui::Checkbox::new(&mut self.automatic, "Auto-refresh every 5 min"),
            );
        });
        if !active {
            ui.label(
                RichText::new(
                    "Sign in again to refresh. The last successful read is still visible.",
                )
                .color(warn()),
            );
        } else if let Some(error) = self.error.as_ref() {
            ui.label(
                RichText::new(format!(
                    "{error} {} Automatic refresh is off.",
                    if history.received.is_some() {
                        "Previous totals kept."
                    } else {
                        "No server totals loaded."
                    }
                ))
                .color(warn()),
            );
        }
        if can_refresh && request {
            self.refresh(account);
        }
        ui.label(weak(
            "Optional automatic reads continue while the app is open and this session is active.",
        ));
        ui.add_space(SP_S);
        settings_card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(emphasis("Lifetime steps", 16.));
                ui.label(weak(format!(
                    "Baseline from {}",
                    age(self.baseline.map(|(_, at)| at))
                )));
                if ui
                    .add_enabled_ui(
                        !busy && self.error.is_none() && history.lifetime.is_some(),
                        |ui| pill_button(ui, "Use current as baseline", false, true),
                    )
                    .inner
                    .clicked()
                {
                    self.set_baseline(history);
                }
            });
            ui.add_space(SP_S);
            let before = self.baseline.map(|(v, _)| v);
            let after = history.lifetime.map(|t| t.steps);
            let delta = after.zip(before).map(|(a, b)| a - b);
            ui.columns(3, |cols| {
                for (ui, (label, value)) in cols.iter_mut().zip([
                    ("Baseline", before.map(|v| format!("{v:.0}"))),
                    ("Latest", after.map(|v| format!("{v:.0}"))),
                    (
                        "Change",
                        delta.map(|v| {
                            if v == 0. {
                                "0".into()
                            } else {
                                format!("{v:+.0}")
                            }
                        }),
                    ),
                ]) {
                    ui.label(weak(label));
                    ui.label(emphasis(value.unwrap_or_else(|| "—".into()), 22.));
                }
            });
            ui.add_space(SP_S);
            ui.label(weak("Changes may include other devices or delayed updates. KAT does not identify individual walks in these totals."));
        });
        ui.add_space(SP_M);
        ui.horizontal_wrapped(|ui| {
            if segmented(ui, "history_group", &["Days", "Months"], &mut self.group) {
                self.page = 0;
            }
            ui.add_space(SP_M);
            segmented(
                ui,
                "history_metric",
                &["Steps", "Active time", "Distance", "Calories"],
                &mut self.metric,
            );
        });
        ui.add_space(SP_S);
        ui.label(weak(
            "Local walks stay on this computer. A dash means no value was returned.",
        ));
        settings_card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(emphasis("Walk upload", 16.));
                state_badge(ui, "Not enabled", muted());
            });
            ui.label(weak("No verified upload contract or validated Gateway-equivalent step source. Local records are not queued or sent."));
            if local.error.is_none() {
                let (optical, legacy) = local.sessions.iter().fold(
                    (0usize, 0usize),
                    |(optical, legacy), row| match row.method {
                        activity::FitnessMethod::ObservedShoeEvents(_) => (optical + 1, legacy),
                        _ => (optical, legacy + 1),
                    },
                );
                ui.label(weak(format!("{optical} optical-event records · {legacy} older estimate records · 0 verified for upload")));
            }
        });
        if local.error.is_some() {
            ui.label(
                RichText::new("Local history is incomplete. Local estimates are hidden.")
                    .color(warn()),
            );
        }
        let remote = if self.group == 0 {
            &history.days
        } else {
            &history.months
        };
        let rows = compare(remote, local, self.group == 1, self.metric);
        let last = rows.len().saturating_sub(1) / PAGE_SIZE;
        self.page = self.page.min(last);
        if rows.is_empty() {
            ui.label(weak("No records for this period."));
            return;
        }
        ui.add_space(SP_S);
        settings_card(ui, |ui| {
            ui.columns(3, |cols| {
                for (ui, title) in cols
                    .iter_mut()
                    .zip(["Period", "KAT server", "Local estimate"])
                {
                    ui.label(weak(title));
                }
            });
            for (date, (server, local)) in rows
                .iter()
                .rev()
                .skip(self.page * PAGE_SIZE)
                .take(PAGE_SIZE)
            {
                ui.separator();
                ui.columns(3, |cols| {
                    cols[0].label(date);
                    cols[1].label(
                        RichText::new(metric_label(*server, self.metric))
                            .color(accent())
                            .strong(),
                    );
                    cols[2].label(metric_label(*local, self.metric));
                });
            }
            if last > 0 {
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(self.page > 0, egui::Button::new("Newer"))
                        .clicked()
                    {
                        self.page -= 1;
                    }
                    ui.label(weak(format!("{} / {}", self.page + 1, last + 1)));
                    if ui
                        .add_enabled(self.page < last, egui::Button::new("Older"))
                        .clicked()
                    {
                        self.page += 1;
                    }
                });
            }
        });
    }
}

fn age(at: Option<Instant>) -> String {
    let Some(at) = at else {
        return "unavailable".into();
    };
    match at.elapsed().as_secs() {
        0..=4 => "just now".into(),
        n @ 5..=59 => format!("{n}s ago"),
        n @ 60..=3599 => format!("{} min ago", n / 60),
        n => format!("{} h ago", n / 3600),
    }
}

fn metric_label(value: Option<f64>, metric: usize) -> String {
    let Some(value) = value.filter(|v| v.is_finite() && *v >= 0.) else {
        return "—".into();
    };
    match metric {
        0 => format!("{value:.0}"),
        1 => activity::duration_label(value),
        2 => activity::distance_label(Some(value)),
        _ => activity::calories_label(Some(value)),
    }
}

type Rows = BTreeMap<String, (Option<f64>, Option<f64>)>;
fn compare(
    remote: &BTreeMap<String, Totals>,
    local: &crate::session::api::ActivityView,
    monthly: bool,
    metric: usize,
) -> Rows {
    let mut rows = Rows::new();
    for (date, t) in remote {
        let n = match metric {
            0 => t.steps,
            1 => t.hours * 3600.,
            2 => t.distance_km,
            _ => t.calories,
        };
        rows.insert(date.clone(), (Some(n), None));
    }
    if local.error.is_none() {
        // Preserve unknown historical values. A partial sum would look like a complete period.
        let mut totals = BTreeMap::new();
        for s in &local.sessions {
            let Some(date) = s.day.get(..if monthly { 7 } else { 10 }) else {
                continue;
            };
            let n = match metric {
                0 => Some(s.steps),
                1 => Some(s.seconds),
                2 => s.distance_km,
                _ => s.calories_kcal,
            };
            let sum = totals.entry(date).or_insert(Some(0.));
            *sum = sum.zip(n).map(|(a, b)| a + b);
        }
        for (day, total) in totals {
            rows.entry(day.to_owned()).or_default().1 = total;
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample() -> Account {
        Account {
            name: "Fixture".into(),
            login_token_status: super::super::kat_account::LoginTokenStatus::NotObserved,
            avatar: None,
            points: None,
            initial_history_error: None,
            scope: Some(ReadScope::fixture()),
            history: History {
                date: "2026-12-12".into(),
                lifetime: Some(Totals {
                    steps: 750.,
                    ..Default::default()
                }),
                received: Some(Instant::now()),
                days: [(
                    "2026-12-12".into(),
                    Totals {
                        steps: 110.,
                        hours: 0.25,
                        ..Default::default()
                    },
                )]
                .into(),
                ..Default::default()
            },
            country: None,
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
    fn complete(view: &mut HistoryView, account: &mut Account, result: Result<History, String>) {
        let (tx, rx) = mpsc::channel();
        view.job = Some(rx);
        view.scope = account.scope.clone();
        assert!(tx.send(result).is_ok());
        view.poll(account);
    }
    #[test]
    fn baseline_survives_delayed_changes_and_failed_refresh() {
        let mut account = sample();
        let mut view = HistoryView {
            automatic: true,
            ..Default::default()
        };
        let old = account.history.clone();
        complete(&mut view, &mut account, Ok(old.clone()));
        assert_eq!(view.baseline.unwrap().0, 750.);
        complete(&mut view, &mut account, Err("offline".into()));
        assert!(!view.automatic && view.error.is_some());
        assert_eq!(account.history.lifetime.unwrap().steps, 750.);
        let mut updated = old;
        updated.lifetime.as_mut().unwrap().steps = 900.;
        complete(&mut view, &mut account, Ok(updated));
        assert_eq!(
            account.history.lifetime.unwrap().steps - view.baseline.unwrap().0,
            150.
        );
        assert!(view.error.is_none());
        view.set_baseline(&account.history);
        assert_eq!(view.baseline.unwrap().0, 900.);
    }

    #[test]
    fn refresh_is_opt_in_and_only_due_for_an_active_idle_session() {
        let mut account = sample();
        account.history.received = Some(Instant::now() - REFRESH);
        let mut view = HistoryView::default();
        assert!(!view.due(&account, true));
        view.automatic = true;
        assert!(view.due(&account, true));
        assert!(!view.due(&account, false));
        account.history.received = None;
        assert!(view.due(&account, true));
        view.initial_failure(Some("Initial read failed".into()));
        assert!(!view.due(&account, true));
        view.automatic = true;
        account.history.received = Some(Instant::now());
        assert!(!view.due(&account, true));
        account.history.received = Some(Instant::now() - REFRESH);
        account.scope.as_ref().unwrap().revoke();
        assert!(!view.due(&account, true));
    }

    #[test]
    fn old_session_result_cannot_replace_new_session_and_stop_joins_worker() {
        let mut account = sample();
        let old = account.scope.clone().unwrap();
        let (sender, receiver) = mpsc::channel();
        let mut view = HistoryView {
            job: Some(receiver),
            scope: Some(old.clone()),
            automatic: true,
            ..Default::default()
        };
        let mut wrong = account.history.clone();
        wrong.lifetime.as_mut().unwrap().steps = 999.;
        assert!(sender.send(Ok(wrong)).is_ok());
        let fresh = ReadScope::fixture();
        account.scope = Some(fresh.clone());
        view.poll(&mut account);
        assert_eq!(account.history.lifetime.unwrap().steps, 750.);
        assert!(!old.active() && fresh.active());
        assert!(!view.busy() && !view.automatic);
        assert!(view.error.is_some());
        let running = fresh.clone();
        view.scope = Some(fresh.clone());
        view.worker = Some(std::thread::spawn(move || {
            while running.active() {
                std::thread::yield_now();
            }
        }));
        view.stop();
        assert!(view.worker.is_none() && !fresh.active());
    }

    #[test]
    fn comparisons_keep_unknowns_and_never_merge_sources() {
        let journal =
            crate::session::api::FitnessJournal::new(crate::session::api::Activity::load(
                std::env::temp_dir().join(format!("kat-history-{}", std::process::id())),
            ));
        let mut local = journal.view();
        let account = sample();
        let mut view = HistoryView::default();
        for (day, steps, dist) in [("2026-12-11", 10., None), ("2026-12-12", 50., Some(0.035))] {
            local.sessions.push(activity::Session {
                start: 0,
                end: 60,
                day: day.into(),
                game: "".into(),
                seconds: 50.,
                steps,
                distance_km: dist,
                calories_kcal: None,
                method: activity::FitnessMethod::LegacyCadence,
            });
        }
        let series = compare(&account.history.days, &local, false, 0);
        assert_eq!(series["2026-12-11"], (None, Some(10.)));
        assert_eq!(series["2026-12-12"], (Some(110.), Some(50.)));
        assert_eq!(
            compare(&account.history.days, &local, false, 1)["2026-12-12"],
            (Some(900.), Some(50.))
        );
        assert_eq!(
            compare(&account.history.months, &local, true, 2)["2026-12"],
            (None, None)
        );
        for width in [360., 852., 1100.] {
            let ctx = egui::Context::default();
            set_theme(&ctx);
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(width, 1200.),
                    )),
                    ..Default::default()
                },
                |root| {
                    egui::CentralPanel::default().show(root, |ui| {
                        let available = ui.available_width();
                        view.show(ui, &account, &local, true);
                        assert!(ui.min_rect().width() <= available + 2.);
                    });
                },
            );
            output.drop_without_applying_deltas();
        }
        local.error = Some("fixture".into());
        assert_eq!(
            compare(&account.history.days, &local, false, 0)["2026-12-12"],
            (Some(110.), None)
        );
        journal.shutdown();
    }
}
