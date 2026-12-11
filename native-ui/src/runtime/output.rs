//! Timed publication of the latest valid movement command.

use super::RateMeter;
use crate::store::{MAX_OUTPUT_REFRESH_HZ, MIN_OUTPUT_REFRESH_HZ};
use std::fs::{self, File, OpenOptions};
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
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
const GAMEPAD_ROUTE_FLAG: u32 = 1u32 << 31;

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

#[derive(Default)]
pub(super) struct OutputMailbox {
    current: Option<MotionTarget>,
    generation: u64,
    stopping: bool,
}

pub(super) struct StickOutput {
    pub(super) mailbox: Arc<(Mutex<OutputMailbox>, Condvar)>,
    pub(super) rate: Arc<AtomicU16>,
    pub(super) worker: Option<thread::JoinHandle<()>>,
}

impl StickOutput {
    pub(super) fn new() -> Self {
        let mut files = Self::open_output_files();

        let route_flags = match std::env::var("KATWALK_OUTPUT_MODE") {
            Ok(mode) if mode == "gamepad" => GAMEPAD_ROUTE_FLAG,
            Ok(mode) if mode == "vr" => 0,
            Err(std::env::VarError::NotPresent) => 0,
            _ => {
                eprintln!("Invalid KATWALK_OUTPUT_MODE; movement output disabled");
                files.clear();

                0
            }
        };
        let mailbox = Arc::new((Mutex::new(OutputMailbox::default()), Condvar::new()));
        let rate = Arc::new(AtomicU16::new(0));
        let worker_mailbox = Arc::clone(&mailbox);
        let worker_rate = Arc::clone(&rate);
        let worker = thread::Builder::new()
            .name("katwalk-output".into())
            .spawn(move || Self::deliver(files, worker_mailbox, worker_rate, route_flags))
            .expect("start movement output thread");

        Self {
            mailbox,
            rate,
            worker: Some(worker),
        }
    }

    fn open_output_files() -> Vec<(File, bool)> {
        let mut paths = Vec::new();

        if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
            paths.push(PathBuf::from(runtime).join("katwalk/input"));
        }

        paths.push(PathBuf::from("/tmp/katwalk/input"));
        paths.sort();
        paths.dedup();
        let mut files = Vec::new();

        for path in paths {
            if let Some(parent) = path.parent()
                && let Err(error) = fs::create_dir_all(parent)
            {
                eprintln!("Movement output directory {}: {error}", parent.display());

                continue;
            }
            match Self::open_output_file(&path) {
                Ok(file) => files.push((file, false)),
                Err(error) => eprintln!("Movement output {}: {error}", path.display()),
            }
        }

        files
    }

    pub(super) fn open_output_file(path: &Path) -> std::io::Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        let metadata = file.metadata()?;

        // Never resize or publish through a special file, symlink, or shared hard link.
        if !metadata.is_file()
            || metadata.nlink() != 1
            || metadata.uid() != unsafe { libc::geteuid() }
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "movement output must be a regular, singly linked file owned by this user",
            ));
        }

        file.set_len(INPUT_FRAME_BYTES as u64)?;

        Ok(file)
    }

    pub(super) fn submit(&self, target: MotionTarget) {
        let (lock, wake) = &*self.mailbox;
        let mut state = lock.lock().unwrap_or_else(|p| p.into_inner());
        state.current = Some(target);
        state.generation = state.generation.wrapping_add(1);
        wake.notify_one();
    }

    pub(super) fn neutral(&self) {
        let (lock, wake) = &*self.mailbox;
        let mut state = lock.lock().unwrap_or_else(|p| p.into_inner());

        if state.current.take().is_some() {
            state.generation = state.generation.wrapping_add(1);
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

    fn write_frame(
        files: &mut [(File, bool)],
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
        let mut all_written = !files.is_empty();

        for (file, had_error) in files {
            match Self::write_frame_once(file, &frame) {
                Ok(()) => {
                    if *had_error {
                        eprintln!("Movement output recovered");
                    }

                    *had_error = false;
                }
                Err(error) => {
                    all_written = false;
                    if !*had_error {
                        eprintln!("Movement output write: {error}");
                    }

                    *had_error = true;
                }
            }
        }

        all_written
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
        mut files: Vec<(File, bool)>,
        mailbox: Arc<(Mutex<OutputMailbox>, Condvar)>,
        rate: Arc<AtomicU16>,
        route_flags: u32,
    ) {
        let (lock, wake) = &*mailbox;
        let mut state = lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut published_generation = u64::MAX;
        let mut next_refresh = Instant::now();
        let mut sequence = 0u32;
        let mut rate_meter = RateMeter::default();
        let mut previous_refresh_hz = None;

        loop {
            let now = Instant::now();

            if state.stopping {
                Self::write_frame(
                    &mut files,
                    0.0,
                    0.0,
                    false,
                    sequence.wrapping_add(1),
                    route_flags,
                );
                rate.store(0, Ordering::Release);

                return;
            }

            if state.current.is_some_and(|target| now >= target.expires) {
                state.current = None;
                state.generation = state.generation.wrapping_add(1);
            }

            let target_changed = published_generation != state.generation;
            let refresh_period = state.current.and_then(MotionTarget::period);

            if target_changed || (refresh_period.is_some() && now >= next_refresh) {
                published_generation = state.generation;
                let (x, y, sprint) = if let Some(target) = state.current {
                    target.value(now)
                } else {
                    (0.0, 0.0, false)
                };

                sequence = sequence.wrapping_add(1);
                // Hold the lock through publication so an old target cannot follow an accepted
                // neutral command.
                let frame_written =
                    Self::write_frame(&mut files, x, y, sprint, sequence, route_flags);

                let refresh_hz = state.current.and_then(|target| target.refresh_hz);

                if refresh_hz != previous_refresh_hz {
                    rate_meter = RateMeter::default();
                    previous_refresh_hz = refresh_hz;
                }

                if frame_written && state.current.is_some() {
                    rate_meter.observe(Instant::now());
                    rate.store(rate_meter.hz(Instant::now()), Ordering::Release);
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
                let deadline = if target.period().is_some() {
                    next_refresh.min(target.expires)
                } else {
                    target.expires
                };
                let wait_duration = deadline.saturating_duration_since(Instant::now());
                state = wake
                    .wait_timeout(state, wait_duration)
                    .unwrap_or_else(|p| p.into_inner())
                    .0;
            } else {
                state = wake.wait(state).unwrap_or_else(|p| p.into_inner());
                next_refresh = Instant::now();
            }
        }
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
