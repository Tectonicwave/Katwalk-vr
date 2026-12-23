//! Deterministic synthetic replay through the production sensor pipeline.
//! Inputs and traces are explicitly synthetic; no hardware is opened.

use super::output::{MotionOutput, MotionTarget};
use super::*;
use serde::{Deserialize, Serialize};
use std::io::BufRead;

struct ReplayOutput {
    current: Mutex<Option<MotionTarget>>,
    rate: std::sync::atomic::AtomicU16,
}

impl ReplayOutput {
    fn new() -> Self {
        Self {
            current: Mutex::new(None),
            rate: std::sync::atomic::AtomicU16::new(0),
        }
    }

    fn snapshot(&self, now: Instant) -> (f64, f64, bool) {
        let (x, y, sprint) = self
            .current
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .map_or((0.0, 0.0, false), |target| target.value(now));
        // Golden traces use fixed precision so test and release builds agree on
        // last-bit floating point differences from optimization.
        let quantize = |value: f64| (value * 1_000_000.0).round() / 1_000_000.0;

        (quantize(x), quantize(y), sprint)
    }
}

impl MotionOutput for ReplayOutput {
    fn submit(&self, target: MotionTarget) {
        *self.current.lock().unwrap_or_else(|p| p.into_inner()) = Some(target);
    }

    fn neutral(&self) {
        *self.current.lock().unwrap_or_else(|p| p.into_inner()) = None;
        self.rate.store(0, Ordering::Release);
    }

    fn hz(&self) -> u16 {
        self.rate.load(Ordering::Acquire)
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum TraceLine {
    Metadata {
        synthetic: bool,
        source: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        params: Vec<(String, f32)>,
    },
    Output {
        t_ms: u64,
        x: f64,
        y: f64,
        sprint: bool,
    },
    State {
        t_ms: u64,
        connected: bool,
        status: String,
        recenter_seq: u32,
        left_ready: bool,
        right_ready: bool,
    },
}

#[derive(Serialize, Deserialize)]
struct InputLine {
    t_ms: u64,
    synthetic: bool,
    #[serde(flatten)]
    event: InputEvent,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub(crate) enum InputEvent {
    Connect,
    Hid {
        bytes: String,
    },
    Hmd {
        yaw: Option<f32>,
    },
    Recenter {
        source: RecenterSource,
    },
    Disconnect {
        #[serde(default = "default_reason")]
        reason: String,
    },
    Shutdown,
    Tick,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RecenterSource {
    Ui,
    Xr,
}

fn default_reason() -> String {
    "synthetic disconnect".into()
}

fn parse_hex(text: &str) -> Result<Vec<u8>, String> {
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if !compact.len().is_multiple_of(2) {
        return Err("HID hex string must have an even number of digits".into());
    }
    compact
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let pair = std::str::from_utf8(pair).map_err(|e| e.to_string())?;
            u8::from_str_radix(pair, 16).map_err(|e| format!("invalid HID hex byte {pair}: {e}"))
        })
        .collect()
}

struct ReplayHarness {
    start: Instant,
    session: SensorSession,
    sink: Vec<u8>,
    state: RwLock<LiveState>,
    store: RwLock<Store>,
    recenter: AtomicBool,
    calibration: Mutex<Capture>,
    output: ReplayOutput,
    last_output: (f64, f64, bool),
    last_state: Option<(bool, String, u32, bool, bool)>,
    first: bool,
    trace: Vec<TraceLine>,
}

impl ReplayHarness {
    fn new(params: &[(String, f32)]) -> Self {
        let mut store = Store::default();
        for (key, value) in params {
            store.set_value(None, key, *value);
        }
        let initial_params = store.defaults();
        let mut session = SensorSession::new();
        session.replay_mode = true;
        Self {
            start: Instant::now(),
            session,
            sink: Vec::new(),
            state: RwLock::new(LiveState {
                params: initial_params,
                ..LiveState::default()
            }),
            store: RwLock::new(store),
            recenter: AtomicBool::new(false),
            calibration: Mutex::new(Capture::default()),
            output: ReplayOutput::new(),
            last_output: (0.0, 0.0, false),
            last_state: None,
            first: true,
            trace: Vec::new(),
        }
    }

    fn observe(&mut self, now: Instant, t_ms: u64) {
        let output = self.output.snapshot(now);
        if self.first || output != self.last_output {
            self.trace.push(TraceLine::Output {
                t_ms,
                x: output.0,
                y: output.1,
                sprint: output.2,
            });
            self.last_output = output;
        }
        let live = self.state.read().unwrap_or_else(|p| p.into_inner());
        let state = (
            live.connected,
            live.status.clone(),
            live.recenter_seq,
            live.left_ready,
            live.right_ready,
        );
        drop(live);
        if self.first || self.last_state.as_ref() != Some(&state) {
            self.trace.push(TraceLine::State {
                t_ms,
                connected: state.0,
                status: state.1.clone(),
                recenter_seq: state.2,
                left_ready: state.3,
                right_ready: state.4,
            });
            self.last_state = Some(state);
        }
        self.first = false;
    }

    fn event(&mut self, t_ms: u64, event: InputEvent) -> Result<(), String> {
        let now = self.start + Duration::from_millis(t_ms);
        let services = RuntimeServices {
            state: &self.state,
            recenter: &self.recenter,
            store: &self.store,
            games: &[],
            calibration: &self.calibration,
            output: &self.output,
            publisher: None,
            fitness: None,
            recorder: None,
        };
        match event {
            InputEvent::Connect => {
                self.session
                    .attach_receiver(0x2f37, "SYNTHETIC", &mut self.sink, now);
                let mut live = self.state.write().unwrap_or_else(|p| p.into_inner());
                live.connected = false;
                live.status = "Identifying sensors · synthetic receiver".into();
            }
            InputEvent::Hid { bytes } => {
                let bytes = parse_hex(&bytes)?;
                let frame = self
                    .session
                    .decoder
                    .as_mut()
                    .and_then(|decoder| decoder.parse(&bytes));
                if let Some(frame) = frame {
                    let _ = self
                        .session
                        .process_frame(&mut self.sink, frame, now, &services);
                }
                self.session
                    .finish_iteration_at(&mut self.sink, now, &services);
            }
            InputEvent::Hmd { yaw } => {
                self.session.replay_hmd = Some(yaw);
            }
            InputEvent::Recenter { source } => match source {
                RecenterSource::Ui => self.recenter.store(true, Ordering::Release),
                RecenterSource::Xr => self.session.replay_xr_recenter = true,
            },
            InputEvent::Disconnect { reason } => {
                self.session
                    .disconnect(&mut self.sink, &reason, now, &services);
                self.session.phase = ReceiverPhase::Reconnecting;
            }
            InputEvent::Shutdown => {
                self.session
                    .shutdown(Some(&mut self.sink), now, |_| {}, &services);
            }
            InputEvent::Tick => {
                self.session
                    .finish_iteration_at(&mut self.sink, now, &services);
            }
        }
        self.observe(now, t_ms);
        Ok(())
    }
}

fn trace_lines(scenario: &Path, params: &[(String, f32)]) -> Result<Vec<TraceLine>, String> {
    let file = File::open(scenario).map_err(|e| format!("{}: {e}", scenario.display()))?;
    let mut inputs = Vec::new();
    for (index, line) in std::io::BufReader::new(file).lines().enumerate() {
        let line = line.map_err(|e| format!("line {}: {e}", index + 1))?;
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let input: InputLine =
            serde_json::from_str(trimmed).map_err(|e| format!("line {}: {e}", index + 1))?;
        inputs.push(input);
    }
    let synthetic = inputs.first().is_none_or(|input| input.synthetic);
    if inputs.iter().any(|input| input.synthetic != synthetic) {
        return Err("replay input mixes synthetic and recorded labels".into());
    }
    let mut harness = ReplayHarness::new(params);
    let mut trace = vec![TraceLine::Metadata {
        synthetic,
        source: if synthetic {
            "synthetic-hid-and-headset".into()
        } else {
            "recorded-hid-and-headset".into()
        },
        params: params.to_vec(),
    }];
    for (index, input) in inputs.into_iter().enumerate() {
        harness
            .event(input.t_ms, input.event)
            .map_err(|e| format!("line {}: {e}", index + 1))?;
    }
    trace.extend(harness.trace);
    Ok(trace)
}

pub(crate) struct ReplayRecorder {
    file: Mutex<File>,
    start: Instant,
}

impl ReplayRecorder {
    pub(crate) fn open(path: &Path) -> std::io::Result<Self> {
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        Ok(Self {
            file: Mutex::new(file),
            start: Instant::now(),
        })
    }

    pub(crate) fn record(&self, now: Instant, event: InputEvent) {
        let t_ms = u64::try_from(now.saturating_duration_since(self.start).as_millis())
            .unwrap_or(u64::MAX);
        let line = match serde_json::to_string(&InputLine {
            t_ms,
            synthetic: false,
            event,
        }) {
            Ok(line) => line,
            Err(_) => return,
        };
        if let Ok(mut file) = self.file.lock() {
            let _ = writeln!(file, "{line}");
        }
    }
}

pub(crate) fn cli(args: impl Iterator<Item = std::ffi::OsString>) -> i32 {
    let args: Vec<std::ffi::OsString> = args.collect();
    let mut scenario = None;
    let mut golden = None;
    let mut params = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let argument = match args[index].to_str() {
            Some(argument) => argument,
            None if scenario.is_none() => {
                scenario = Some(PathBuf::from(&args[index]));
                index += 1;
                continue;
            }
            None => {
                eprintln!("invalid non-UTF-8 option argument");
                return 2;
            }
        };
        match argument {
            "--golden" => {
                index += 1;
                let Some(path) = args.get(index) else {
                    eprintln!("--golden requires a path");
                    return 2;
                };
                golden = Some(PathBuf::from(path));
            }
            "--param" => {
                index += 1;
                let Some(pair) = args.get(index).and_then(|value| value.to_str()) else {
                    eprintln!("--param requires key=value");
                    return 2;
                };
                let Some((key, value)) = pair.split_once('=') else {
                    eprintln!("--param requires key=value");
                    return 2;
                };
                let value: f32 = match value.parse() {
                    Ok(value) => value,
                    Err(error) => {
                        eprintln!("invalid --param value: {error}");
                        return 2;
                    }
                };
                let mut probe = Params::default();
                probe.set(key, f32::NAN);
                if probe == Params::default() {
                    eprintln!("unknown --param key: {key}");
                    return 2;
                }
                params.push((key.to_owned(), value));
            }
            value if scenario.is_none() => scenario = Some(PathBuf::from(value)),
            value => {
                eprintln!("unexpected argument: {value}");
                return 2;
            }
        }
        index += 1;
    }
    let Some(scenario) = scenario else {
        eprintln!(
            "Usage: katwalk-ui --replay <synthetic-scenario.jsonl> [--golden <trace.jsonl>] [--param key=value]..."
        );
        return 2;
    };
    let trace = match trace_lines(&scenario, &params) {
        Ok(trace) => trace,
        Err(error) => {
            eprintln!("{error}");
            return 2;
        }
    };
    let mut output: Box<dyn Write> = match &golden {
        Some(path) => match File::create(path) {
            Ok(file) => Box::new(file),
            Err(error) => {
                eprintln!("{}: {error}", path.display());
                return 2;
            }
        },
        None => Box::new(std::io::stdout().lock()),
    };
    for line in trace {
        match serde_json::to_string(&line) {
            Ok(line) => {
                if writeln!(output, "{line}").is_err() {
                    eprintln!("failed to write replay trace");
                    return 2;
                }
            }
            Err(error) => {
                eprintln!("failed to encode replay trace: {error}");
                return 2;
            }
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn golden(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/runtime/golden")
            .join(name)
    }

    #[test]
    fn synthetic_scenarios_match_golden_traces() {
        let scenarios: [(&str, &[(&str, f32)]); 11] = [
            ("gait.jsonl", &[]),
            ("disconnect_reconnect.jsonl", &[]),
            ("recenter.jsonl", &[]),
            ("pace_legacy.jsonl", &[("pace_model", 0.0)]),
            ("pace_gait.jsonl", &[("pace_model", 1.0)]),
            ("pace_responsive.jsonl", &[("pace_model", 2.0)]),
            (
                "calibrated_gait.jsonl",
                &[
                    ("pace_model", 1.0),
                    ("speed_scale", 0.8),
                    ("paired_steering", 1.0),
                    ("left_gait_yaw", 0.08),
                    ("right_gait_yaw", 0.08),
                    ("turn_slowdown", 0.3),
                ],
            ),
            (
                "sprint.jsonl",
                &[("pace_model", 1.0), ("sprint_threshold", 3.0)],
            ),
            ("turning.jsonl", &[("pace_model", 1.0)]),
            ("stop.jsonl", &[("pace_model", 1.0)]),
            ("receiver_transitions.jsonl", &[]),
        ];
        for (scenario, params) in scenarios {
            let params: Vec<(String, f32)> =
                params.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect();
            let path = golden(scenario);
            let trace = trace_lines(&path, &params).unwrap();
            let expected_path = path.with_extension("trace.jsonl");
            let expected: Vec<TraceLine> =
                std::io::BufReader::new(File::open(&expected_path).unwrap())
                    .lines()
                    .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
                    .collect();
            assert_eq!(trace, expected, "golden trace changed: {scenario}");
        }
    }

    #[test]
    fn recorder_lines_are_replayable_and_carry_no_personal_fields() {
        let dir = std::env::temp_dir().join(format!("katwalk-record-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        let path = dir.join("recorded.jsonl");
        let recorder = ReplayRecorder::open(&path).unwrap();
        let start = Instant::now();
        recorder.record(start, InputEvent::Connect);
        recorder.record(
            start,
            InputEvent::Recenter {
                source: RecenterSource::Ui,
            },
        );
        recorder.record(
            start,
            InputEvent::Hid {
                bytes: "1f 55 aa".into(),
            },
        );
        recorder.record(start, InputEvent::Hmd { yaw: Some(12.5) });
        drop(recorder);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"synthetic\":false"));
        for forbidden in ["account", "email", "token", "serial", "name"] {
            assert!(
                !text.contains(forbidden),
                "recorded replay leaked {forbidden}"
            );
        }
        let lines: Vec<InputLine> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 4);
        assert!(lines.iter().all(|line| !line.synthetic));
        fs::remove_dir_all(&dir).unwrap();
    }
}
