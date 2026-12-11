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
        const STAGE_AUDIO: [&[u8]; 7] = [
            include_bytes!("../assets/voice/still.pcm"),
            include_bytes!("../assets/voice/fine.pcm"),
            include_bytes!("../assets/voice/walk.pcm"),
            include_bytes!("../assets/voice/turn.pcm"),
            include_bytes!("../assets/voice/brisk.pcm"),
            include_bytes!("../assets/voice/run.pcm"),
            include_bytes!("../assets/voice/stop.pcm"),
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
        let (phase, left) = calibration::phase_at(elapsed, run.preparation);

        Some((
            phase,
            left,
            (elapsed.as_secs_f32() / (run.preparation + calibration::duration()) as f32)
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
            Ok(fit) => {
                let Ok(mut current) = store.write() else {
                    self.error = Some("Settings lock unavailable. Settings unchanged.".into());

                    return;
                };

                let transaction = match Store::transaction() {
                    Ok(transaction) => transaction,
                    Err(e) => {
                        self.error =
                            Some(format!("Cannot lock settings: {e}. Settings unchanged."));

                        return;
                    }
                };

                if *current != target.baseline
                    || !transaction.load().is_ok_and(|disk| disk == target.baseline)
                    || !settings_bytes().is_ok_and(|b| b == target.baseline_file)
                {
                    self.error=Some("Settings changed during calibration. Nothing applied; restart calibration.".into());

                    return;
                }
                let next =
                    calibration::calibrated_store(&current, target.game.as_deref(), &fit.params);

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
                                self.warning = Some(
                                    "Settings saved, but undo snapshot could not be read.".into(),
                                );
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
        }
    }

    fn revert(&mut self, store: &Arc<RwLock<Store>>) {
        let Some(snapshot) = &self.undo else {
            return;
        };
        let Ok(mut current) = store.write() else {
            self.error = Some("Settings lock unavailable.".into());

            return;
        };

        let transaction = match Store::transaction() {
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
                self.error = Some("Previous settings restored.".into());
            }
            Err(e) => self.error = Some(format!("Could not restore settings: {e}")),
        }
    }
}

impl KatwalkApp {
    pub(super) fn calibration_card(&mut self, ui: &mut egui::Ui, live: &LiveState) {
        settings_card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("AUTO CALIBRATION")
                            .size(11.0)
                            .strong()
                            .color(accent()),
                    );
                    ui.label(
                        RichText::new("Find your natural pace")
                            .size(23.0)
                            .strong()
                            .color(text_main()),
                    );
                    ui.label(weak(
                        "Personalised sensor response, from small steps to running.",
                    ));
                });
            });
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

        let (heading, cue, next) = match phase {
            Phase::Prepare => (
                "Get ready",
                "Secure the harness and get into position.",
                Some(STAGES[0].name),
            ),
            Phase::Measure(i) => (
                STAGES[i].name,
                STAGES[i].cue,
                STAGES.get(i + 1).map(|s| s.name),
            ),
            Phase::Done => (
                "Analysing",
                "Checking recorded pace separation and sensor quality.",
                None,
            ),
        };
        let title = match phase {
            Phase::Measure(i) => format!("STEP {} OF {}", i + 1, STAGES.len()),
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

        for (i, s) in STAGES.iter().enumerate() {
            let (status, color) = match phase {
                Phase::Measure(n) if n == i => ("Current", accent()),
                Phase::Measure(n) if n > i => ("Done", good()),
                Phase::Done => ("Done", good()),
                _ => ("Upcoming", muted()),
            };

            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{:02}", i + 1)).color(color));
                ui.label(s.name);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{status} · {}s", s.seconds))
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
        // Compact, readable stage cards rather than a long wrapped sentence.
        let columns = if ui.available_width() >= 760.0 { 4 } else { 3 };

        for chunk in STAGES.chunks(columns).enumerate() {
            let (row, stages) = chunk;

            ui.columns(columns, |cols| {
                for (j, (col, stage)) in cols.iter_mut().zip(stages).enumerate() {
                    egui::Frame::new()
                        .fill(bg_deep())
                        .corner_radius(9.0)
                        .inner_margin(egui::Margin::same(9))
                        .show(col, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.label(
                                RichText::new(format!(
                                    "{:02}  ·  {}s",
                                    row * columns + j + 1,
                                    stage.seconds
                                ))
                                .size(11.0)
                                .color(accent()),
                            );
                            ui.label(RichText::new(stage.name).size(13.0).strong());
                        });
                }
            });
            ui.add_space(SP_XS);
        }

        ui.label(weak("Listen for three countdown beeps and the stage-change cue. Pause your game and use a comfortable pace."));
        ui.label(weak("A successful test applies variable-pace settings and turns cruise off. A failed test changes nothing."));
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
            ui.label(weak(format!("{}s movement test", calibration::duration())));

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
            Self::calibration_result_card(ui, fit);
        }
        if self.calibration.undo.is_some()
            && pill_button(ui, "Undo calibration", false, true).clicked()
        {
            self.calibration.revert(&self.store);
        }
    }

    fn calibration_result_card(ui: &mut egui::Ui, fit: &Fit) {
        ui.add_space(SP_L);
        ui.label(
            RichText::new("Calibration applied")
                .size(19.0)
                .strong()
                .color(good()),
        );
        ui.label(weak(format!("{} valid samples · {:.0}° turning range · {:.0}% max deviation from suggested pace targets",fit.samples,fit.turning_degrees,fit.validation_error*100.0)));

        for i in calibration::MOVEMENT_STAGES {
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

        ui.label(weak(format!("Replay: {:.0}% sprint while walking · {:.0}% sprint while running · {:.2}s stop response",fit.sprint_walk_fraction*100.0,fit.sprint_run_fraction*100.0,fit.stop_response_seconds)));
        ui.label(weak("Percentages show joystick travel, not independently measured physical speed. Adjust the speed multiplier in Manual tuning for your game."));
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
        for cue in [
            VoiceCue::Prepare,
            VoiceCue::Stage(0),
            VoiceCue::Stage(1),
            VoiceCue::Stage(2),
            VoiceCue::Stage(3),
            VoiceCue::Stage(4),
            VoiceCue::Stage(5),
            VoiceCue::Stage(6),
            VoiceCue::Done,
            VoiceCue::Applied,
            VoiceCue::Test,
        ] {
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
