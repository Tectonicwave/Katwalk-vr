//! Calibration workflow presentation; capture and fit live in calibration.rs.

use super::*;
use crate::calibration::{self, Capture, Fit, Phase, STAGES};
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::Mutex;

pub(super) struct CalibrationUi {
    pub capture: Arc<Mutex<Capture>>,
    preparation: u64,
    target: Option<Target>,
    announced: Option<Phase>,
    countdown: Option<u8>,
    tone_error: Option<Receiver<Result<(), String>>>,
    voice: bool,
    voice_error: Option<Receiver<Result<(), String>>>,
    warning: Option<String>,
    result: Option<Fit>,
    review: Option<Target>,
    error: Option<String>,
    undo: Option<UndoSnapshot>,
}

struct UndoSnapshot {
    previous: Store,
    applied: Store,
    saved_bytes: Vec<u8>,
}

struct Target {
    baseline: Store,
    baseline_file: Option<Vec<u8>>,
    game: Option<String>,
    label: String,
}

fn settings_bytes() -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::read(Store::path()) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

const COUNTDOWN_SECONDS: f64 = 3.0;

fn countdown_second(left: f64) -> Option<u8> {
    if left > 0.0 && left <= COUNTDOWN_SECONDS {
        Some(left.ceil() as u8)
    } else {
        None
    }
}

fn cue_pcm(transition: bool) -> Vec<u8> {
    let rate = 48_000usize;
    let count = if transition {
        rate * 22 / 100
    } else {
        rate * 12 / 100
    };
    let frequency = if transition { 1100.0 } else { 660.0 };
    let fade = rate / 100;
    let mut bytes = Vec::with_capacity(count * 2);

    for i in 0..count {
        let envelope = (i.min(count - 1 - i) as f64 / fade as f64).min(1.0);
        let value = (0.35
            * i16::MAX as f64
            * envelope
            * (std::f64::consts::TAU * frequency * i as f64 / rate as f64).sin())
            as i16;
        bytes.extend_from_slice(&value.to_le_bytes());
    }

    bytes
}

#[derive(Clone, Copy)]
enum VoiceCue {
    Prepare,
    Stage(usize),
    Done,
    Applied,
    Test,
}

impl VoiceCue {
    fn pcm(self) -> &'static [u8] {
        const STAGE_AUDIO: [&[u8]; calibration::STAGE_COUNT] = [
            include_bytes!("../assets/voice/still.pcm"),
            include_bytes!("../assets/voice/fine.pcm"),
            include_bytes!("../assets/voice/walk.pcm"),
            include_bytes!("../assets/voice/turn.pcm"),
            include_bytes!("../assets/voice/brisk.pcm"),
            include_bytes!("../assets/voice/run.pcm"),
            include_bytes!("../assets/voice/stop.pcm"),
            include_bytes!("../assets/voice/shuffle.pcm"),
            include_bytes!("../assets/voice/diagonal.pcm"),
            include_bytes!("../assets/voice/circle.pcm"),
            include_bytes!("../assets/voice/reverse.pcm"),
            include_bytes!("../assets/voice/sprint.pcm"),
        ];
        match self {
            Self::Prepare => include_bytes!("../assets/voice/prepare.pcm"),
            Self::Stage(i) => STAGE_AUDIO[i],
            Self::Done => include_bytes!("../assets/voice/done.pcm"),
            Self::Applied => include_bytes!("../assets/voice/applied.pcm"),
            Self::Test => include_bytes!("../assets/voice/test.pcm"),
        }
    }
}

fn play_cue(transition: bool) -> Result<(), String> {
    play_pcm(&cue_pcm(transition), 48000, "Countdown audio")
}

fn play_pcm(pcm: &[u8], rate: u32, label: &str) -> Result<(), String> {
    let mut child = Command::new("pw-play")
        .args([
            "--raw",
            "--rate",
            &rate.to_string(),
            "--channels",
            "1",
            "--format",
            "s16",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{label} unavailable: {e}"))?;
    let written = child
        .stdin
        .take()
        .ok_or_else(|| format!("{label} pipe unavailable"))
        .and_then(|mut input| input.write_all(pcm).map_err(|e| e.to_string()));
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    written?;
    if !output.status.success() {
        return Err(format!(
            "{label} unavailable: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }

    Ok(())
}

fn poll_audio_result(
    receiver: &mut Option<Receiver<Result<(), String>>>,
    warning: &mut Option<String>,
) {
    if let Some(rx) = receiver {
        match rx.try_recv() {
            Ok(Err(error)) => {
                *warning = Some(error);
                *receiver = None;
            }
            Ok(Ok(())) | Err(TryRecvError::Disconnected) => *receiver = None,
            Err(TryRecvError::Empty) => {}
        }
    }
}

impl CalibrationUi {
    pub fn new(capture: Arc<Mutex<Capture>>) -> Self {
        Self {
            capture,
            preparation: 20,
            target: None,
            announced: None,
            countdown: None,
            tone_error: None,
            voice: true,
            voice_error: None,
            warning: None,
            result: None,
            review: None,
            error: None,
            undo: None,
        }
    }

    pub fn active(&self) -> bool {
        self.target.is_some()
    }

    fn speak(&mut self, cue: VoiceCue) {
        if !self.voice {
            return;
        }

        let (tx, rx) = mpsc::channel();
        self.voice_error = Some(rx);
        std::thread::spawn(move || {
            let result = play_cue(true).and_then(|_| play_pcm(cue.pcm(), 24000, "Voice prompt"));
            let _ = tx.send(result);
        });
    }

    // Short audible countdown and a distinct higher-pitched stage-change tone.
    // Use the desktop's existing PipeWire output; do not change its volume.
    fn tone(&mut self, transition: bool) {
        if !self.voice {
            return;
        }

        let (tx, rx) = mpsc::channel();
        self.tone_error = Some(rx);
        std::thread::spawn(move || {
            let result = play_cue(transition);
            let _ = tx.send(result);
        });
    }

    fn begin(&mut self, store: &Store, game: Option<String>, label: String) {
        self.error = None;
        self.result = None;
        self.review = None;
        self.warning = None;
        self.announced = None;
        self.countdown = None;
        let baseline_file = match settings_bytes() {
            Ok(bytes) => bytes,
            Err(e) => {
                self.error = Some(format!("Cannot read current settings: {e}"));

                return;
            }
        };

        match self.capture.lock() {
            Ok(mut c) => {
                c.begin(self.preparation);
                self.target = Some(Target {
                    baseline: store.clone(),
                    baseline_file,
                    game,
                    label,
                });
                self.undo = None;
            }
            Err(_) => self.error = Some("Sensor capture is unavailable. Restart the app.".into()),
        }
    }

    fn cancel(&mut self) {
        let run = self.capture.lock().ok().and_then(|mut c| c.run.take());
        let target = self.target.take();
        self.announced = None;
        self.countdown = None;
        self.error = Some("Calibration cancelled. Settings unchanged.".into());

        if let (Some(mut run), Some(target)) = (run, target) {
            run.mark_cancelled();
            let base = target.baseline.effective(target.game.as_deref());

            match run.save(&base) {
                Ok(path) => eprintln!("Cancelled calibration capture saved: {}", path.display()),
                Err(e) => self.warning = Some(format!("Could not save cancelled recording: {e}")),
            }
        }
    }

    fn progress(&self) -> Option<(Phase, f64, f32, usize)> {
        let capture = self.capture.lock().ok()?;
        let run = capture.run.as_ref()?;
        let elapsed = run.start.elapsed();
        let (phase, left) = run.phase(elapsed);

        Some((
            phase,
            left,
            (elapsed.as_secs_f32() / (run.preparation + calibration::guided_duration()) as f32)
                .clamp(0.0, 1.0),
            run.samples.len(),
        ))
    }

    pub fn tick(&mut self, store: &Arc<RwLock<Store>>) {
        poll_audio_result(&mut self.voice_error, &mut self.warning);
        poll_audio_result(&mut self.tone_error, &mut self.warning);

        let Some((phase, left, _, _)) = self.progress() else {
            return;
        };
        if self.announced != Some(phase) {
            self.announced = Some(phase);
            self.countdown = None;

            match phase {
                Phase::Prepare => self.speak(VoiceCue::Prepare),
                Phase::Measure(i) => self.speak(VoiceCue::Stage(i)),
                Phase::Done => {} // announce the result after fitting; no overlapping speech
            }
        }
        if phase != Phase::Done {
            if let Some(second) = countdown_second(left)
                && self.countdown != Some(second)
            {
                self.countdown = Some(second);
                self.tone(false);
            }

            return;
        }
        self.finish_capture(store);
    }

    fn finish_capture(&mut self, store: &Arc<RwLock<Store>>) {
        let Some(target) = self.target.take() else {
            return;
        };

        let run = self.capture.lock().ok().and_then(|mut c| c.run.take());

        let Some(run) = run else {
            self.error = Some("Capture was interrupted. Settings unchanged.".into());

            return;
        };

        let base = target.baseline.effective(target.game.as_deref());

        match run.save(&base) {
            Ok(path) => eprintln!("Calibration capture saved: {}", path.display()),
            Err(e) => {
                self.error = Some(format!(
                    "Unable to preserve calibration recording: {e}. Settings unchanged."
                ));

                return;
            }
        }

        let fit = calibration::fit(&run, &base);
        self.apply_fit(store, target, fit);

        if self.error.is_some() {
            self.speak(VoiceCue::Done);
        }
    }

    fn reuse_recording(&mut self, store: &Arc<RwLock<Store>>, game: Option<String>, label: String) {
        self.review = None;
        self.result = None;
        let baseline = match store.read() {
            Ok(s) => s.clone(),
            Err(_) => {
                self.error = Some("Settings lock unavailable.".into());

                return;
            }
        };
        let baseline_file = match settings_bytes() {
            Ok(b) => b,
            Err(e) => {
                self.error = Some(format!("Cannot read settings: {e}"));

                return;
            }
        };
        let base = baseline.effective(game.as_deref());
        let target = Target {
            baseline,
            baseline_file,
            game,
            label,
        };
        self.error = None;
        let fit = calibration::fit_latest(&base);
        self.apply_fit(store, target, fit);
    }

    fn apply_fit(&mut self, store: &Arc<RwLock<Store>>, target: Target, fit: Result<Fit, String>) {
        match fit {
            Err(e) => {
                eprintln!("Calibration rejected: {e}");
                self.error = Some(e);
            }
            Ok(fit) if !fit.recommendations.is_empty() => {
                self.review = Some(target);
                self.result = Some(fit);
                self.error = None;
            }
            Ok(fit) => self.commit_fit(store, target, fit),
        }
    }

    fn commit_fit(&mut self, store: &Arc<RwLock<Store>>, target: Target, fit: Fit) {
        let Ok(mut current) = store.write() else {
            self.error = Some("Settings lock unavailable. Settings unchanged.".into());

            return;
        };

        let mut transaction = match Store::transaction() {
            Ok(transaction) => transaction,
            Err(e) => {
                self.error = Some(format!("Cannot lock settings: {e}. Settings unchanged."));

                return;
            }
        };

        if *current != target.baseline
            || !transaction.load().is_ok_and(|disk| disk == target.baseline)
            || !settings_bytes().is_ok_and(|b| b == target.baseline_file)
        {
            self.error = Some(
                "Settings changed during calibration. Nothing applied; restart calibration.".into(),
            );

            return;
        }
        let mut next = calibration::calibrated_store(&current, target.game.as_deref(), &fit.params);
        if next.effective(target.game.as_deref()) != fit.params {
            self.error = Some(
                "Saved scope would differ from the validated calibration. No settings changed."
                    .into(),
            );
            return;
        }

        next.remember_calibration(target.game.as_deref());
        match transaction.save(&next) {
            Ok(()) => {
                match settings_bytes() {
                    Ok(Some(saved)) => {
                        self.undo = Some(UndoSnapshot {
                            previous: current.clone(),
                            applied: next.clone(),
                            saved_bytes: saved,
                        });
                    }
                    _ => {
                        self.undo = None;
                        self.warning =
                            Some("Settings saved, but undo snapshot could not be read.".into());
                    }
                }

                *current = next;
                self.result = Some(fit);
                self.error = None;
                self.speak(VoiceCue::Applied);
            }
            Err(e) => {
                self.error = Some(format!(
                    "Unable to save calibration: {e}. Settings unchanged."
                ))
            }
        }
    }

    fn restore(&mut self, store: &Arc<RwLock<Store>>, game: Option<&str>) -> std::io::Result<()> {
        let mut current = store
            .write()
            .map_err(|_| std::io::Error::other("Settings busy"))?;
        let mut tx = Store::transaction()?;
        if tx.load()? != *current {
            return Err(std::io::Error::other(
                "Settings changed on disk. Reload before restoring.",
            ));
        }
        let mut next = current.clone();
        next.restore_calibration(game)?;
        tx.save(&next)?;
        *current = next;
        self.review = None;
        self.undo = None;
        self.result = None;
        self.warning = Some("Calibrated movement restored.".to_owned());
        Ok(())
    }

    fn revert(&mut self, store: &Arc<RwLock<Store>>) {
        let Some(snapshot) = &self.undo else {
            return;
        };
        let Ok(mut current) = store.write() else {
            self.error = Some("Settings lock unavailable.".into());

            return;
        };

        let mut transaction = match Store::transaction() {
            Ok(transaction) => transaction,
            Err(e) => {
                self.error = Some(format!("Cannot lock settings: {e}. Settings unchanged."));

                return;
            }
        };

        if *current != snapshot.applied
            || !transaction
                .load()
                .is_ok_and(|disk| disk == snapshot.applied)
            || !settings_bytes().is_ok_and(|b| b.as_ref() == Some(&snapshot.saved_bytes))
        {
            self.error=Some("Settings have changed since calibration. Undo would overwrite those changes; nothing reverted.".into());

            return;
        }
        match transaction.save(&snapshot.previous) {
            Ok(()) => {
                *current = snapshot.previous.clone();
                self.undo = None;
                self.result = None;
                self.review = None;
                self.error = Some("Previous settings restored.".into());
            }
            Err(e) => self.error = Some(format!("Could not restore settings: {e}")),
        }
    }
}

impl KatwalkApp {
    pub(super) fn calibration_card(&mut self, ui: &mut egui::Ui, live: &LiveState) {
        settings_card(ui, |ui| {
            ui.label(emphasis("Automatic calibration", 20.));
            ui.label(weak(
                "Measure your natural pace from small steps to running.",
            ));
            ui.add_space(SP_M);

            if let Some((phase, left, total, samples)) = self.calibration.progress() {
                self.calibration_progress_card(ui, live, phase, left, total, samples);
            } else {
                self.calibration_setup_card(ui, live);
            }
            if let Some(e) = &self.calibration.error {
                ui.add_space(SP_S);
                ui.label(RichText::new(e).color(warn()));
            }
            if let Some(e) = &self.calibration.warning {
                ui.label(RichText::new(e).color(warn()));
            }
        });
    }

    fn calibration_progress_card(
        &mut self,
        ui: &mut egui::Ui,
        live: &LiveState,
        phase: Phase,
        left: f64,
        total: f32,
        samples: usize,
    ) {
        if let Some(target) = &self.calibration.target {
            ui.label(weak(format!("Calibrating: {}", target.label)));
        }

        let first_stage = calibration::CAPTURE_ORDER[0];
        let (heading, cue, next) = match phase {
            Phase::Prepare => (
                "Get ready",
                "Secure the harness and get into position.",
                Some(STAGES[first_stage].name),
            ),
            Phase::Measure(i) => {
                let next = calibration::CAPTURE_ORDER
                    .iter()
                    .position(|&stage| stage == i)
                    .and_then(|pos| calibration::CAPTURE_ORDER.get(pos + 1))
                    .map(|&stage| STAGES[stage].name);
                (STAGES[i].name, STAGES[i].cue, next)
            }
            Phase::Done => (
                "Analysing",
                "Checking recorded pace separation and validation movements.",
                None,
            ),
        };
        let title = match phase {
            Phase::Measure(i) if left > STAGES[i].seconds as f64 => "SETTLE INTO PACE".to_owned(),
            Phase::Measure(i) => format!(
                "STEP {} OF {}",
                calibration::capture_position(i).unwrap_or(1),
                calibration::CAPTURE_ORDER.len()
            ),
            Phase::Prepare => "PREPARATION".to_owned(),
            Phase::Done => "FINISHING".to_owned(),
        };

        egui::Frame::new()
            .fill(bg_deep())
            .corner_radius(14.0)
            .inner_margin(egui::Margin::same(16))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(title).size(12.0).color(accent()).strong());
                        ui.label(RichText::new(heading).size(29.0).strong());
                        ui.label(RichText::new(cue).size(17.0));

                        if let Some(next) = next {
                            ui.label(weak(format!("Next: {next}")));
                        }
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{:02}s", left.ceil() as u64))
                                .size(44.0)
                                .strong()
                                .color(if left <= COUNTDOWN_SECONDS {
                                    warn()
                                } else {
                                    accent()
                                }),
                        );
                    });
                });
                ui.add_space(SP_M);
                ui.add(
                    egui::ProgressBar::new(total)
                        .fill(accent())
                        .desired_width(ui.available_width())
                        .show_percentage(),
                );
                ui.label(weak(format!(
                    "{samples} valid sensor samples · game movement paused"
                )));
            });
        ui.add_space(SP_S);

        let current_position = match phase {
            Phase::Measure(n) => calibration::capture_position(n).unwrap_or(0),
            _ => 0,
        };
        for (position, &i) in calibration::CAPTURE_ORDER.iter().enumerate() {
            let s = &STAGES[i];
            let (status, color) = match phase {
                Phase::Measure(n) if n == i => ("Current", accent()),
                Phase::Measure(_) if position + 1 < current_position => ("Done", good()),
                Phase::Measure(_) if current_position == 0 => ("Upcoming", muted()),
                Phase::Done => ("Done", good()),
                _ => ("Upcoming", muted()),
            };

            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{:02}", position + 1)).color(color));
                ui.label(s.name);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!(
                            "{status} · {}s",
                            calibration::guided_stage_seconds(i)
                        ))
                        .size(12.0)
                        .color(color),
                    );
                });
            });
        }

        ui.add_space(SP_M);

        if pill_button(ui, "Cancel calibration", false, false).clicked() {
            self.calibration.cancel();
        }
        if !live.connected {
            ui.label(
                RichText::new(
                    "Receiver offline. Missing samples will prevent settings from being applied.",
                )
                .color(warn()),
            );
        }
    }

    fn calibration_setup_card(&mut self, ui: &mut egui::Ui, live: &LiveState) {
        let scope = self
            .settings_game
            .as_ref()
            .map(|id| self.game_name(id))
            .unwrap_or_else(|| {
                format!("Shared profile: {}", self.with_store(|s| s.active.clone()))
            });
        ui.label(weak(format!(
            "Applies to {scope}. Other profiles and game overrides stay unchanged."
        )));
        ui.add_space(SP_S);
        ui.horizontal_wrapped(|ui| {
            ui.label("Time to strap in");
            ui.add(
                egui::DragValue::new(&mut self.calibration.preparation)
                    .range(5..=120)
                    .suffix(" sec"),
            );
            ui.checkbox(&mut self.calibration.voice, "Voice and countdown sounds");

            if ui
                .add_enabled(self.calibration.voice, egui::Button::new("Test sound"))
                .clicked()
            {
                self.calibration.speak(VoiceCue::Test);
            }
        });
        ui.add_space(SP_S);
        ui.label(RichText::new("Movement sequence").size(16.0).strong());
        for (index, &id) in calibration::CAPTURE_ORDER.iter().enumerate() {
            let stage = &STAGES[id];
            ui.horizontal(|ui| {
                ui.label(weak(format!("{:02}", index + 1)));
                ui.label(emphasis(stage.name, 14.));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(weak(format!("{} s", calibration::guided_stage_seconds(id))));
                });
            });
        }
        ui.add_space(SP_S);
        ui.label(weak("Listen for three countdown beeps and the stage-change cue. Speed walk and Run start with two seconds to settle into pace. Keep each pace steady through the countdown."));
        ui.label(weak("A clean fit applies variable pace and turns cruise off. If fine-tuning is recommended, review the proposed changes before applying them."));
        ui.add_space(SP_M);
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(
                live.connected && live.left_ready && live.right_ready,
                |ui| {
                    if pill_button(ui, "Start calibration", true, false).clicked() {
                        let baseline = self.with_store(Clone::clone);
                        self.calibration.begin(
                            &baseline,
                            self.settings_game.clone(),
                            scope.clone(),
                        );
                    }
                },
            );
            ui.label(weak(format!(
                "{}s movement test",
                calibration::guided_duration()
            )));

            if pill_button(ui, "Apply saved recording", false, true).clicked() {
                self.calibration.reuse_recording(
                    &self.store,
                    self.settings_game.clone(),
                    scope.clone(),
                );
            }
        });

        ui.horizontal_wrapped(|ui| {
            for (name, ready) in [
                ("Direction", live.connected),
                ("Left shoe", live.left_ready),
                ("Right shoe", live.right_ready),
            ] {
                state_badge(
                    ui,
                    &format!("{name} · {}", if ready { "Ready" } else { "Waiting" }),
                    if ready { good() } else { warn() },
                );
            }
        });
        if !(live.connected && live.left_ready && live.right_ready) {
            ui.label(RichText::new("Wake all three sensors before starting.").color(warn()));
        }
        if let Some(fit) = &self.calibration.result {
            Self::calibration_result_card(ui, fit, self.calibration.review.is_some());
        }
        if let Some(target) = &self.calibration.review {
            ui.label(weak(format!(
                "Review for {}. Current settings are unchanged.",
                target.label
            )));
            if pill_button(ui, "Apply starting profile", true, false).clicked() {
                if let (Some(target), Some(fit)) = (
                    self.calibration.review.take(),
                    self.calibration.result.take(),
                ) {
                    self.calibration.commit_fit(&self.store, target, fit);
                }
            } else if pill_button(ui, "Keep current settings", false, false).clicked() {
                self.calibration.review = None;
                self.calibration.result = None;
            }
        } else if self.with_store(|s| {
            s.calibrated_baseline(self.settings_game.as_deref())
                .is_some_and(|saved| {
                    !saved.movement_equivalent(&s.effective(self.settings_game.as_deref()))
                })
        }) && pill_button(ui, "Reset movement to calibrated baseline", false, true)
            .clicked()
        {
            self.calibration.error = self
                .calibration
                .restore(&self.store, self.settings_game.as_deref())
                .err()
                .map(|e| e.to_string());
        }
        if self.calibration.undo.is_some()
            && pill_button(ui, "Undo calibration", false, true).clicked()
        {
            self.calibration.revert(&self.store);
        }
    }

    fn calibration_result_card(ui: &mut egui::Ui, fit: &Fit, preview: bool) {
        ui.add_space(SP_L);
        ui.label(
            RichText::new(if preview {
                "Starting profile ready for review"
            } else {
                "Calibration applied"
            })
            .size(19.0)
            .strong()
            .color(good()),
        );
        for note in &fit.recommendations {
            ui.label(RichText::new(note).color(warn()));
        }
        ui.label(weak(format!("{} valid samples · {:.0}° turning range · {:.0}% max deviation from suggested pace targets",fit.samples,fit.turning_degrees,fit.validation_error*100.0)));

        for i in calibration::MOVEMENT_STAGES {
            if !fit.levels[i].is_finite() {
                continue;
            }
            ui.horizontal(|ui| {
                ui.label(STAGES[i].name);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!(
                            "{:.0}% → {:.0}%",
                            fit.before_levels[i] * 100.0,
                            fit.levels[i] * 100.0
                        ))
                        .strong()
                        .color(accent()),
                    );
                });
            });

            ui.add(
                egui::ProgressBar::new(fit.levels[i] as f32)
                    .fill(accent())
                    .desired_width(ui.available_width()),
            );
        }

        ui.label(weak(format!("Held-out replay: {:.0}% sprint while walking · {:.0}% sprint while running · {:.0} ms stop response · {:.0}% confidence",fit.sprint_walk_fraction*100.0,fit.sprint_run_fraction*100.0,fit.stop_response_seconds*1000.0,fit.confidence*100.0)));
        ui.label(weak(format!("Validation movements: direction {:.2} → {:.2}°, moving frames {:.0}% → {:.0}%, sprint onset {:.0}%",fit.validation_direction_before,fit.validation_direction_after,fit.validation_moving_before*100.0,fit.validation_moving_after*100.0,fit.sprint_onset_fraction*100.0)));
        ui.label(weak("Confidence summarizes held-out pace, direction, responsiveness and sprint separation. It is a quality score. Idle, stop and false-sprint checks must pass."));
        ui.label(weak("Travel measures joystick output. Manual movement edits can disable learned sprint detection. Reset movement to restore the accepted fit."));
        ui.add_space(SP_S);
        ui.label(weak(format!(
            "Deadzone {:.0} counts · response {:.2} · speed scale {:.2} · sprint {:.2}",
            fit.params.deadzone,
            fit.params.accuracy,
            fit.params.speed_scale,
            fit.params.sprint_threshold
        )));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_voice_prompts_fit_stage_timing() {
        let stages = calibration::CAPTURE_ORDER.map(VoiceCue::Stage);
        for (i, cue) in stages.iter().enumerate() {
            assert!(
                stages[..i].iter().all(|prior| prior.pcm() != cue.pcm()),
                "each guided movement needs a distinct spoken instruction"
            );
        }
        for cue in stages.into_iter().chain([
            VoiceCue::Prepare,
            VoiceCue::Done,
            VoiceCue::Applied,
            VoiceCue::Test,
        ]) {
            let pcm = cue.pcm();

            assert!(pcm.len() > 24000 && pcm.len() < 96000 && pcm.len() % 2 == 0);
            assert!(
                pcm.as_chunks::<2>()
                    .0
                    .iter()
                    .any(|v| i16::from_le_bytes([v[0], v[1]]).unsigned_abs() > 1000)
            );
        }
    }

    #[test]
    fn countdown_boundaries() {
        assert_eq!(countdown_second(3.01), None);
        assert_eq!(countdown_second(3.0), Some(3));
        assert_eq!(countdown_second(1.99), Some(2));
        assert_eq!(countdown_second(0.01), Some(1));
        assert_eq!(countdown_second(0.0), None);
    }

    #[test]
    fn countdown_pcm_has_fades_and_transition_duration() {
        for change in [false, true] {
            let bytes = cue_pcm(change);

            assert_eq!(&bytes[..2], &[0, 0]);
            assert_eq!(&bytes[bytes.len() - 2..], &[0, 0]);
            assert!(bytes.iter().any(|&b| b != 0));
        }

        assert!(cue_pcm(true).len() > cue_pcm(false).len());
    }
}
