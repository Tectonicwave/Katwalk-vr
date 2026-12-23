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
pub enum InputEvent {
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
pub enum RecenterSource {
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

pub struct ReplayRecorder {
    file: Mutex<File>,
    start: Instant,
}

impl ReplayRecorder {
    pub fn open(path: &Path) -> std::io::Result<Self> {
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

    pub fn record(&self, now: Instant, event: InputEvent) {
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

pub fn cli(args: impl Iterator<Item = std::ffi::OsString>) -> i32 {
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

struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }

    fn below(&mut self, limit: u64) -> u64 {
        self.next() % limit
    }

    fn chance(&mut self, numerator: u64, denominator: u64) -> bool {
        self.below(denominator) < numerator
    }
}

struct CountWriter(u64);

impl std::io::Write for CountWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 += bytes.len() as u64;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn simulation_status(channel: u8, role: u8, battery: u8, firmware: u8) -> Vec<u8> {
    let mut packet = vec![0u8; 32];
    packet[..3].copy_from_slice(&[0x1f, 0x55, 0xaa]);
    packet[5] = 0x32;
    packet[6] = channel;
    packet[7] = role;
    packet[8] = u8::from(battery.is_multiple_of(4));
    packet[10] = battery;
    packet[11] = firmware;
    packet
}

fn simulation_body(channel: u8, q: [i16; 4], recenter: bool) -> Vec<u8> {
    let mut packet = vec![0u8; 32];
    packet[..3].copy_from_slice(&[0x1f, 0x55, 0xaa]);
    packet[5] = 0x30;
    packet[6] = channel;
    for (index, component) in q.into_iter().enumerate() {
        let offset = 7 + index * 2;
        packet[offset..offset + 2].copy_from_slice(&component.to_le_bytes());
    }
    packet[25] = if recenter { 0x80 } else { 0 };
    packet
}

fn simulation_foot(channel: u8, x: i16, y: i16, idle: bool, quality: u8) -> Vec<u8> {
    let mut packet = vec![0u8; 32];
    packet[..3].copy_from_slice(&[0x1f, 0x55, 0xaa]);
    packet[5] = 0x30;
    packet[6] = channel;
    packet[7] = 1;
    packet[9..11].copy_from_slice(if idle { &[0x4e, 0x20] } else { &[0, 0] });
    packet[21..23].copy_from_slice(&x.to_le_bytes());
    packet[23..25].copy_from_slice(&y.to_le_bytes());
    packet[26] = quality;
    packet
}

#[derive(Debug, PartialEq, Eq)]
pub struct SimulationSummary {
    pub seed: u64,
    pub steps: u64,
    pub reports: u64,
    pub rejected_frames: u64,
    pub disconnects: u64,
    pub recenters: u32,
    pub muted_frames: u64,
    pub neutral_frames: u64,
}

/// Deterministic synthetic simulation of the sensor runtime with injected
/// clock, writer and seeded faults. No hardware, files or threads are used.
pub fn simulate_faults(seed: u64, steps: u64) -> Result<SimulationSummary, String> {
    let mut rng = SplitMix64(seed ^ 0x6b61_7477_616c_6b00);
    let start = Instant::now();
    let state = RwLock::new(LiveState::default());
    let store = RwLock::new(Store::default());
    let recenter = AtomicBool::new(false);
    let calibration = Mutex::new(Capture::default());
    let output = ReplayOutput::new();
    let mut session = SensorSession::new();
    session.replay_mode = true;
    let mut writer = CountWriter(0);
    let mut mapped: [Option<u8>; 3] = [None; 3];
    let mut connected = false;
    let mut calibration_active = false;
    let mut calibration_steps = 0u64;
    let mut summary = SimulationSummary {
        seed,
        steps,
        reports: 0,
        rejected_frames: 0,
        disconnects: 0,
        recenters: 0,
        muted_frames: 0,
        neutral_frames: 0,
    };
    let mut last_recenter_seq = 0u32;

    for step in 0..steps {
        let now = start + Duration::from_millis(step * 11);
        let services = RuntimeServices {
            state: &state,
            recenter: &recenter,
            store: &store,
            games: &[],
            calibration: &calibration,
            output: &output,
            publisher: None,
            fitness: None,
            recorder: None,
        };
        if !connected {
            if rng.chance(1, 12) {
                session.attach_receiver(0x2f37, "SIMULATED", &mut writer, now);
                let mut roles = [1u8, 2, 3];
                if rng.chance(1, 2) {
                    roles.swap(0, 2);
                } else if rng.chance(1, 2) {
                    roles.swap(1, 2);
                }
                mapped = [None; 3];
                for (channel, role) in roles.into_iter().enumerate() {
                    let packet = simulation_status(
                        channel as u8,
                        role,
                        rng.below(101) as u8,
                        rng.below(8) as u8,
                    );
                    if rng.chance(1, 30) {
                        let _ = session.decoder.as_mut().and_then(|d| d.parse(&packet));
                    } else if let Some(frame) = session
                        .decoder
                        .as_mut()
                        .and_then(|decoder| decoder.parse(&packet))
                    {
                        mapped[channel] = Some(role);
                        let _ = session.process_frame(&mut writer, frame, now, &services);
                    }
                }
                connected = mapped.iter().all(Option::is_some);
                session.finish_iteration_at(&mut writer, now, &services);
                summary.reports += 1;
            }
            continue;
        }

        if rng.chance(1, 450) {
            session.disconnect(&mut writer, "simulated disconnect", now, &services);
            connected = false;
            mapped = [None; 3];
            summary.disconnects += 1;
            session.finish_iteration_at(&mut writer, now, &services);
            continue;
        }

        if calibration_active {
            calibration_steps += 1;
            if rng.chance(1, 260) {
                if let Ok(mut capture) = calibration.lock() {
                    capture.invalidate("simulated channel reassignment");
                    capture.run.take();
                }
                calibration_active = false;
                recenter.store(true, Ordering::Release);
            } else if calibration_steps > 420 {
                if let Ok(mut capture) = calibration.lock() {
                    capture.run.take();
                }
                calibration_active = false;
            }
        } else if rng.chance(1, 500) {
            if let Ok(mut capture) = calibration.lock() {
                capture.begin_at(0, now);
            }
            calibration_active = true;
            calibration_steps = 0;
        }

        session.replay_hmd = if rng.chance(4, 5) {
            Some(Some((rng.below(720) as f32) - 360.0))
        } else {
            Some(None)
        };
        if rng.chance(1, 220) {
            if rng.chance(1, 2) {
                recenter.store(true, Ordering::Release);
            } else {
                session.replay_xr_recenter = true;
            }
        }

        let channel_for = |role: u8| mapped.iter().position(|entry| *entry == Some(role));
        let send = |session: &mut SensorSession,
                    writer: &mut CountWriter,
                    services: &RuntimeServices<'_>,
                    packet: Vec<u8>,
                    now: Instant,
                    summary: &mut SimulationSummary| {
            if let Some(frame) = session
                .decoder
                .as_mut()
                .and_then(|decoder| decoder.parse(&packet))
            {
                let flow = session.process_frame(writer, frame, now, services);
                summary.reports += 1;
                if flow.is_break() {
                    summary.neutral_frames += 1;
                }
            } else {
                summary.rejected_frames += 1;
            }
        };

        if rng.chance(1, 60) {
            let mut noise = vec![0u8; rng.below(48) as usize];
            for byte in &mut noise {
                *byte = rng.next() as u8;
            }
            if rng.chance(1, 2) {
                noise.truncate(rng.below(noise.len().max(1) as u64) as usize);
            }
            let _ = session.decoder.as_mut().and_then(|d| d.parse(&noise));
            summary.rejected_frames += 1;
        } else {
            let choice = rng.below(100);
            if choice < 18 {
                let recenter_pressed = rng.chance(1, 15);
                let valid = rng.chance(15, 16);
                let q0 = if valid {
                    14_500 + rng.below(3_000) as i16
                } else {
                    0
                };
                if let Some(channel) = channel_for(1) {
                    let packet = simulation_body(
                        channel as u8,
                        [
                            q0,
                            rng.below(800) as i16 - 400,
                            0,
                            rng.below(400) as i16 - 200,
                        ],
                        recenter_pressed,
                    );
                    send(
                        &mut session,
                        &mut writer,
                        &services,
                        packet,
                        now,
                        &mut summary,
                    );
                }
            } else if choice < 53 || choice < 88 {
                let role = if choice < 53 { 2 } else { 3 };
                if let Some(channel) = channel_for(role) {
                    let idle = rng.chance(1, 9);
                    let quality = if rng.chance(1, 6) {
                        rng.below(24) as u8
                    } else {
                        25 + rng.below(200) as u8
                    };
                    let packet = simulation_foot(
                        channel as u8,
                        rng.below(4_000) as i16 - 2_000,
                        rng.below(4_000) as i16 - 2_000,
                        idle,
                        quality,
                    );
                    send(
                        &mut session,
                        &mut writer,
                        &services,
                        packet,
                        now,
                        &mut summary,
                    );
                }
            } else if let Some(channel) = channel_for(1) {
                let packet =
                    simulation_status(channel as u8, 1, rng.below(101) as u8, rng.below(8) as u8);
                send(
                    &mut session,
                    &mut writer,
                    &services,
                    packet,
                    now,
                    &mut summary,
                );
            }
        }

        session.finish_iteration_at(&mut writer, now, &services);
        let (x, y, _) = output.snapshot(now);
        if !x.is_finite() || !y.is_finite() || x.abs() > 1.001 || y.abs() > 1.001 {
            return Err(format!(
                "seed {seed} step {step}: non-finite or out-of-range output ({x}, {y})"
            ));
        }
        let neutral = x == 0.0 && y == 0.0;
        summary.neutral_frames += u64::from(neutral);
        let muted = session.calibration_muted;
        summary.muted_frames += u64::from(muted);
        if muted && !neutral {
            return Err(format!(
                "seed {seed} step {step}: muted calibration emitted output ({x}, {y})"
            ));
        }
        if session.phase != ReceiverPhase::Streaming && !neutral {
            return Err(format!(
                "seed {seed} step {step}: phase {:?} emitted output ({x}, {y})",
                session.phase
            ));
        }
        let sequence = session.model.recenter_seq;
        if sequence < last_recenter_seq {
            return Err(format!(
                "seed {seed} step {step}: recenter sequence regressed"
            ));
        }
        last_recenter_seq = sequence;
        let live = state.read().unwrap_or_else(|p| p.into_inner());
        if !live.speed.is_finite() || !live.heading.is_finite() || !live.direction.is_finite() {
            return Err(format!("seed {seed} step {step}: non-finite live state"));
        }
    }
    if calibration_active && let Ok(mut capture) = calibration.lock() {
        capture.run.take();
    }
    summary.recenters = last_recenter_seq;
    Ok(summary)
}

pub fn simulate_cli(args: impl Iterator<Item = std::ffi::OsString>) -> i32 {
    let args: Vec<_> = args.collect();
    let Some(seed) = args
        .first()
        .and_then(|value| value.to_str())
        .and_then(|value| value.parse::<u64>().ok())
    else {
        eprintln!("Usage: katwalk-ui --simulate <seed> [steps]");
        return 2;
    };
    let steps = match args.get(1) {
        Some(value) => match value.to_str().and_then(|value| value.parse::<u64>().ok()) {
            Some(steps) => steps,
            None => {
                eprintln!("invalid simulation step count");
                return 2;
            }
        },
        None => 20_000,
    };
    match simulate_faults(seed, steps) {
        Ok(summary) => {
            println!(
                "simulation seed={} steps={} reports={} rejected={} disconnects={} recenters={} muted={} neutral={} PASS",
                summary.seed,
                summary.steps,
                summary.reports,
                summary.rejected_frames,
                summary.disconnects,
                summary.recenters,
                summary.muted_frames,
                summary.neutral_frames
            );
            0
        }
        Err(error) => {
            eprintln!("simulation failed: {error}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn parse_hex_roundtrips_arbitrary_bytes(bytes in prop::collection::vec(any::<u8>(), 0..64)) {
            let text = bytes
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<Vec<_>>()
                .join(" ");
            prop_assert_eq!(parse_hex(&text).unwrap(), bytes);
        }

        #[test]
        fn replay_input_parser_never_panics(text in ".{0,512}") {
            let _ = serde_json::from_str::<InputLine>(&text);
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(32))]

        #[test]
        fn fault_simulation_is_deterministic_for_arbitrary_seeds(seed in any::<u64>()) {
            let first = simulate_faults(seed, 300).unwrap();
            let second = simulate_faults(seed, 300).unwrap();
            prop_assert_eq!(first, second);
        }
    }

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
    fn fault_simulation_is_deterministic_and_preserves_neutral_invariants() {
        for seed in [0u64, 1, 7, 42, 0xdead_beef] {
            let first = simulate_faults(seed, 4_000).unwrap();
            let second = simulate_faults(seed, 4_000).unwrap();
            assert_eq!(
                first, second,
                "simulation not deterministic for seed {seed}"
            );
            assert!(first.reports > 0, "seed {seed} produced no reports");
            assert!(first.neutral_frames > 0);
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
