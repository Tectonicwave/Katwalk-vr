use super::*;

pub(super) fn effective_uid() -> u32 {
    // SAFETY: geteuid takes no arguments and does not dereference memory.
    unsafe { libc::geteuid() }
}

pub(super) fn trusted_directory(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;

    metadata.is_dir()
        && ((metadata.uid() == effective_uid() && metadata.mode() & 0o022 == 0)
            || (metadata.uid() == 0 && metadata.mode() & 0o1000 != 0))
}

pub(super) fn trusted_shared_parent(path: &Path) -> bool {
    path.parent()
        .and_then(|parent| fs::symlink_metadata(parent).ok())
        .is_some_and(|metadata| trusted_directory(&metadata))
}

pub(super) fn owned_regular_file(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;

    metadata.is_file() && metadata.nlink() == 1 && metadata.uid() == effective_uid()
}

pub(super) fn trusted_shared_file(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;

    owned_regular_file(metadata) && metadata.mode() & 0o022 == 0
}

pub(super) fn create_shared_dir(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};

    match fs::DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(path)
    {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "runtime directory must not be a symlink or non-directory",
        ));
    }
    if metadata.uid() == effective_uid() && metadata.mode() & 0o022 != 0 {
        let mode = metadata.mode() & 0o777 & !0o022;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    } else if !trusted_directory(&metadata) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "runtime directory must be owned by this user",
        ));
    }

    Ok(())
}

pub(super) fn publish_state(path: &Path, live: &LiveState) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(live).map_err(std::io::Error::other)?;
    create_shared_dir(path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "state path has no parent")
    })?)?;
    static NEXT_SNAPSHOT: AtomicU64 = AtomicU64::new(0);
    let sequence = NEXT_SNAPSHOT.fetch_add(1, Ordering::Relaxed);
    let temp = path.with_extension(format!("json.tmp.{}.{sequence}", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temp)?;
    let result = (|| {
        file.write_all(&bytes)?;
        drop(file);

        fs::rename(&temp, path)
    })();

    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }

    result
}

// Keep only the latest display snapshot so slow filesystem writes cannot queue stale state or block
// the HID reader.
const STATE_DISPLAY_PERIOD: Duration = Duration::from_millis(16);

#[derive(Default)]
pub(super) struct PendingState {
    latest: Option<LiveState>,
    urgent: bool,
    stopping: bool,
}

pub(super) struct StatePublisher {
    queue: Arc<(Mutex<PendingState>, Condvar)>,
    worker: Option<thread::JoinHandle<()>>,
}

impl StatePublisher {
    pub(super) fn new(path: PathBuf) -> Self {
        let queue = Arc::new((Mutex::new(PendingState::default()), Condvar::new()));
        let worker_queue = Arc::clone(&queue);
        let worker = thread::Builder::new()
            .name("katwalk-state".into())
            .spawn(move || {
                let (lock, wake) = &*worker_queue;
                let mut next = Instant::now();
                let mut fault = false;
                let mut pending = lock.lock().unwrap_or_else(|p| p.into_inner());

                loop {
                    if pending.latest.is_some()
                        && (pending.urgent || pending.stopping || Instant::now() >= next)
                    {
                        let live = pending.latest.take().unwrap();
                        pending.urgent = false;
                        drop(pending);

                        match publish_state(&path, &live) {
                            Ok(()) => {
                                if fault {
                                    eprintln!("Display state publication recovered");
                                }

                                fault = false;
                            }
                            Err(error) => {
                                if !fault {
                                    eprintln!("Display state publication failed: {error}");
                                }

                                fault = true;
                            }
                        }

                        next = Instant::now() + STATE_DISPLAY_PERIOD;
                        pending = lock.lock().unwrap_or_else(|p| p.into_inner());
                    } else if pending.stopping {
                        break;
                    } else if pending.latest.is_some() {
                        let wait = next.saturating_duration_since(Instant::now());
                        pending = wake
                            .wait_timeout(pending, wait)
                            .unwrap_or_else(|p| p.into_inner())
                            .0;
                    } else {
                        pending = wake.wait(pending).unwrap_or_else(|p| p.into_inner());
                    }
                }
            })
            .expect("start display state publisher");

        Self {
            queue,
            worker: Some(worker),
        }
    }

    pub(super) fn submit(&self, live: &LiveState, urgent: bool) {
        let (lock, wake) = &*self.queue;
        let mut pending = lock.lock().unwrap_or_else(|p| p.into_inner());
        pending.latest = Some(live.clone());
        pending.urgent |= urgent;
        wake.notify_one();
    }
}

impl Drop for StatePublisher {
    fn drop(&mut self) {
        let (lock, wake) = &*self.queue;
        {
            let mut pending = lock.lock().unwrap_or_else(|p| p.into_inner());
            pending.stopping = true;
            wake.notify_one();
        }
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            eprintln!("Display state publisher failed");
        }
    }
}

#[derive(Default)]
pub(super) struct GameScanState {
    appid: Option<String>,
    stopping: bool,
}

pub(super) struct GameScan {
    shared: Arc<(Mutex<GameScanState>, Condvar)>,
    custom: Arc<RwLock<Option<String>>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl GameScan {
    pub(super) fn new(games: Arc<Vec<Game>>, custom: Arc<RwLock<Option<String>>>) -> Self {
        let shared = Arc::new((Mutex::new(GameScanState::default()), Condvar::new()));
        let worker_shared = Arc::clone(&shared);
        let worker = thread::Builder::new()
            .name("katwalk-games".into())
            .spawn(move || {
                let (lock, wake) = &*worker_shared;

                loop {
                    // Never hold the shared lock during a /proc filesystem scan.
                    let appid = steam::detect_running(&games);
                    let mut state = lock.lock().unwrap_or_else(|p| p.into_inner());
                    state.appid = appid;
                    let result = wake
                        .wait_timeout_while(state, Duration::from_secs(2), |s| !s.stopping)
                        .unwrap_or_else(|p| p.into_inner());

                    if result.0.stopping {
                        break;
                    }
                }
            })
            .expect("start game detection worker");

        Self {
            shared,
            custom,
            worker: Some(worker),
        }
    }

    pub(super) fn current(&self) -> Option<String> {
        let appid = self
            .shared
            .0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .appid
            .clone();

        appid.or_else(|| self.custom.read().ok().and_then(|game| game.clone()))
    }
}

impl Drop for GameScan {
    fn drop(&mut self) {
        let (lock, wake) = &*self.shared;
        {
            let mut state = lock.lock().unwrap_or_else(|p| p.into_inner());
            state.stopping = true;
            wake.notify_one();
        }
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            eprintln!("Game detection worker failed");
        }
    }
}

pub(super) fn take_xr_recenter(path: &std::path::Path) -> bool {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return false;
    };
    if !trusted_shared_file(&metadata) {
        return false;
    }

    let recent = metadata
        .modified()
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age <= RECENTER_NOTIFICATION_MAX_AGE);

    fs::remove_file(path).is_ok() && recent
}
