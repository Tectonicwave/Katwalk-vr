//! KatPoses shared-memory reader and recenter event tracking.
use crate::secure_fs::{trusted_shared_file, trusted_shared_parent};
use std::fs::{self, File, OpenOptions};
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::time::{Duration, Instant};

pub(super) const POSE_FRAME_BYTES: usize = 168;
const SEQUENCE_RANGE: std::ops::Range<usize> = 0..4;
const VALID_RANGE: std::ops::Range<usize> = 4..8;
const YAW_RANGE: std::ops::Range<usize> = 160..164;
const RECENTER_RANGE: std::ops::Range<usize> = 164..168;
const _: () = {
    assert!(POSE_FRAME_BYTES == 168);
    assert!(SEQUENCE_RANGE.start == 0 && SEQUENCE_RANGE.end == 4);
    assert!(VALID_RANGE.start == 4 && VALID_RANGE.end == 8);
    assert!(YAW_RANGE.start == 160 && YAW_RANGE.end == 164);
    assert!(RECENTER_RANGE.start == 164 && RECENTER_RANGE.end == 168);
};
const POSE_STALE_AFTER: Duration = Duration::from_secs(2);
const POSE_IDENTITY_PERIOD: Duration = Duration::from_millis(250);
const POSE_REOPEN_PERIOD: Duration = Duration::from_millis(250);

fn u32_at(bytes: &[u8; POSE_FRAME_BYTES], range: std::ops::Range<usize>) -> u32 {
    u32::from_le_bytes(bytes[range].try_into().expect("four-byte pose field"))
}

fn f32_at(bytes: &[u8; POSE_FRAME_BYTES], range: std::ops::Range<usize>) -> f32 {
    f32::from_le_bytes(bytes[range].try_into().expect("four-byte pose field"))
}

#[cfg(test)]
fn put_u32(bytes: &mut [u8; POSE_FRAME_BYTES], range: std::ops::Range<usize>, value: u32) {
    bytes[range].copy_from_slice(&value.to_le_bytes());
}

#[derive(Clone, Copy, Debug)]
pub(super) struct PoseFrame {
    pub(super) seq: u32,
    pub(super) hmd_valid: bool,
    pub(super) yaw: f32,
    pub(super) recenter_seq: u32,
}

impl PoseFrame {
    fn decode(bytes: &[u8]) -> Option<Self> {
        let frame: &[u8; POSE_FRAME_BYTES] = bytes.get(..POSE_FRAME_BYTES)?.try_into().ok()?;
        Some(Self {
            seq: u32_at(frame, SEQUENCE_RANGE),
            hmd_valid: u32_at(frame, VALID_RANGE) != 0,
            yaw: f32_at(frame, YAW_RANGE),
            recenter_seq: u32_at(frame, RECENTER_RANGE),
        })
    }

    #[cfg(test)]
    pub(super) fn encode(&self) -> [u8; POSE_FRAME_BYTES] {
        let mut bytes = [0u8; POSE_FRAME_BYTES];
        put_u32(&mut bytes, SEQUENCE_RANGE, self.seq);
        put_u32(&mut bytes, VALID_RANGE, u32::from(self.hmd_valid));
        bytes[YAW_RANGE].copy_from_slice(&self.yaw.to_le_bytes());
        put_u32(&mut bytes, RECENTER_RANGE, self.recenter_seq);
        bytes
    }

    #[cfg(test)]
    pub(super) fn update_progress(bytes: &mut [u8; POSE_FRAME_BYTES], seq: u32, recenter_seq: u32) {
        put_u32(bytes, SEQUENCE_RANGE, seq);
        put_u32(bytes, RECENTER_RANGE, recenter_seq);
    }
}

#[derive(Default)]
struct RecenterTracker {
    last: Option<u32>,
}

impl RecenterTracker {
    fn observe(&mut self, sequence: u32) -> bool {
        let trigger = self.last.is_some_and(|previous| sequence > previous);
        self.last = Some(sequence);
        trigger
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct PoseReadout {
    pub(super) yaw: Option<f32>,
    pub(super) recenter: bool,
}

/// Track SteamVR and OpenXR pose freshness separately. Prefer OpenXR game space while it is live.
#[derive(Default)]
pub(super) struct VrPoseReaders {
    openxr: HmdYaw,
    openvr: HmdYaw,
}

impl VrPoseReaders {
    pub(super) fn poll_paths(&mut self, openxr: &Path, openvr: &Path, now: Instant) -> PoseReadout {
        let primary = self.openxr.poll_path(openxr, now);
        if primary.yaw.is_some() {
            return primary;
        }
        let fallback = self.openvr.poll_path(openvr, now);
        PoseReadout {
            yaw: fallback.yaw,
            recenter: primary.recenter || fallback.recenter,
        }
    }
}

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
    recenter: RecenterTracker,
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
    pub(super) fn poll_path(&mut self, path: &Path, now: Instant) -> PoseReadout {
        if !self.ensure_source(path, now) {
            return PoseReadout::default();
        }
        let mut first = [0; POSE_FRAME_BYTES];
        let mut second = [0; POSE_FRAME_BYTES];
        let read = match &self.connection {
            PoseConnection::Open(source) => {
                source.file.read_exact_at(&mut first, 0).is_ok()
                    && source.file.read_exact_at(&mut second, 0).is_ok()
            }
            PoseConnection::Closed { .. } => return PoseReadout::default(),
        };
        if !read || first != second {
            if !read {
                self.last_seq = None;
                self.last_change = None;
                self.connection = PoseConnection::Closed {
                    retry_at: Some(now + POSE_REOPEN_PERIOD),
                };
            }

            return PoseReadout::default();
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

    pub(super) fn observe(&mut self, bytes: &[u8], now: Instant) -> PoseReadout {
        let Some(frame) = PoseFrame::decode(bytes) else {
            *self = Self::default();

            return PoseReadout::default();
        };
        if frame.seq == 0 {
            *self = Self::default();

            return PoseReadout::default();
        }
        let recenter = self.recenter.observe(frame.recenter_seq);
        if self
            .last_seq
            .replace(frame.seq)
            .is_some_and(|previous| previous != frame.seq)
        {
            self.last_change = Some(now);
        }
        // Do not treat an old shared-memory file at startup as active tracking.
        let Some(last_change) = self.last_change else {
            return PoseReadout {
                yaw: None,
                recenter,
            };
        };
        let age = now.saturating_duration_since(last_change);
        if age > POSE_STALE_AFTER || !frame.hmd_valid {
            return PoseReadout {
                yaw: None,
                recenter,
            };
        }
        PoseReadout {
            yaw: frame.yaw.is_finite().then_some(frame.yaw),
            recenter,
        }
    }
}
