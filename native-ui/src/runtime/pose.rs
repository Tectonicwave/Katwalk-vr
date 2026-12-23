use super::*;

/// Track SteamVR and OpenXR pose freshness separately. Prefer OpenXR game space while it is live.
#[derive(Default)]
pub(super) struct VrPoseReaders {
    openxr: HmdYaw,
    openvr: HmdYaw,
}

impl VrPoseReaders {
    pub(super) fn poll_paths(&mut self, openxr: &Path, openvr: &Path, now: Instant) -> Option<f32> {
        self.openxr
            .poll_path(openxr, now)
            .or_else(|| self.openvr.poll_path(openvr, now))
    }
}

const POSE_IDENTITY_PERIOD: Duration = Duration::from_millis(250);
const POSE_REOPEN_PERIOD: Duration = Duration::from_millis(250);

struct PoseSource {
    file: File,
    device: u64,
    inode: u64,
    next_identity_check: Instant,
}

fn open_pose_source(path: &Path, now: Instant) -> std::io::Result<PoseSource> {
    if !trusted_shared_parent(path) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Pose directory is not owned by this user",
        ));
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;

    if !trusted_shared_file(&metadata) || metadata.len() < POSE_FRAME_BYTES as u64 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Pose source is not an owned complete regular file",
        ));
    }

    Ok(PoseSource {
        file,
        device: metadata.dev(),
        inode: metadata.ino(),
        next_identity_check: now + POSE_IDENTITY_PERIOD,
    })
}

/// Accept only changing, complete pose records; an unchanged sequence becomes stale.
#[derive(Default)]
pub(super) struct HmdYaw {
    last_seq: Option<u32>,
    last_change: Option<Instant>,
    connection: PoseConnection,
}

enum PoseConnection {
    Closed { retry_at: Option<Instant> },
    Open(PoseSource),
}

impl Default for PoseConnection {
    fn default() -> Self {
        Self::Closed { retry_at: None }
    }
}

impl HmdYaw {
    pub(super) fn poll_path(&mut self, path: &Path, now: Instant) -> Option<f32> {
        if !self.ensure_source(path, now) {
            return None;
        }
        let mut first = [0; POSE_FRAME_BYTES];
        let mut second = [0; POSE_FRAME_BYTES];
        let read = match &self.connection {
            PoseConnection::Open(source) => {
                source.file.read_exact_at(&mut first, 0).is_ok()
                    && source.file.read_exact_at(&mut second, 0).is_ok()
            }
            PoseConnection::Closed { .. } => return None,
        };
        if !read || first != second {
            if !read {
                self.last_seq = None;
                self.last_change = None;
                self.connection = PoseConnection::Closed {
                    retry_at: Some(now + POSE_REOPEN_PERIOD),
                };
            }

            return None;
        }

        self.observe(&first, now)
    }

    fn ensure_source(&mut self, path: &Path, now: Instant) -> bool {
        if let PoseConnection::Open(source) = &mut self.connection
            && now >= source.next_identity_check
        {
            source.next_identity_check = now + POSE_IDENTITY_PERIOD;
            let same = fs::symlink_metadata(path).ok().is_some_and(|metadata| {
                trusted_shared_file(&metadata)
                    && metadata.dev() == source.device
                    && metadata.ino() == source.inode
            });
            if !same {
                self.connection = PoseConnection::Closed { retry_at: None };
            }
        }
        if matches!(self.connection, PoseConnection::Open(_)) {
            return true;
        }
        if let PoseConnection::Closed { retry_at } = self.connection
            && retry_at.is_some_and(|at| now < at)
        {
            return false;
        }
        match open_pose_source(path, now) {
            Ok(source) => {
                self.connection = PoseConnection::Open(source);

                true
            }
            Err(_) => {
                self.connection = PoseConnection::Closed {
                    retry_at: Some(now + POSE_REOPEN_PERIOD),
                };
                self.last_seq = None;
                self.last_change = None;

                false
            }
        }
    }

    pub(super) fn observe(&mut self, bytes: &[u8], now: Instant) -> Option<f32> {
        if bytes.len() < POSE_FRAME_BYTES {
            *self = Self::default();

            return None;
        }

        let seq = u32::from_le_bytes(bytes[POSE_SEQUENCE_BYTES].try_into().ok()?);
        let valid = u32::from_le_bytes(bytes[POSE_VALID_BYTES].try_into().ok()?);

        if seq == 0 {
            *self = Self::default();

            return None;
        }
        if self
            .last_seq
            .replace(seq)
            .is_some_and(|previous| previous != seq)
        {
            self.last_change = Some(now);
        }
        // Do not treat an old shared-memory file at startup as active tracking.
        let age = now.saturating_duration_since(self.last_change?);

        if age > POSE_STALE_AFTER || valid == 0 {
            return None;
        }

        let yaw = f32::from_le_bytes(bytes[POSE_HMD_YAW_BYTES].try_into().ok()?);

        yaw.is_finite().then_some(yaw)
    }
}
