use super::RateMeter;
use crate::backend::{OutputMode, OutputSelection};
use crate::store::{MAX_OUTPUT_REFRESH_HZ, MIN_OUTPUT_REFRESH_HZ};
use std::fs::{self, File, OpenOptions};
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

// KatInput shared-memory layout. Keep these fields aligned with native consumers.
const INPUT_FRAME_BYTES: usize = 16;
const INPUT_X_BYTES: std::ops::Range<usize> = 0..4;
const INPUT_Y_BYTES: std::ops::Range<usize> = 4..8;
const INPUT_BUTTON_BYTES: std::ops::Range<usize> = 8..12;
const INPUT_SEQUENCE_BYTES: std::ops::Range<usize> = 12..16;
const _: () = {
    assert!(INPUT_FRAME_BYTES == 16);
    assert!(INPUT_X_BYTES.start == 0 && INPUT_X_BYTES.end == 4);
    assert!(INPUT_Y_BYTES.start == 4 && INPUT_Y_BYTES.end == 8);
    assert!(INPUT_BUTTON_BYTES.start == 8 && INPUT_BUTTON_BYTES.end == 12);
    assert!(INPUT_SEQUENCE_BYTES.start == 12 && INPUT_SEQUENCE_BYTES.end == 16);
};
const NEUTRAL_RETRY_PERIOD: Duration = Duration::from_millis(16);
const OUTPUT_RETRY_PERIOD: Duration = Duration::from_millis(250);
const OUTPUT_IDENTITY_PERIOD: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug)]
pub(super) struct MotionTarget {
    pub(super) at: Instant,
    pub(super) expires: Instant,
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) sprint: bool,
    pub(super) refresh_hz: Option<u16>,
}

impl MotionTarget {
    pub(super) fn period(self) -> Option<Duration> {
        self.refresh_hz
            .filter(|hz| (MIN_OUTPUT_REFRESH_HZ..=MAX_OUTPUT_REFRESH_HZ).contains(hz))
            .map(|hz| Duration::from_secs_f64(1.0 / f64::from(hz)))
    }

    pub(super) fn value(self, now: Instant) -> (f64, f64, bool) {
        if now >= self.expires || now < self.at || !self.x.is_finite() || !self.y.is_finite() {
            return (0.0, 0.0, false);
        }

        let normalization = self.x.hypot(self.y).max(1.0);

        (self.x / normalization, self.y / normalization, self.sprint)
    }
}

pub(super) struct OutputMailbox {
    current: Option<MotionTarget>,
    generation: u64,
    // A neutral transition cannot be replaced by a newer movement target.
    neutral_pending: bool,
    movement_expiries: u64,
    stopping: bool,
    route_flags: u32,
    automatic: bool,
}

impl Default for OutputMailbox {
    fn default() -> Self {
        Self {
            current: None,
            generation: 0,
            neutral_pending: true,
            movement_expiries: 0,
            stopping: false,
            route_flags: 0,
            automatic: false,
        }
    }
}

impl OutputMailbox {
    fn expire_if_due(&mut self, now: Instant) {
        if let Some(target) = self.current
            && now >= target.expires
        {
            if target.x != 0. || target.y != 0. {
                self.movement_expiries = self.movement_expiries.saturating_add(1);
            }
            self.current = None;
            self.generation = self.generation.wrapping_add(1);
            self.neutral_pending = true;
        }
    }
}

pub(super) trait MotionOutput {
    fn movement_expiries(&self) -> u64 {
        0
    }

    fn submit(&self, target: MotionTarget);
    fn neutral(&self);
    fn hz(&self) -> u16;
}

pub(super) struct StickOutput {
    pub(super) mailbox: Arc<(Mutex<OutputMailbox>, Condvar)>,
    pub(super) rate: Arc<AtomicU16>,
    pub(super) worker: Option<thread::JoinHandle<()>>,
}

impl MotionOutput for StickOutput {
    fn movement_expiries(&self) -> u64 {
        self.mailbox
            .0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .movement_expiries
    }

    fn submit(&self, target: MotionTarget) {
        StickOutput::submit(self, target);
    }

    fn neutral(&self) {
        StickOutput::neutral(self);
    }

    fn hz(&self) -> u16 {
        StickOutput::hz(self)
    }
}

impl StickOutput {
    pub(super) fn new() -> Self {
        let rate = Arc::new(AtomicU16::new(0));
        let selection = match OutputSelection::from_env() {
            Ok(selection) => selection,
            Err(_) => {
                eprintln!("Invalid KATWALK_OUTPUT_MODE; movement output disabled");
                let mailbox = Arc::new((Mutex::new(OutputMailbox::default()), Condvar::new()));

                return Self {
                    mailbox,
                    rate,
                    worker: None,
                };
            }
        };
        let initial = match selection {
            OutputSelection::Automatic => OutputMailbox {
                automatic: true,
                ..OutputMailbox::default()
            },
            OutputSelection::Fixed(mode) => OutputMailbox {
                route_flags: mode.route_flags(),
                ..OutputMailbox::default()
            },
        };
        let mailbox = Arc::new((Mutex::new(initial), Condvar::new()));
        let files = OutputFiles::new(Self::output_paths());
        let worker_mailbox = Arc::clone(&mailbox);
        let worker_rate = Arc::clone(&rate);
        let worker = thread::Builder::new()
            .name("katwalk-output".into())
            .spawn(move || Self::deliver(files, worker_mailbox, worker_rate))
            .expect("start movement output thread");

        Self {
            mailbox,
            rate,
            worker: Some(worker),
        }
    }

    pub(super) fn select_backend(&self, mode: OutputMode) {
        let flags = mode.route_flags();
        let (lock, wake) = &*self.mailbox;
        let mut state = lock.lock().unwrap_or_else(|p| p.into_inner());
        if state.automatic && state.route_flags != flags {
            state.route_flags = flags;
            state.generation = state.generation.wrapping_add(1);
            state.neutral_pending = true;
            wake.notify_one();
        }
    }

    fn output_paths() -> Vec<PathBuf> {
        let mut paths = Vec::new();

        if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
            paths.push(PathBuf::from(runtime).join("katwalk/input"));
        }

        paths.push(PathBuf::from("/tmp/katwalk/input"));
        paths.sort();
        paths.dedup();

        paths
    }

    pub(super) fn open_output_file(path: &Path) -> std::io::Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        let metadata = file.metadata()?;

        if !super::owned_regular_file(&metadata) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "movement output must be a regular, singly linked file owned by this user",
            ));
        }
        if metadata.mode() & 0o022 != 0 {
            file.set_permissions(std::fs::Permissions::from_mode(
                metadata.mode() & 0o777 & !0o022,
            ))?;
        }

        file.set_len(INPUT_FRAME_BYTES as u64)?;
        Self::write_frame_once(&file, &[0u8; INPUT_FRAME_BYTES])?;

        Ok(file)
    }

    pub(super) fn submit(&self, target: MotionTarget) {
        let (lock, wake) = &*self.mailbox;
        let mut state = lock.lock().unwrap_or_else(|p| p.into_inner());
        // The producer can reach the deadline before the worker.
        state.expire_if_due(Instant::now());
        state.current = Some(target);
        state.generation = state.generation.wrapping_add(1);
        wake.notify_one();
    }

    pub(super) fn neutral(&self) {
        let (lock, wake) = &*self.mailbox;
        let mut state = lock.lock().unwrap_or_else(|p| p.into_inner());

        if state.current.take().is_some() {
            state.generation = state.generation.wrapping_add(1);
            state.neutral_pending = true;
            wake.notify_one();
        }

        self.rate.store(0, Ordering::Release);
    }

    pub(super) fn hz(&self) -> u16 {
        self.rate.load(Ordering::Acquire)
    }

    pub(super) fn write_frame_once(
        file: &impl FileExt,
        data: &[u8; INPUT_FRAME_BYTES],
    ) -> std::io::Result<()> {
        // The shared-memory ABI has no seqlock. Use one complete pwrite; retrying a short write
        // could expose a mixed frame.
        let written = file.write_at(data, 0)?;

        if written != data.len() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                format!(
                    "short shared-memory input frame write: {written}/{} bytes",
                    data.len()
                ),
            ));
        }

        Ok(())
    }

    fn next_refresh_deadline(
        mut next_refresh: Instant,
        period: Duration,
        observed_at: Instant,
        after_write: Instant,
        target_changed: bool,
    ) -> Instant {
        if target_changed {
            // Restart the cadence on new observations; keep scheduled refreshes free of
            // accumulated timer drift.
            next_refresh = observed_at + period;
        } else {
            let missed_periods = after_write
                .saturating_duration_since(next_refresh)
                .as_nanos()
                / period.as_nanos();
            next_refresh += period * (missed_periods.min(u32::MAX as u128 - 1) as u32 + 1);
        }
        if next_refresh <= after_write {
            next_refresh = after_write + period;
        }

        next_refresh
    }

    pub(super) fn deliver(
        mut files: OutputFiles,
        mailbox: Arc<(Mutex<OutputMailbox>, Condvar)>,
        rate: Arc<AtomicU16>,
    ) {
        Self::deliver_with(mailbox, rate, |x, y, sprint, sequence, route_flags| {
            files.write_at(Instant::now(), x, y, sprint, sequence, route_flags)
        });
    }

    fn deliver_with(
        mailbox: Arc<(Mutex<OutputMailbox>, Condvar)>,
        rate: Arc<AtomicU16>,
        mut write: impl FnMut(f64, f64, bool, u32, u32) -> bool,
    ) {
        let (lock, wake) = &*mailbox;
        let mut state = lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut published_generation = u64::MAX;
        let mut next_refresh = Instant::now();
        let mut sequence = 0u32;
        let mut rate_meter = RateMeter::default();
        let mut previous_refresh_hz = None;
        let mut pending_activation = None;

        loop {
            let now = Instant::now();

            if state.stopping {
                write(0.0, 0.0, false, sequence.wrapping_add(1), state.route_flags);
                rate.store(0, Ordering::Release);

                return;
            }

            state.expire_if_due(now);

            if state.neutral_pending {
                sequence = sequence.wrapping_add(1);
                // Hold the same mailbox lock as ordinary publication. A newer
                // target may be waiting, but no nonzero output can bypass the
                // neutral transition, even when a route's neutral write fails.
                let written = write(0.0, 0.0, false, sequence, state.route_flags);
                rate_meter = RateMeter::default();
                previous_refresh_hz = None;
                rate.store(0, Ordering::Release);
                if !written {
                    // Retry failed neutral publication at bounded cadence.
                    // Release the lock for new targets/stop, but do not let
                    // repeated submissions turn the retry into a busy loop.
                    state = wake
                        .wait_timeout_while(state, NEUTRAL_RETRY_PERIOD, |state| !state.stopping)
                        .unwrap_or_else(|p| p.into_inner())
                        .0;
                    continue;
                }
                state.neutral_pending = false;
                pending_activation = None;
                published_generation = if state.current.is_some() {
                    state.generation.wrapping_sub(1)
                } else {
                    state.generation
                };
                // Recheck expiry and stop before writing the waiting target.
                continue;
            }

            let target_changed = published_generation != state.generation;
            let refresh_period = state.current.and_then(MotionTarget::period);
            let activation_due = pending_activation.is_some_and(|at| now >= at);

            if target_changed || activation_due || (refresh_period.is_some() && now >= next_refresh)
            {
                published_generation = state.generation;
                let target = state.current;
                let (x, y, sprint) = target.map_or((0.0, 0.0, false), |target| target.value(now));
                pending_activation = target
                    .filter(|target| now < target.at)
                    .map(|target| target.at);

                sequence = sequence.wrapping_add(1);
                // Hold the lock through publication so an old target cannot follow an accepted
                // neutral command.
                let frame_written = write(x, y, sprint, sequence, state.route_flags);

                let refresh_hz = target.and_then(|target| target.refresh_hz);

                if refresh_hz != previous_refresh_hz {
                    rate_meter = RateMeter::default();
                    previous_refresh_hz = refresh_hz;
                }

                if frame_written && target.is_some() && pending_activation.is_none() {
                    let observed = Instant::now();
                    rate_meter.observe(observed);
                    rate.store(rate_meter.hz(observed), Ordering::Release);
                } else {
                    rate_meter = RateMeter::default();
                    rate.store(0, Ordering::Release);
                }

                // Publish new reports immediately; refresh on schedule without replaying missed
                // ticks.
                if let Some(period) = refresh_period {
                    let after_write = Instant::now();
                    next_refresh = Self::next_refresh_deadline(
                        next_refresh,
                        period,
                        now,
                        after_write,
                        target_changed,
                    );
                }
            }

            if let Some(target) = state.current {
                let mut deadline = if refresh_period.is_some() {
                    next_refresh.min(target.expires)
                } else {
                    target.expires
                };
                if let Some(at) = pending_activation {
                    deadline = deadline.min(at);
                }
                let wait_duration = deadline.saturating_duration_since(Instant::now());
                state = wake
                    .wait_timeout(state, wait_duration)
                    .unwrap_or_else(|p| p.into_inner())
                    .0;
            } else {
                state = wake.wait(state).unwrap_or_else(|p| p.into_inner());
                next_refresh = Instant::now();
                pending_activation = None;
            }
        }
    }
}

struct OutputRoute {
    path: PathBuf,
    file: Option<File>,
    had_error: bool,
    next_open: Instant,
    next_identity_check: Instant,
}

impl OutputRoute {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            file: None,
            had_error: false,
            next_open: Instant::now(),
            next_identity_check: Instant::now(),
        }
    }

    fn refresh(&mut self, now: Instant) {
        if now >= self.next_identity_check
            && let Some(file) = &self.file
        {
            self.next_identity_check = now + OUTPUT_IDENTITY_PERIOD;
            let same_file = file.metadata().ok().is_some_and(|opened| {
                fs::symlink_metadata(&self.path)
                    .ok()
                    .is_some_and(|path| path.dev() == opened.dev() && path.ino() == opened.ino())
            });
            if !same_file {
                self.file = None;
            }
        }
        if self.file.is_none() && now >= self.next_open {
            if let Some(parent) = self.path.parent()
                && let Err(error) = super::create_shared_dir(parent)
            {
                if !self.had_error {
                    eprintln!("Movement output directory {}: {error}", parent.display());
                    self.had_error = true;
                }
                self.next_open = now + OUTPUT_RETRY_PERIOD;

                return;
            }
            match StickOutput::open_output_file(&self.path) {
                Ok(file) => self.file = Some(file),
                Err(error) => {
                    if !self.had_error {
                        eprintln!("Movement output {}: {error}", self.path.display());
                        self.had_error = true;
                    }
                    self.next_open = now + OUTPUT_RETRY_PERIOD;
                }
            }
        }
    }
}

pub(super) struct OutputFiles {
    routes: Vec<OutputRoute>,
}

impl OutputFiles {
    pub(super) fn new(paths: Vec<PathBuf>) -> Self {
        Self {
            routes: paths.into_iter().map(OutputRoute::new).collect(),
        }
    }

    fn write_at(
        &mut self,
        now: Instant,
        x: f64,
        y: f64,
        sprint: bool,
        sequence: u32,
        route_flags: u32,
    ) -> bool {
        let buttons: u32 = route_flags | u32::from(sprint);
        let mut frame = [0u8; INPUT_FRAME_BYTES];
        frame[INPUT_X_BYTES].copy_from_slice(&(x as f32).to_le_bytes());
        frame[INPUT_Y_BYTES].copy_from_slice(&(y as f32).to_le_bytes());
        frame[INPUT_BUTTON_BYTES].copy_from_slice(&buttons.to_le_bytes());
        frame[INPUT_SEQUENCE_BYTES].copy_from_slice(&sequence.to_le_bytes());
        let mut all_written = !self.routes.is_empty();

        for route in &mut self.routes {
            route.refresh(now);
            let Some(file) = route.file.as_ref() else {
                all_written = false;

                continue;
            };
            match StickOutput::write_frame_once(file, &frame) {
                Ok(()) => {
                    if route.had_error {
                        eprintln!("Movement output recovered");
                    }
                    route.had_error = false;
                }
                Err(error) => {
                    all_written = false;
                    if !route.had_error {
                        eprintln!("Movement output write: {error}");
                    }
                    route.had_error = true;
                    route.file = None;
                    route.next_open = now + OUTPUT_RETRY_PERIOD;
                }
            }
        }

        all_written
    }
}

impl Drop for StickOutput {
    fn drop(&mut self) {
        let (lock, wake) = &*self.mailbox;
        {
            let mut state = lock.lock().unwrap_or_else(|p| p.into_inner());
            state.stopping = true;
            wake.notify_one();
        }
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            eprintln!("Movement output worker failed");
        }
    }
}

#[cfg(test)]
mod neutral_barrier_tests {
    use super::*;
    use std::sync::mpsc;

    type Frame = (f64, f64, bool, u32);

    fn established_output() -> StickOutput {
        // The initial neutral has already been published. Delay worker startup
        // so all producer actions deterministically coalesce before delivery.
        let state = OutputMailbox {
            neutral_pending: false,
            ..OutputMailbox::default()
        };
        StickOutput {
            mailbox: Arc::new((Mutex::new(state), Condvar::new())),
            rate: Arc::new(AtomicU16::new(0)),
            worker: None,
        }
    }

    fn target(x: f64) -> MotionTarget {
        let now = Instant::now();
        MotionTarget {
            at: now,
            expires: now + Duration::from_secs(5),
            x,
            y: 0.0,
            sprint: true,
            refresh_hz: None,
        }
    }

    fn start_writer(
        output: &mut StickOutput,
        mut succeeds: impl FnMut(Frame) -> bool + Send + 'static,
    ) -> mpsc::Receiver<Frame> {
        let mailbox = Arc::clone(&output.mailbox);
        let rate = Arc::clone(&output.rate);
        let (tx, rx) = mpsc::channel();
        output.worker = Some(thread::spawn(move || {
            StickOutput::deliver_with(mailbox, rate, |x, y, sprint, seq, _| {
                let frame = (x, y, sprint, seq);
                let success = succeeds(frame);
                let _ = tx.send(frame);
                success
            });
        }));
        rx
    }

    fn start_route_writer(output: &mut StickOutput) -> mpsc::Receiver<(f64, f64, bool, u32, u32)> {
        let mailbox = Arc::clone(&output.mailbox);
        let rate = Arc::clone(&output.rate);
        let (tx, rx) = mpsc::channel();
        output.worker = Some(thread::spawn(move || {
            StickOutput::deliver_with(mailbox, rate, |x, y, sprint, seq, route| {
                let _ = tx.send((x, y, sprint, seq, route));
                true
            });
        }));
        rx
    }

    fn next_frame(rx: &mpsc::Receiver<Frame>) -> Frame {
        rx.recv_timeout(Duration::from_secs(2)).unwrap()
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("katwalk-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn opening_existing_movement_output_starts_neutral() {
        let dir = temp_dir("output-open-neutral");
        let path = dir.join("input");
        fs::write(&path, [0xffu8; INPUT_FRAME_BYTES]).unwrap();
        let file = StickOutput::open_output_file(&path).unwrap();
        let mut bytes = [0xffu8; INPUT_FRAME_BYTES];
        assert_eq!(file.read_at(&mut bytes, 0).unwrap(), INPUT_FRAME_BYTES);
        assert_eq!(bytes, [0u8; INPUT_FRAME_BYTES]);
        drop(file);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn opening_world_writable_output_removes_write_bits() {
        use std::os::unix::fs::PermissionsExt;

        let dir = temp_dir("output-open-mode");
        let path = dir.join("input");
        fs::write(&path, [0xffu8; INPUT_FRAME_BYTES]).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
        let file = StickOutput::open_output_file(&path).unwrap();
        assert_eq!(file.metadata().unwrap().mode() & 0o022, 0);
        drop(file);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn output_files_recreate_deleted_and_replaced_paths() {
        let dir = temp_dir("output-route-reopen");
        let path = dir.join("input");
        let mut files = OutputFiles::new(vec![path.clone()]);
        let start = Instant::now();
        assert!(files.write_at(start, 0.5, 0.0, false, 1, 0));
        let read = |path: &Path| {
            let mut frame = [0u8; INPUT_FRAME_BYTES];
            File::open(path).unwrap().read_at(&mut frame, 0).unwrap();
            frame
        };
        assert_eq!(
            f32::from_le_bytes(read(&path)[0..4].try_into().unwrap()),
            0.5
        );

        fs::remove_file(&path).unwrap();
        assert!(files.write_at(start + OUTPUT_IDENTITY_PERIOD * 2, 0.25, 0.0, false, 2, 0));
        assert_eq!(
            f32::from_le_bytes(read(&path)[0..4].try_into().unwrap()),
            0.25
        );

        let replacement = dir.join("replacement");
        fs::File::create(&replacement).unwrap();
        fs::rename(&replacement, &path).unwrap();
        let moved = files.write_at(start + OUTPUT_IDENTITY_PERIOD * 4, 0.75, 0.0, false, 3, 0);
        assert!(moved);
        assert_eq!(
            f32::from_le_bytes(read(&path)[0..4].try_into().unwrap()),
            0.75
        );
        drop(files);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn output_files_retry_after_unavailable_path() {
        let dir = temp_dir("output-route-retry");
        let parent = dir.join("nested");
        let path = parent.join("input");
        fs::write(&parent, b"blocker").unwrap();
        let mut files = OutputFiles::new(vec![path.clone()]);
        let start = Instant::now();
        assert!(!files.write_at(start, 0.3, 0.0, false, 1, 0));
        assert!(!path.exists());
        // Retries before the throttle window also fail without side effects.
        assert!(!files.write_at(start + Duration::from_millis(1), 0.3, 0.0, false, 2, 0));
        fs::remove_file(&parent).unwrap();
        assert!(files.write_at(
            start + OUTPUT_RETRY_PERIOD + Duration::from_millis(1),
            0.4,
            0.0,
            false,
            3,
            0
        ));
        let mut frame = [0u8; INPUT_FRAME_BYTES];
        File::open(&path).unwrap().read_at(&mut frame, 0).unwrap();
        assert_eq!(f32::from_le_bytes(frame[0..4].try_into().unwrap()), 0.4);
        drop(files);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn explicit_neutral_survives_coalesced_movement_and_repeated_neutral() {
        let mut output = established_output();
        output.submit(target(0.2));
        output.neutral();
        output.neutral();
        output.submit(target(0.4));
        output.neutral();
        output.submit(target(0.6));
        output.submit(target(0.8));
        let frames = start_writer(&mut output, |_| true);

        assert_eq!(next_frame(&frames), (0.0, 0.0, false, 1));
        assert_eq!(next_frame(&frames), (0.8, 0.0, true, 2));
        drop(output);
        assert_eq!(next_frame(&frames), (0.0, 0.0, false, 3));
        assert!(frames.recv().is_err());
    }

    #[test]
    fn failed_neutral_write_blocks_motion_until_all_routes_recover() {
        let mut output = established_output();
        output.submit(target(0.2));
        output.neutral();
        output.submit(target(0.7));
        output.rate.store(700, Ordering::Release);
        let rate = Arc::clone(&output.rate);
        let frames = start_writer(&mut output, move |frame| {
            if frame.3 > 1 {
                assert_eq!(rate.load(Ordering::Acquire), 0);
            }
            frame.3 != 1
        });

        assert_eq!(next_frame(&frames), (0.0, 0.0, false, 1));
        assert_eq!(next_frame(&frames), (0.0, 0.0, false, 2));
        assert_eq!(next_frame(&frames), (0.7, 0.0, true, 3));
        drop(output);
        assert_eq!(next_frame(&frames), (0.0, 0.0, false, 4));
    }

    #[test]
    fn expired_target_cannot_be_overwritten_without_neutral() {
        let mut output = established_output();
        let now = Instant::now();
        let expired = MotionTarget {
            at: now - Duration::from_millis(2),
            expires: now - Duration::from_millis(1),
            ..target(0.2)
        };
        output.submit(expired);
        output.submit(target(0.9));
        assert_eq!(output.movement_expiries(), 1);
        let frames = start_writer(&mut output, |_| true);
        assert_eq!(next_frame(&frames), (0.0, 0.0, false, 1));
        assert_eq!(next_frame(&frames), (0.9, 0.0, true, 2));
        drop(output);
        assert_eq!(next_frame(&frames), (0.0, 0.0, false, 3));
    }

    #[test]
    fn target_expiring_before_delivery_stays_neutral() {
        let mut output = established_output();
        output.submit(target(0.2));
        output.neutral();
        let now = Instant::now();
        output.submit(MotionTarget {
            at: now - Duration::from_millis(2),
            expires: now - Duration::from_millis(1),
            ..target(0.8)
        });
        let frames = start_writer(&mut output, |_| true);
        assert_eq!(next_frame(&frames), (0.0, 0.0, false, 1));
        drop(output);
        assert_eq!(next_frame(&frames), (0.0, 0.0, false, 2));
        assert!(frames.recv().is_err());
    }

    #[test]
    fn future_target_writes_neutral_until_its_activation_time() {
        let mut output = established_output();
        let activation = Instant::now() + Duration::from_millis(80);
        output.submit(MotionTarget {
            at: activation,
            expires: activation + Duration::from_secs(5),
            x: 0.6,
            y: 0.0,
            sprint: false,
            refresh_hz: None,
        });
        let frames = start_writer(&mut output, |_| true);
        assert_eq!(next_frame(&frames), (0.0, 0.0, false, 1));
        let (x, _, _, sequence) = next_frame(&frames);
        assert_eq!(sequence, 2);
        assert!(x > 0.5, "future target did not activate: {x}");
        drop(output);
        assert_eq!(next_frame(&frames), (0.0, 0.0, false, 3));
    }

    #[test]
    fn automatic_backend_switch_neutralizes_before_new_route() {
        let mut output = established_output();
        output.mailbox.0.lock().unwrap().automatic = true;
        output.submit(target(0.7));
        let frames = start_route_writer(&mut output);
        let moving = frames.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(moving.0 > 0.0);
        assert_eq!(moving.4, OutputMode::Vr.route_flags());

        output.select_backend(OutputMode::Gamepad);
        let neutral = frames.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!((neutral.0, neutral.1, neutral.2), (0.0, 0.0, false));
        assert_eq!(neutral.4, OutputMode::Gamepad.route_flags());
        let moved = frames.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(moved.0 > 0.0);
        assert_eq!(moved.4, OutputMode::Gamepad.route_flags());
        drop(output);
    }

    #[test]
    fn fixed_backend_ignores_automatic_selection() {
        let output = established_output();
        output.select_backend(OutputMode::Gamepad);
        let state = output.mailbox.0.lock().unwrap();
        assert_eq!(state.route_flags, OutputMode::Vr.route_flags());
        assert!(!state.automatic);
    }

    #[test]
    fn stop_preempts_pending_movement_even_with_failed_neutral() {
        let mut output = established_output();
        output.submit(target(0.2));
        output.neutral();
        output.submit(target(0.8));
        let frames = start_writer(&mut output, |_| false);
        assert_eq!(next_frame(&frames), (0.0, 0.0, false, 1));
        drop(output);
        // The worker may have retried before drop acquired the lock; every
        // frame must still be neutral, and the worker must terminate.
        for frame in frames {
            assert_eq!((frame.0, frame.1, frame.2), (0.0, 0.0, false));
        }
    }
}

#[cfg(test)]
mod property_tests {
    use super::*;
    use proptest::prelude::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn written_frames_encode_inputs(
            x in -1.0f32..1.0,
            y in -1.0f32..1.0,
            sprint: bool,
            sequence in any::<u32>(),
            route_flags in any::<u32>(),
        ) {
            let dir = std::env::temp_dir().join(format!(
                "katwalk-output-prop-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir(&dir).unwrap();
            let path = dir.join("input");
            let mut files = OutputFiles::new(vec![path.clone()]);
            prop_assert!(files.write_at(Instant::now(), f64::from(x), f64::from(y), sprint, sequence, route_flags));
            let mut bytes = [0u8; INPUT_FRAME_BYTES];
            fs::File::open(&path).unwrap().read_exact_at(&mut bytes, 0).unwrap();
            prop_assert_eq!(f32::from_le_bytes(bytes[0..4].try_into().unwrap()), x);
            prop_assert_eq!(f32::from_le_bytes(bytes[4..8].try_into().unwrap()), y);
            prop_assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), route_flags | u32::from(sprint));
            prop_assert_eq!(u32::from_le_bytes(bytes[12..16].try_into().unwrap()), sequence);
            drop(files);
            fs::remove_dir_all(&dir).unwrap();
        }

        #[test]
        fn opening_existing_output_zeroes_arbitrary_stale_bytes(
            stale in prop::array::uniform16(any::<u8>()),
        ) {
            let dir = std::env::temp_dir().join(format!(
                "katwalk-output-stale-prop-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir(&dir).unwrap();
            let path = dir.join("input");
            fs::write(&path, stale).unwrap();
            let file = StickOutput::open_output_file(&path).unwrap();
            let mut bytes = [0xffu8; INPUT_FRAME_BYTES];
            assert_eq!(file.read_at(&mut bytes, 0).unwrap(), INPUT_FRAME_BYTES);
            prop_assert_eq!(bytes, [0u8; INPUT_FRAME_BYTES]);
            drop(file);
            fs::remove_dir_all(&dir).unwrap();
        }

        #[test]
        fn refresh_deadline_is_strictly_future_and_within_one_period(
            period_ms in 1u64..10,
            offset_ms in 0u64..50,
            observed_ms in 0u64..50,
            changed in any::<bool>(),
        ) {
            let base = Instant::now();
            let period = Duration::from_millis(period_ms);
            let next_refresh = base + Duration::from_millis(offset_ms);
            let observed_at = base + Duration::from_millis(observed_ms);
            let after_write = base + Duration::from_millis(observed_ms + offset_ms);
            let deadline = StickOutput::next_refresh_deadline(
                next_refresh,
                period,
                observed_at,
                after_write,
                changed,
            );
            prop_assert!(deadline > after_write);
            let anchor = if changed {
                observed_at.max(after_write)
            } else {
                next_refresh.max(after_write)
            };
            prop_assert!(deadline <= anchor + period);
        }
    }
}
