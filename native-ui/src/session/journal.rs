//! Loss-bounded nonblocking sensor-to-journal handoff. Disk work is owned by
//! a dedicated journal worker, never the receiver or display loop.
use super::accumulator::{CompletedSession, SessionAccumulator, WALK_GAP_MS};
use super::api::{LocalOnly, SessionSink};
use super::classifier::Calibration;
use super::outbox::Outbox;
use crate::activity::{self, Activity};
use crate::runtime::fitness_observer::VerifiedHidFrame;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

// Only the journal may construct these fragments from an admitted frame.
#[derive(Clone, Copy, Debug)]
pub struct ObservedInterval {
    start_ms: u64,
    end_ms: u64,
    count: u64,
    active_ms: u64,
}
impl ObservedInterval {
    pub fn parts(&self) -> (u64, u64, u64, u64) {
        (self.start_ms, self.end_ms, self.count, self.active_ms)
    }
}
enum Event {
    Frame(VerifiedHidFrame),
    Finish,
    Recover,
}
fn same_hour(a: u64, b: u64) -> bool {
    a / 1000 == b / 1000
        || (activity::hour(a / 1000) == activity::hour(b / 1000)
            && activity::date(a / 1000) == activity::date(b / 1000))
}

#[derive(Default)]
struct Pending {
    events: VecDeque<Event>,
    fault: Option<String>,
    stopping: bool,
}
type Queue = Arc<(Mutex<Pending>, Condvar)>;

#[derive(Clone)]
pub struct FitnessSink {
    queue: Queue,
}

impl FitnessSink {
    #[cfg(test)]
    pub(crate) fn detached() -> Self {
        Self {
            queue: Arc::new((Mutex::new(Pending::default()), Condvar::new())),
        }
    }

    #[cfg(test)]
    pub(crate) fn fault_message(&self) -> Option<String> {
        self.fault()
    }

    #[cfg(test)]
    pub(crate) fn queued_events(&self) -> usize {
        self.queue
            .0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .events
            .len()
    }

    pub fn fail(&self, message: &str) {
        let (lock, wake) = &*self.queue;
        let mut pending = lock.lock().unwrap_or_else(|p| p.into_inner());
        if pending.fault.is_none() {
            eprintln!("{message}");
            pending.fault = Some(message.into());
        }
        wake.notify_one();
    }

    pub fn push(&self, frame: VerifiedHidFrame) {
        self.enqueue(Event::Frame(frame));
    }

    pub fn finish(&self) {
        self.enqueue(Event::Finish);
    }

    fn enqueue(&self, event: Event) {
        let (lock, wake) = &*self.queue;
        let mut pending = lock.lock().unwrap_or_else(|p| p.into_inner());
        if pending.stopping || pending.fault.is_some() {
            return;
        }
        if pending.events.len() < 4096 {
            pending.events.push_back(event);
        } else {
            let message = "Fitness journal cannot keep up; tracking stopped rather than silently lose records.";
            eprintln!("{message}");
            pending.fault = Some(message.into());
        }
        wake.notify_one();
    }

    fn fault(&self) -> Option<String> {
        self.queue
            .0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .fault
            .clone()
    }
}

// Split observed coverage only at the existing calendar-hour boundary.
fn record_frame(activity: &mut Activity, frame: &VerifiedHidFrame) -> Result<(), String> {
    let (start_ms, end_ms, count, active_ms) = frame.interval();
    let mut delta = ObservedInterval {
        start_ms,
        end_ms,
        count,
        active_ms,
    };
    let last_ms = end_ms
        .checked_sub(1)
        .ok_or("Unrepresentable fitness time boundary")?;
    if !same_hour(start_ms, last_ms) {
        let boundary = start_ms
            .checked_div(1000)
            .and_then(|second| second.checked_add(1))
            .and_then(|second| second.checked_mul(1000))
            .ok_or("Unrepresentable fitness time boundary")?;
        if boundary >= end_ms || (active_ms != 0 && active_ms != end_ms - start_ms) {
            return Err("Unrepresentable fitness time boundary".into());
        }
        let first = ObservedInterval {
            end_ms: boundary,
            active_ms: if active_ms > 0 {
                boundary - start_ms
            } else {
                0
            },
            ..delta
        };
        activity.record_verified_interval(&first)?;
        delta.start_ms = boundary;
        delta.count = 0;
        delta.active_ms -= first.active_ms;
    }
    if delta.count != 0 || delta.active_ms != 0 {
        activity.record_verified_interval(&delta)?;
    }
    Ok(())
}

fn persist_completed(directory: &Path, record: &CompletedSession) -> Result<(), String> {
    let directory = directory.join("completed_observations");
    crate::secure_fs::create_shared_dir(&directory).map_err(|e| e.to_string())?;
    let path = directory.join(format!("{}-{}.json", record.start_ms, record.end_ms));
    let bytes = serde_json::to_vec_pretty(record).map_err(|e| e.to_string())?;
    crate::secure_fs::atomic_create(&path, &bytes, 0o600).map_err(|e| e.to_string())
}

fn finish_session(
    activity: &mut Activity,
    accumulator: &mut SessionAccumulator,
    calibration: &Option<Calibration>,
    outbox: &mut Outbox,
    recovered: &mut bool,
) -> Result<(), String> {
    if let Some(record) =
        std::mem::replace(accumulator, SessionAccumulator::new(calibration.clone())).finish()?
    {
        activity.flush_completed()?;
        if !*recovered {
            outbox.recover_existing()?;
            *recovered = true;
        }
        persist_completed(activity.directory(), &record)?;
        outbox.import_file(
            &activity
                .directory()
                .join("completed_observations")
                .join(format!("{}-{}.json", record.start_ms, record.end_ms)),
        )?;
    }
    Ok(())
}

pub struct ActivityView {
    pub profile: activity::Profile,
    pub sessions: Vec<activity::Session>,
    pub error: Option<String>,
    revision: u64,
}

pub struct FitnessJournal {
    data: Arc<Mutex<Activity>>,
    revision: Arc<AtomicU64>,
    sink: FitnessSink,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl FitnessJournal {
    pub fn new(activity: Activity) -> Self {
        Self::with_transport(activity, LocalOnly)
    }

    /// Install an optional delivery adapter owned by the journal worker.
    /// Construction is lazy; call recover for explicit startup recovery.
    /// The default uses LocalOnly. Adapters must be bounded, avoid UI work,
    /// and never automatically resend a record with uncertain acceptance.
    pub fn with_transport(
        activity: Activity,
        mut transport: impl SessionSink + Send + 'static,
    ) -> Self {
        let data = Arc::new(Mutex::new(activity));
        let revision = Arc::new(AtomicU64::new(1));
        let sink = FitnessSink {
            queue: Arc::new((Mutex::new(Pending::default()), Condvar::new())),
        };
        let worker_data = data.clone();
        let worker_revision = revision.clone();
        let worker_sink = sink.clone();
        let worker = thread::Builder::new()
            .name("katwalk-fitness-journal".into())
            .spawn(move || {
                let mut last_save = Instant::now();
                let mut last_event = Instant::now();
                let directory = worker_data
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .directory()
                    .to_owned();
                let mut calibration = None;
                let mut calibration_loaded = false;
                let mut outbox = Outbox::new(&directory);
                let mut recovered = false;
                let mut accumulator = SessionAccumulator::default();
                loop {
                    let (lock, wake) = &*worker_sink.queue;
                    let pending = lock.lock().unwrap_or_else(|p| p.into_inner());
                    let (mut pending, _) = wake
                        .wait_timeout_while(pending, Duration::from_millis(250), |p| {
                            p.events.is_empty() && !p.stopping
                        })
                        .unwrap_or_else(|p| p.into_inner());
                    let stopping = pending.stopping;
                    let events = std::mem::take(&mut pending.events);
                    let faulted = pending.fault.is_some();
                    drop(pending);
                    let mut changed = false;
                    let mut requested_recovery = false;
                    let before = outbox.entry_count();
                    if !events.is_empty()
                        || stopping
                        || last_event.elapsed().as_millis() >= u128::from(WALK_GAP_MS)
                        || last_save.elapsed() >= Duration::from_secs(10)
                    {
                        let mut activity = worker_data.lock().unwrap_or_else(|p| p.into_inner());
                        if faulted {
                            // A dropped/invalid input breaks provenance. Do not finalize.
                            accumulator = SessionAccumulator::default();
                        } else {
                            for event in events {
                                last_event = Instant::now();
                                let result = match event {
                                    Event::Recover => {
                                        requested_recovery = true;
                                        outbox.recover_existing().map(|()| recovered = true)
                                    }
                                    Event::Finish => finish_session(
                                        &mut activity,
                                        &mut accumulator,
                                        &calibration,
                                        &mut outbox,
                                        &mut recovered,
                                    ),
                                    Event::Frame(frame) => {
                                        if !calibration_loaded {
                                            calibration = match Calibration::load(&directory) {
                                                Ok(c) => c,
                                                Err(e) => {
                                                    eprintln!("{e}; gait remains unclassified");
                                                    None
                                                }
                                            };
                                            calibration_loaded = true;
                                            accumulator =
                                                SessionAccumulator::new(calibration.clone());
                                        }
                                        let close = if accumulator.gap_before(&frame) {
                                            finish_session(
                                                &mut activity,
                                                &mut accumulator,
                                                &calibration,
                                                &mut outbox,
                                                &mut recovered,
                                            )
                                        } else {
                                            Ok(())
                                        };
                                        close
                                            .and_then(|()| {
                                                accumulator.ingest_verified_frame(&frame)
                                            })
                                            .and_then(|()| record_frame(&mut activity, &frame))
                                    }
                                };
                                match result {
                                    Ok(()) => changed = true,
                                    Err(e) => {
                                        accumulator = SessionAccumulator::default();
                                        worker_sink
                                            .fail(&format!("Fitness recording stopped: {e}"));
                                        break;
                                    }
                                }
                            }
                            if (stopping
                                || last_event.elapsed().as_millis() >= u128::from(WALK_GAP_MS))
                                && worker_sink.fault().is_none()
                            {
                                last_event = Instant::now();
                                if let Err(e) = finish_session(
                                    &mut activity,
                                    &mut accumulator,
                                    &calibration,
                                    &mut outbox,
                                    &mut recovered,
                                ) {
                                    worker_sink.fail(&format!("Fitness completion rejected: {e}"));
                                }
                            }
                        }
                        if stopping || last_save.elapsed() >= Duration::from_secs(10) {
                            activity.flush();
                            last_save = Instant::now();
                            changed = true;
                        }
                    }
                    // Never hold the Activity mutex across an external handoff.
                    if (requested_recovery || outbox.entry_count() != before)
                        && worker_sink.fault().is_none()
                        && let Err(e) = outbox.poll(&mut transport)
                    {
                        worker_sink.fail(&format!("Session ledger handoff failed: {e}"));
                    }
                    if changed {
                        worker_revision.fetch_add(1, Ordering::Release);
                    }
                    if stopping {
                        break;
                    }
                }
            })
            .expect("start fitness journal worker");
        Self {
            data,
            revision,
            sink,
            worker: Mutex::new(Some(worker)),
        }
    }

    /// Explicit startup recovery, separate from constructing an idle journal.
    pub fn recover(&self) {
        self.sink.enqueue(Event::Recover);
    }

    pub fn sink(&self) -> FitnessSink {
        self.sink.clone()
    }

    pub fn view(&self) -> ActivityView {
        let data = self.data.lock().unwrap_or_else(|p| p.into_inner());
        ActivityView {
            profile: data.profile.clone(),
            sessions: data.sessions.clone(),
            error: self.sink.fault().or_else(|| data.error.clone()),
            revision: self.revision.load(Ordering::Acquire),
        }
    }

    pub fn refresh(&self, view: &mut ActivityView) {
        let revision = self.revision.load(Ordering::Acquire);
        let fault = self.sink.fault();
        if revision != view.revision {
            if let Ok(data) = self.data.try_lock() {
                *view = ActivityView {
                    profile: data.profile.clone(),
                    sessions: data.sessions.clone(),
                    error: fault.or_else(|| data.error.clone()),
                    revision,
                };
            }
        } else if fault.is_some() {
            view.error = fault;
        }
    }

    pub fn save_profile(&self, profile: activity::Profile) -> Result<(), String> {
        self.data
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .save_profile(profile)?;
        self.revision.fetch_add(1, Ordering::Release);
        Ok(())
    }

    pub fn shutdown(&self) {
        {
            let (lock, wake) = &*self.sink.queue;
            lock.lock().unwrap_or_else(|p| p.into_inner()).stopping = true;
            wake.notify_one();
        }
        if let Some(worker) = self.worker.lock().unwrap_or_else(|p| p.into_inner()).take()
            && worker.join().is_err()
        {
            self.sink.fail("Fitness journal worker failed.");
        }
    }
}

impl Drop for FitnessJournal {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fitness_boundary_overflow_is_rejected_without_panicking() {
        let dir =
            std::env::temp_dir().join(format!("katwalk-journal-overflow-{}", std::process::id()));
        let mut activity = Activity::load(dir.clone());
        assert!(record_frame(&mut activity, &VerifiedHidFrame::fixture(0, 0, 1, 0)).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
    #[test]
    fn idle_journal_and_empty_recovery_leave_storage_absent() {
        let dir =
            std::env::temp_dir().join(format!("katwalk-idle-journal-test-{}", std::process::id()));
        assert!(!dir.exists());
        let journal = FitnessJournal::new(Activity::load(dir.clone()));
        let _ = journal.view();
        journal.recover();
        journal.sink().finish();
        journal.shutdown();
        assert!(journal.view().error.is_none());
        assert!(!dir.exists());
        drop(journal);
        assert!(!dir.exists());
    }

    #[test]
    fn queue_overflow_latches_fault_and_rejects_later_enqueue() {
        let sink = FitnessSink::detached();
        let frame = || VerifiedHidFrame::fixture(0, 1, 0, 0);
        for _ in 0..4096 {
            sink.push(frame());
        }
        assert!(sink.fault_message().is_none());
        assert_eq!(
            sink.queue.0.lock().unwrap().events.len(),
            4096,
            "queue must hold exactly 4096 events"
        );
        sink.push(frame());
        let fault = sink.fault_message();
        assert!(
            fault
                .as_deref()
                .unwrap_or_default()
                .contains("cannot keep up"),
            "unexpected fault: {fault:?}"
        );
        sink.push(frame());
        sink.finish();
        assert_eq!(sink.queue.0.lock().unwrap().events.len(), 4096);
        assert_eq!(sink.fault_message(), fault);
    }

    #[test]
    fn stopping_blocks_enqueue_and_shutdown_drains_queued_frames() {
        let sink = FitnessSink::detached();
        sink.queue.0.lock().unwrap().stopping = true;
        sink.push(VerifiedHidFrame::fixture(0, 1, 0, 0));
        sink.finish();
        assert!(sink.queue.0.lock().unwrap().events.is_empty());

        let dir =
            std::env::temp_dir().join(format!("katwalk-journal-drain-test-{}", std::process::id()));
        assert!(!dir.exists());
        let journal = FitnessJournal::new(Activity::load(dir.clone()));
        let live_sink = journal.sink();
        let start = 1796990000000;
        for i in 0..6 {
            let t = start + i * 200;
            live_sink.push(VerifiedHidFrame::fixture(
                t,
                t + 200,
                u32::from(i % 2 == 0),
                200,
            ));
        }
        journal.shutdown();
        let reloaded = Activity::load(dir.clone());
        assert_eq!(reloaded.sessions.len(), 1);
        assert_eq!(reloaded.sessions[0].steps, 3.0);
        assert!(journal.view().error.is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn producer_drains_and_persists_without_ui_sampling() {
        let dir = std::env::temp_dir().join(format!(
            "katwalk-fitness-journal-test-{}",
            std::process::id()
        ));
        assert!(!dir.exists());
        let journal = FitnessJournal::new(Activity::load(dir.clone()));
        let sink = journal.sink();
        // Two reports in an actual local hour, one step at the end.
        let start = 1796990000000;
        for i in 0..6 {
            let t = start + i * 200;
            sink.push(VerifiedHidFrame::fixture(
                t,
                t + 200,
                u32::from(i % 2 == 0),
                200,
            ));
        }
        sink.finish();
        journal.shutdown();
        let reloaded = Activity::load(dir.clone());
        assert_eq!(reloaded.sessions.len(), 1);
        assert_eq!(reloaded.sessions[0].steps, 3.0);
        assert_eq!(reloaded.sessions[0].seconds, 1.2);
        assert!((reloaded.sessions[0].distance_km.unwrap() - 0.0021).abs() < 1e-12);
        assert!((reloaded.sessions[0].calories_kcal.unwrap() - 0.216).abs() < 1e-12);
        let completed = dir
            .join("completed_observations")
            .join(format!("{start}-{}.json", start + 1200));
        let record: serde_json::Value =
            serde_json::from_slice(&std::fs::read(completed).unwrap()).unwrap();
        assert_eq!(record["step_count"], 3);
        let hardware = &record["hardware_identity"];
        assert_eq!(hardware["receiver_sn"], "test-only");
        for field in [
            "left_sensor_sn",
            "right_sensor_sn",
            "waist_sensor_sn",
            "firmware_version",
            "device_type",
            "vehicle_hub",
        ] {
            assert!(hardware.get(field).is_some_and(serde_json::Value::is_null));
        }
        assert_eq!(record["walking_steps"], 0);
        assert_eq!(record["unclassified_steps"], 3);
        let ledger: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.join("session_outbox/ledger.json")).unwrap())
                .unwrap();
        let entries = ledger["entries"].as_object().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries.values().next().unwrap()["state"], "Pending");
        let ledger_path = dir.join("session_outbox/ledger.json");
        let original = std::fs::read(&ledger_path).unwrap();
        let restarted = FitnessJournal::new(Activity::load(dir.clone()));
        restarted.recover();
        restarted.shutdown();
        assert!(restarted.view().error.is_none());
        assert_eq!(std::fs::read(&ledger_path).unwrap(), original);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
