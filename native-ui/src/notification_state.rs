//! Local presentation state for public KAT announcements only.
//! No network, account identifiers, message content, or server actions.
//! One app-owned writer per path. The caller supplies a trusted local path
//! and passes exact IDs from the verified public announcement catalogue.
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const HEADER: &str = "v1";
const MAX_ID_BYTES: usize = 256;
const MAX_ENTRIES: usize = 4096;
const MAX_FILE_BYTES: usize = 1024 * 1024;
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NotificationStatus {
    #[default]
    Visible,
    Archived,
    Hidden,
}

pub struct NotificationState {
    path: PathBuf,
    entries: BTreeMap<String, NotificationStatus>,
    original: Option<Vec<u8>>,
    writable: bool,
    error: Option<String>,
}

impl NotificationState {
    /// Read only. Missing file means all announcements are visible.
    /// Malformed, oversized or inaccessible files are preserved and edits
    /// disabled until the caller explicitly reloads a repaired file.
    pub fn load(path: impl Into<PathBuf>) -> Self {
        let mut state = Self {
            path: path.into(),
            entries: BTreeMap::new(),
            original: None,
            writable: true,
            error: None,
        };
        match read_file(&state.path) {
            Ok(None) => {}
            Ok(Some(bytes)) => match parse(&bytes) {
                Ok(entries) => {
                    state.entries = entries;
                    state.original = Some(bytes);
                }
                Err(error) => state.block(error),
            },
            Err(_) => state.block("Announcement state could not be read; original preserved."),
        }
        state
    }

    /// Exact string lookup; no normalization, coercion, or title matching.
    pub fn status(&self, id: &str) -> NotificationStatus {
        self.entries.get(id).copied().unwrap_or_default()
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn archive(&mut self, id: &str) -> Result<(), String> {
        self.set_status(id, NotificationStatus::Archived)
    }

    pub fn restore(&mut self, id: &str) -> Result<(), String> {
        self.set_status(id, NotificationStatus::Visible)
    }

    /// Local hide, not deletion. Restore also works for hidden IDs.
    pub fn hide(&mut self, id: &str) -> Result<(), String> {
        self.set_status(id, NotificationStatus::Hidden)
    }

    /// Persist only an explicitly selected state. No-op changes never write.
    /// A pre-commit error leaves both stored and in-memory state unchanged.
    pub fn set_status(&mut self, id: &str, status: NotificationStatus) -> Result<(), String> {
        if !self.writable {
            return Err(self.error.clone().unwrap_or_else(|| {
                "Announcement state is read-only; reload after repair.".into()
            }));
        }
        if !valid_id(id) {
            return self.fail("Invalid announcement ID.");
        }
        if self.status(id) == status {
            return Ok(());
        }

        let mut entries = self.entries.clone();
        match status {
            NotificationStatus::Visible => {
                entries.remove(id);
            }
            _ => {
                entries.insert(id.to_owned(), status);
            }
        }
        let bytes = match serialize(&entries) {
            Ok(bytes) => bytes,
            Err(error) => return self.fail(error),
        };

        // Avoid overwriting an externally edited or newly malformed file.
        // The application owns the path; this is not multi-writer locking.
        if !matches!(read_file(&self.path), Ok(current) if current == self.original) {
            let message = "Announcement state changed or could not be read; reload before editing.";
            self.block(message);
            return Err(message.into());
        }
        match save(&self.path, &bytes, self.original.as_deref()) {
            Ok(directory_synced) => {
                self.entries = entries;
                self.original = Some(bytes);
                // Rename already committed: keep memory aligned with disk.
                // Report an fsync failure without falsely claiming rollback.
                self.error = (!directory_synced).then(|| {
                    "Announcement state saved, but directory durability could not be confirmed."
                        .into()
                });
                Ok(())
            }
            Err(_) => self.fail("Announcement state save failed; original preserved."),
        }
    }

    fn block(&mut self, message: impl Into<String>) {
        self.writable = false;
        self.error = Some(message.into());
    }

    fn fail(&mut self, message: impl Into<String>) -> Result<(), String> {
        let message = message.into();
        self.error = Some(message.clone());
        Err(message)
    }
}

fn valid_id(id: &str) -> bool {
    !id.trim().is_empty() && id.len() <= MAX_ID_BYTES && !id.chars().any(char::is_control)
}

fn read_file(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid state file",
        ));
    }
    let mut bytes = Vec::new();
    file.take((MAX_FILE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "oversized state file",
        ));
    }
    Ok(Some(bytes))
}

fn parse(bytes: &[u8]) -> Result<BTreeMap<String, NotificationStatus>, &'static str> {
    const INVALID: &str = "Invalid announcement state; original preserved.";
    if bytes.len() > MAX_FILE_BYTES {
        return Err(INVALID);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| INVALID)?;
    // Split on LF explicitly so CR cannot silently alter an exact ID.
    let mut lines = text.strip_suffix('\n').ok_or(INVALID)?.split('\n');
    if lines.next() != Some(HEADER) {
        return Err(INVALID);
    }
    let mut entries = BTreeMap::new();
    for line in lines {
        let (tag, id) = line.split_once('\t').ok_or(INVALID)?;
        let status = match tag {
            "archived" => NotificationStatus::Archived,
            "hidden" => NotificationStatus::Hidden,
            _ => return Err(INVALID),
        };
        if !valid_id(id)
            || entries.len() >= MAX_ENTRIES
            || entries.insert(id.to_owned(), status).is_some()
        {
            return Err(INVALID);
        }
    }
    Ok(entries)
}

fn serialize(entries: &BTreeMap<String, NotificationStatus>) -> Result<Vec<u8>, &'static str> {
    if entries.len() > MAX_ENTRIES {
        return Err("Announcement state entry limit reached.");
    }
    let mut bytes = format!("{HEADER}\n").into_bytes();
    for (id, status) in entries {
        let tag = match status {
            NotificationStatus::Archived => "archived",
            NotificationStatus::Hidden => "hidden",
            NotificationStatus::Visible => return Err("Invalid stored announcement status."),
        };
        if !valid_id(id) {
            return Err("Invalid announcement ID.");
        }
        let line = format!("{tag}\t{id}\n");
        if bytes.len() + line.len() > MAX_FILE_BYTES {
            return Err("Announcement state size limit reached.");
        }
        bytes.extend_from_slice(line.as_bytes());
    }
    Ok(bytes)
}

/// Commit an exclusive, private same-directory temporary file by rename.
/// The old destination is never opened for writing. On error before rename,
/// remove only our own temporary file. The trusted parent is caller-owned.
fn save(path: &Path, bytes: &[u8], expected: Option<&[u8]>) -> io::Result<bool> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if path.file_name().is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "missing file name",
        ));
    }
    fs::create_dir_all(parent)?;
    let directory = File::open(parent)?;
    let (temp, mut file) = loop {
        let seq = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let temp = parent.join(format!(
            ".kat-announcement-state.{}.{seq}.tmp",
            std::process::id()
        ));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
        {
            Ok(file) => break (temp, file),
            // Never touch a pre-existing temporary path.
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };
    let commit = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        if read_file(path)?.as_deref() != expected {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "state changed before commit",
            ));
        }
        fs::rename(&temp, path)
    })();
    if let Err(error) = commit {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    Ok(directory.sync_all().is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            loop {
                let path = std::env::temp_dir().join(format!(
                    "kat-announcement-state-test-{}-{}",
                    std::process::id(),
                    NEXT_TEMP.fetch_add(1, Ordering::Relaxed),
                ));
                match fs::create_dir(&path) {
                    Ok(()) => return Self(path),
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(e) => panic!("fixture creation failed: {e}"),
                }
            }
        }

        fn path(&self) -> PathBuf {
            self.0.join("announcements.tsv")
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).expect("remove test fixture");
        }
    }

    #[test]
    fn exact_ids_archive_hide_and_restore_roundtrip() {
        let fixture = Fixture::new();
        let path = fixture.path();
        let mut state = NotificationState::load(&path);
        assert!(!path.exists());
        assert_eq!(state.status("001"), NotificationStatus::Visible);
        state.restore("001").unwrap();
        assert!(!path.exists());
        state.archive("001").unwrap();
        state.hide("1").unwrap();
        state.archive(" ID α ").unwrap();
        assert_eq!(state.status("ID α"), NotificationStatus::Visible);
        assert_eq!(state.status("001"), NotificationStatus::Archived);
        assert_eq!(state.status("1"), NotificationStatus::Hidden);
        let mut reloaded = NotificationState::load(&path);
        assert!(reloaded.error().is_none());
        assert_eq!(reloaded.status(" ID α "), NotificationStatus::Archived);
        assert_eq!(reloaded.status("1"), NotificationStatus::Hidden);
        reloaded.restore("1").unwrap();
        reloaded.restore("001").unwrap();
        reloaded.restore(" ID α ").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"v1\n");
        assert_eq!(
            NotificationState::load(&path).status("001"),
            NotificationStatus::Visible
        );
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(fs::read_dir(&fixture.0).unwrap().count(), 1);
    }

    #[test]
    fn malformed_and_oversized_files_preserved() {
        let fixture = Fixture::new();
        let path = fixture.path();
        for bad in [
            b"v2\n".to_vec(),
            b"v1\narchived\t1\nhidden\t1\n".to_vec(),
            b"v1\ndeleted\t1\n".to_vec(),
            b"v1\narchived\t1\r\n".to_vec(),
            b"v1\narchived\t\xff\n".to_vec(),
            b"v1\narchived\t1".to_vec(),
            vec![b'x'; MAX_FILE_BYTES + 1],
        ] {
            fs::write(&path, &bad).unwrap();
            let mut state = NotificationState::load(&path);
            assert!(state.error().is_some());
            assert!(state.archive("new").is_err());
            assert_eq!(fs::read(&path).unwrap(), bad);
        }
    }

    #[test]
    fn invalid_ids_and_capacity_fail_without_modification() {
        let fixture = Fixture::new();
        let path = fixture.path();
        let mut state = NotificationState::load(&path);
        for id in [
            "",
            " ",
            "bad\tID",
            "bad\nID",
            "bad\0ID",
            &"a".repeat(MAX_ID_BYTES + 1),
        ] {
            assert!(state.archive(id).is_err());
            assert!(!path.exists());
        }
        let entries = (0..MAX_ENTRIES)
            .map(|i| (format!("id-{i}"), NotificationStatus::Archived))
            .collect();
        let bytes = serialize(&entries).unwrap();
        fs::write(&path, &bytes).unwrap();
        let mut state = NotificationState::load(&path);
        assert!(state.hide("overflow").is_err());
        assert_eq!(state.status("overflow"), NotificationStatus::Visible);
        assert_eq!(fs::read(&path).unwrap(), bytes);
        state.restore("id-0").unwrap();
        state.hide("overflow").unwrap();
        assert_eq!(
            NotificationState::load(&path).status("overflow"),
            NotificationStatus::Hidden
        );
    }

    #[test]
    fn external_change_and_symlink_are_not_overwritten() {
        let fixture = Fixture::new();
        let path = fixture.path();
        let mut state = NotificationState::load(&path);
        state.archive("first").unwrap();
        fs::write(&path, b"bad").unwrap();
        assert!(state.hide("second").is_err());
        assert_eq!(state.status("second"), NotificationStatus::Visible);
        assert_eq!(fs::read(&path).unwrap(), b"bad");
        let target = fixture.0.join("target");
        fs::write(&target, b"v1\n").unwrap();
        fs::remove_file(&path).unwrap();
        symlink(&target, &path).unwrap();
        let mut state = NotificationState::load(&path);
        assert!(state.error().is_some());
        assert!(state.hide("second").is_err());
        assert!(fs::symlink_metadata(&path).unwrap().is_symlink());
        assert_eq!(fs::read(&target).unwrap(), b"v1\n");
    }

    #[test]
    fn failed_save_does_not_commit_memory() {
        let fixture = Fixture::new();
        let parent = fixture.0.join("subdir");
        let path = parent.join("announcements.tsv");
        let mut state = NotificationState::load(&path);
        fs::write(&parent, b"not a directory").unwrap();
        assert!(state.hide("id").is_err());
        assert_eq!(state.status("id"), NotificationStatus::Visible);
        assert!(state.error().is_some());
        assert_eq!(fs::read(&parent).unwrap(), b"not a directory");
    }
}
