//! Local immutable observation ledger. No account, service, or network code.
//! A receipt is an adapter's independently verified record-specific evidence;
//! a generic success flag or aggregate counter is not sufficient.
use super::accumulator::CompletedSession;
#[cfg(test)]
use super::validator;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

type Result<T> = std::result::Result<T, String>;
const VERSION: u32 = 1;
static TEMP_ID: AtomicU64 = AtomicU64::new(0);
fn error(e: impl std::fmt::Display) -> String {
    e.to_string()
}

// Use the installed coreutils implementation, with no shell or new dependency.
fn sha256(bytes: &[u8]) -> Result<String> {
    let mut child = Command::new("/usr/bin/sha256sum")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(error)?;
    let written = child
        .stdin
        .take()
        .ok_or("SHA-256 input unavailable")?
        .write_all(bytes);
    let output = child.wait_with_output().map_err(error)?;
    written.map_err(error)?;
    if !output.status.success() {
        return Err("SHA-256 failed".into());
    }
    let text = std::str::from_utf8(&output.stdout).map_err(error)?;
    let digest = text
        .strip_suffix("  -\n")
        .ok_or("Unexpected SHA-256 output")?;
    if !valid_digest(digest) {
        return Err("Invalid SHA-256 digest".into());
    }
    Ok(digest.to_owned())
}
fn valid_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn valid_receipt(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 4096 && !s.chars().any(char::is_control)
}
fn secure_file(path: &Path, create: bool) -> Result<File> {
    let f = OpenOptions::new()
        .read(true)
        .write(create)
        .create(create)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(error)?;
    let m = f.metadata().map_err(error)?;
    // SAFETY: geteuid takes no arguments and does not dereference memory.
    let euid = unsafe { libc::geteuid() };
    if !m.is_file() || m.uid() != euid || m.mode() & 0o077 != 0 || m.nlink() != 1 {
        return Err("Ledger requires private regular files".into());
    }
    Ok(f)
}
fn private_directory(path: &Path) -> Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {
            File::open(path.parent().ok_or("Missing ledger parent")?)
                .and_then(|f| f.sync_all())
                .map_err(error)?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(error(e)),
    }
    let m = fs::symlink_metadata(path).map_err(error)?;
    // SAFETY: geteuid takes no arguments and does not dereference memory.
    let euid = unsafe { libc::geteuid() };
    if !m.is_dir() || m.uid() != euid || m.mode() & 0o077 != 0 {
        return Err("Ledger directory must be private and not a symlink".into());
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum State {
    Pending,
    InFlight,
    Accepted,
    Uncertain,
    Reconciled,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    start_ms: u64,
    end_ms: u64,
    digest: String,
    payload: Vec<u8>,
    state: State,
    receipt: Option<String>,
}
impl Entry {
    fn from_payload(payload: Vec<u8>) -> Result<Self> {
        let record = CompletedSession::decode(&payload)?;
        Ok(Self {
            start_ms: record.window().0,
            end_ms: record.window().1,
            digest: sha256(&payload)?,
            payload,
            state: State::Pending,
            receipt: None,
        })
    }
    fn validate(&self) -> Result<()> {
        let actual = Self::from_payload(self.payload.clone())?;
        if actual.start_ms != self.start_ms
            || actual.end_ms != self.end_ms
            || actual.digest != self.digest
            || matches!(self.state, State::Accepted | State::Reconciled) != self.receipt.is_some()
            || self.receipt.as_deref().is_some_and(|s| !valid_receipt(s))
        {
            return Err("Ledger record integrity/state mismatch".into());
        }
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    version: u32,
    entries: BTreeMap<String, Entry>,
}
impl Default for Snapshot {
    fn default() -> Self {
        Self {
            version: VERSION,
            entries: BTreeMap::new(),
        }
    }
}
impl Snapshot {
    fn validate(&self) -> Result<()> {
        if self.version != VERSION {
            return Err("Unsupported ledger version".into());
        }
        let mut windows = Vec::new();
        let mut receipts = BTreeSet::new();
        let mut unresolved = 0;
        for (key, e) in &self.entries {
            e.validate()?;
            if key != &e.digest {
                return Err("Ledger key mismatch".into());
            }
            windows.push((e.start_ms, e.end_ms));
            if let Some(r) = &e.receipt
                && !receipts.insert(r)
            {
                return Err("Duplicate receipt".into());
            }
            if matches!(e.state, State::InFlight | State::Uncertain) {
                unresolved += 1;
            }
        }
        windows.sort_unstable();
        if windows.windows(2).any(|w| w[0].1 > w[1].0) || unresolved > 1 {
            return Err("Overlapping or multiple unresolved ledger entries".into());
        }
        Ok(())
    }
}

/// Optional delivery of an immutable completed observation.
///
/// The worker passes the original local record bytes and their SHA-256.
/// Implementations own any explicit permission, external protocol and
/// destination-specific identity checks. Local optical candidates are not
/// physical attestation. Never infer missing measurements or persist secrets
/// in a receipt. Returning an error or no receipt after a claim leaves the
/// record uncertain; the worker will not retry delivery automatically.
pub(crate) trait OutboxTransport {
    /// False means do not claim a pending entry or invoke this adapter.
    fn enabled(&self) -> bool {
        false
    }
    /// Called only after a durable InFlight claim. Return a stable, unique
    /// record-specific receipt only for independently established acceptance
    /// of these exact bytes (or a documented, lossless derived representation).
    fn deliver(&mut self, _digest: &str, _payload: &[u8]) -> Result<Option<String>> {
        Ok(None)
    }
    /// Read-only reconciliation of an uncertain entry. Never resubmit.
    /// Return None until independent evidence resolves the exact record.
    fn reconcile(&mut self, _digest: &str, _payload: &[u8]) -> Result<Option<String>> {
        Ok(None)
    }
}
#[derive(Default)]
pub(crate) struct LocalOnly;
impl OutboxTransport for LocalOnly {}

struct LedgerLock(File);
impl Drop for LedgerLock {
    fn drop(&mut self) {
        // SAFETY: flock operates on a descriptor owned by self and passes no pointers.
        if unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_UN) } != 0 {
            eprintln!(
                "Session ledger unlock failed: {}",
                std::io::Error::last_os_error()
            );
        }
    }
}
pub(super) struct Outbox {
    directory: PathBuf,
    lock: Option<LedgerLock>,
    snapshot: Snapshot,
    poisoned: bool,
}
impl Outbox {
    /// A pure in-memory handle. Opening, locking and recovery are explicit.
    pub(super) fn new(parent: &Path) -> Self {
        Self {
            directory: parent.join("session_outbox"),
            lock: None,
            snapshot: Snapshot::default(),
            poisoned: false,
        }
    }

    fn ensure_open(&mut self) -> Result<()> {
        if self.poisoned {
            return Err("Ledger stopped after persistence error".into());
        }
        if self.lock.is_none() {
            let parent = self.directory.parent().ok_or("Missing ledger parent")?;
            *self = Self::open(parent)?;
        }
        Ok(())
    }

    /// Recover existing storage without creating an empty activity directory.
    /// A completed file published before its ledger entry is also recoverable.
    pub(super) fn recover_existing(&mut self) -> Result<()> {
        let parent = self
            .directory
            .parent()
            .ok_or("Missing ledger parent")?
            .to_owned();
        let existing = match fs::symlink_metadata(&self.directory) {
            Ok(_) => true, // open validates directory type and permissions
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(error(e)),
        };
        if existing {
            self.ensure_open()?;
        }
        self.import_completed(&parent)
    }

    // Explicit opening/recovery operation, not a constructor.
    fn open(parent: &Path) -> Result<Self> {
        let directory = parent.join("session_outbox");
        private_directory(&directory)?;
        let lock = secure_file(&directory.join("ledger.lock"), true)?;
        // SAFETY: flock operates on the descriptor owned by lock and passes no pointers.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(format!(
                "Session ledger already in use: {}",
                std::io::Error::last_os_error()
            ));
        }
        let lock = LedgerLock(lock);
        let path = directory.join("ledger.json");
        let snapshot = match secure_file(&path, false) {
            Ok(mut f) => {
                let mut raw = Vec::new();
                f.read_to_end(&mut raw).map_err(error)?;
                serde_json::from_slice::<Snapshot>(&raw).map_err(error)?
            }
            Err(e) => {
                if path
                    .symlink_metadata()
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
                {
                    Snapshot::default()
                } else {
                    return Err(e);
                }
            }
        };
        snapshot.validate()?;
        let mut this = Self {
            directory,
            lock: Some(lock),
            snapshot,
            poisoned: false,
        };
        let mut next = this.snapshot.clone();
        let mut changed = false;
        for e in next.entries.values_mut() {
            if e.state == State::InFlight {
                e.state = State::Uncertain;
                changed = true;
            }
        }
        if changed || !path.exists() {
            this.commit(next)?;
        }
        Ok(this)
    }
    fn commit(&mut self, next: Snapshot) -> Result<()> {
        if self.lock.is_none() {
            return Err("Cannot persist unopened ledger".into());
        }
        if self.poisoned {
            return Err("Ledger stopped after persistence error".into());
        }
        // A failed fsync/rename may be ambiguous. Do not proceed using stale memory.
        let result = (|| -> Result<()> {
            let raw = serde_json::to_vec(&next).map_err(error)?;
            let temp = self.directory.join(format!(
                ".ledger.{}.{}.tmp",
                std::process::id(),
                TEMP_ID.fetch_add(1, Ordering::Relaxed)
            ));
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(&temp)
                .map_err(error)?;
            let result = (|| -> Result<()> {
                f.write_all(&raw).map_err(error)?;
                f.sync_all().map_err(error)?;
                drop(f);
                fs::rename(&temp, self.directory.join("ledger.json")).map_err(error)?;
                File::open(&self.directory)
                    .and_then(|f| f.sync_all())
                    .map_err(error)
            })();
            if temp.exists() {
                let cleanup = fs::remove_file(&temp).map_err(error);
                result.and(cleanup)
            } else {
                result
            }
        })();
        if result.is_err() {
            self.poisoned = true;
        } else {
            self.snapshot = next;
        }
        result
    }
    fn queue(&mut self, entry: Entry) -> Result<State> {
        self.ensure_open()?;
        if let Some(old) = self.snapshot.entries.get(&entry.digest) {
            if old.payload != entry.payload {
                return Err("Payload digest collision".into());
            }
            return Ok(old.state);
        }
        if self
            .snapshot
            .entries
            .values()
            .any(|old| old.start_ms < entry.end_ms && entry.start_ms < old.end_ms)
        {
            return Err("Session overlaps existing ledger coverage".into());
        }
        let mut next = self.snapshot.clone();
        next.entries.insert(entry.digest.clone(), entry);
        self.commit(next)?;
        Ok(State::Pending)
    }
    /// Re-read the exact immutable completed record from disk, never regenerate it.
    pub(super) fn import_completed(&mut self, parent: &Path) -> Result<()> {
        let dir = parent.join("completed_observations");
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(error(e)),
        };
        let mut paths = Vec::new();
        for path in entries {
            let path = path.map_err(error)?.path();
            if path.extension().is_some_and(|e| e == "json") {
                paths.push(path);
            }
        }
        paths.sort();
        for path in paths {
            self.import_file(&path)?;
        }
        Ok(())
    }
    pub(super) fn import_file(&mut self, path: &Path) -> Result<()> {
        let mut payload = Vec::new();
        secure_file(path, false)?
            .read_to_end(&mut payload)
            .map_err(error)?;
        let entry = Entry::from_payload(payload)?;
        if path.file_name().and_then(|s| s.to_str())
            != Some(format!("{}-{}.json", entry.start_ms, entry.end_ms).as_str())
        {
            return Err("Completed record filename does not match interval".into());
        }
        self.queue(entry)?;
        Ok(())
    }
    fn transition(
        &mut self,
        digest: &str,
        from: State,
        to: State,
        receipt: Option<String>,
    ) -> Result<()> {
        if !matches!(
            (from, to),
            (State::Pending, State::InFlight)
                | (State::InFlight, State::Accepted | State::Uncertain)
                | (State::Uncertain, State::Reconciled)
        ) || matches!(to, State::Accepted | State::Reconciled) != receipt.is_some()
        {
            return Err("Illegal ledger state transition".into());
        }
        if let Some(r) = &receipt
            && (!valid_receipt(r)
                || self
                    .snapshot
                    .entries
                    .iter()
                    .any(|(key, e)| key != digest && e.receipt.as_ref() == Some(r)))
        {
            return Err("Invalid or reused record receipt".into());
        }
        let mut next = self.snapshot.clone();
        let e = next
            .entries
            .get_mut(digest)
            .ok_or("Unknown ledger record")?;
        if e.state != from {
            return Err("Invalid ledger transition".into());
        }
        e.state = to;
        e.receipt = receipt;
        self.commit(next)
    }
    fn claim(&mut self) -> Result<Option<Entry>> {
        if self
            .snapshot
            .entries
            .values()
            .any(|e| matches!(e.state, State::InFlight | State::Uncertain))
        {
            return Ok(None);
        }
        let entry = self
            .snapshot
            .entries
            .values()
            .filter(|e| e.state == State::Pending)
            .min_by_key(|e| e.start_ms)
            .cloned();
        if let Some(e) = &entry {
            self.transition(&e.digest, State::Pending, State::InFlight, None)?;
        }
        Ok(entry)
    }
    pub(super) fn entry_count(&self) -> usize {
        self.snapshot.entries.len()
    }
    // Only a caller-owned transport can deliver; default is strictly local.
    pub(super) fn poll(&mut self, transport: &mut impl OutboxTransport) -> Result<()> {
        if self.poisoned {
            return Err("Ledger stopped after persistence error".into());
        }
        if self.lock.is_none() || !transport.enabled() {
            return Ok(());
        }
        if let Some(e) = self
            .snapshot
            .entries
            .values()
            .find(|e| e.state == State::Uncertain)
            .cloned()
        {
            if let Some(receipt) = transport.reconcile(&e.digest, &e.payload)? {
                self.transition(
                    &e.digest,
                    State::Uncertain,
                    State::Reconciled,
                    Some(receipt),
                )?;
            }
            return Ok(());
        }
        let Some(e) = self.claim()? else {
            return Ok(());
        };
        match transport.deliver(&e.digest, &e.payload) {
            Ok(Some(receipt)) => {
                if let Err(e2) =
                    self.transition(&e.digest, State::InFlight, State::Accepted, Some(receipt))
                {
                    if !self.poisoned {
                        self.transition(&e.digest, State::InFlight, State::Uncertain, None)?;
                    }
                    return Err(e2);
                }
            }
            result => {
                self.transition(&e.digest, State::InFlight, State::Uncertain, None)?;
                result?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;
    static ID: AtomicU64 = AtomicU64::new(0);
    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            let p = std::env::temp_dir().join(format!(
                "katwalk-ledger-{}-{}",
                std::process::id(),
                ID.fetch_add(1, Ordering::Relaxed)
            ));
            fs::DirBuilder::new().mode(0o700).create(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }
    fn entry(start: u64, end: u64) -> Entry {
        let r = CompletedSession {
            receiver_product: 0x2f37,
            receiver_serial: None,
            hardware_identity: None,
            start_ms: start,
            end_ms: end,
            game_start_time: validator::utc_timestamp(start).unwrap(),
            game_end_time: validator::utc_timestamp(end).unwrap(),
            time_zone: "+00:00".into(),
            minutes: validator::minutes(start, end).unwrap(),
            step_count: 2,
            walking_steps: Some(0),
            running_steps: Some(0),
            unclassified_steps: 2,
            walking_time_ms: Some(0),
            running_time_ms: Some(0),
            unclassified_active_ms: 1000,
            total_milliseconds: end - start,
            distance_meters: 1.4,
            provenance: "local_optical_candidates_not_device_attestation".into(),
        };
        Entry::from_payload(serde_json::to_vec(&r).unwrap()).unwrap()
    }
    struct Mock {
        calls: u32,
        reply: Option<String>,
        reconciled: Option<String>,
        path: PathBuf,
    }
    impl OutboxTransport for Mock {
        fn enabled(&self) -> bool {
            true
        }
        fn deliver(&mut self, digest: &str, payload: &[u8]) -> Result<Option<String>> {
            self.calls += 1;
            let s: Snapshot = serde_json::from_slice(&fs::read(&self.path).unwrap()).unwrap();
            assert_eq!(s.entries[digest].state, State::InFlight);
            assert_eq!(s.entries[digest].payload, payload);
            Ok(self.reply.take())
        }
        fn reconcile(&mut self, _: &str, _: &[u8]) -> Result<Option<String>> {
            Ok(self.reconciled.take())
        }
    }
    #[test]
    fn lazy_constructor_and_empty_recovery_do_not_create_storage() {
        let d = Temp::new();
        let parent = d.0.join("absent-activity");
        let mut o = Outbox::new(&parent);
        assert!(!parent.exists());
        assert_eq!(o.entry_count(), 0);
        o.recover_existing().unwrap();
        o.poll(&mut LocalOnly).unwrap();
        assert!(!parent.exists());
        drop(o);
        assert!(!parent.exists());
    }

    #[test]
    fn lazy_recovery_preserves_inflight_until_explicit_recovery() {
        let d = Temp::new();
        let mut o = Outbox::open(&d.0).unwrap();
        let e = entry(1000, 4000);
        let key = e.digest.clone();
        o.queue(e).unwrap();
        o.claim().unwrap();
        drop(o);
        let path = d.0.join("session_outbox/ledger.json");
        let before = fs::read(&path).unwrap();
        let mut o = Outbox::new(&d.0);
        assert_eq!(fs::read(&path).unwrap(), before);
        o.recover_existing().unwrap();
        assert_eq!(o.snapshot.entries[&key].state, State::Uncertain);
        assert!(o.claim().unwrap().is_none());
    }

    #[test]
    fn sha256_known_vector() {
        assert_eq!(
            sha256(b"abc").unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
    #[test]
    fn pending_dedup_overlap_and_acceptance() {
        let d = Temp::new();
        let mut o = Outbox::open(&d.0).unwrap();
        let e = entry(1000, 4000);
        let key = e.digest.clone();
        assert_eq!(o.queue(e.clone()).unwrap(), State::Pending);
        assert_eq!(o.queue(e.clone()).unwrap(), State::Pending);
        assert!(o.queue(entry(3000, 6000)).is_err());
        assert!(Outbox::open(&d.0).is_err());
        o.poll(&mut LocalOnly).unwrap();
        assert_eq!(o.snapshot.entries[&key].state, State::Pending);
        let mut mock = Mock {
            calls: 0,
            reply: Some("fixture-receipt".into()),
            reconciled: None,
            path: o.directory.join("ledger.json"),
        };
        o.poll(&mut mock).unwrap();
        assert_eq!(o.queue(e).unwrap(), State::Accepted);
        o.poll(&mut mock).unwrap();
        assert_eq!(mock.calls, 1);
        drop(o);
        let o = Outbox::open(&d.0).unwrap();
        assert_eq!(o.snapshot.entries[&key].state, State::Accepted);
    }
    #[test]
    fn crash_recovery_and_reconciliation() {
        let d = Temp::new();
        let mut o = Outbox::open(&d.0).unwrap();
        let e = entry(1000, 4000);
        let key = e.digest.clone();
        o.queue(e.clone()).unwrap();
        o.claim().unwrap().unwrap();
        drop(o);
        let mut o = Outbox::open(&d.0).unwrap();
        assert_eq!(o.queue(e.clone()).unwrap(), State::Uncertain);
        assert!(o.claim().unwrap().is_none());
        let mut mock = Mock {
            calls: 0,
            reply: None,
            reconciled: None,
            path: o.directory.join("ledger.json"),
        };
        o.poll(&mut mock).unwrap();
        assert_eq!(mock.calls, 0);
        mock.reconciled = Some("verified-fixture".into());
        o.poll(&mut mock).unwrap();
        assert_eq!(o.queue(e).unwrap(), State::Reconciled);
        assert!(o.claim().unwrap().is_none());
        drop(o);
        assert_eq!(
            Outbox::open(&d.0).unwrap().snapshot.entries[&key].state,
            State::Reconciled
        );
    }
    #[test]
    fn crash_child_fixture() {
        let Some(path) = std::env::var_os("KATWALK_LEDGER_CRASH_FIXTURE") else {
            return;
        };
        let mut o = Outbox::open(Path::new(&path)).unwrap();
        o.queue(entry(1000, 4000)).unwrap();
        o.claim().unwrap().unwrap();
        std::process::exit(17);
    }
    #[test]
    fn process_exit_after_durable_claim() {
        let d = Temp::new();
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "session::outbox::tests::crash_child_fixture"])
            .env("KATWALK_LEDGER_CRASH_FIXTURE", &d.0)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(17));
        let mut o = Outbox::open(&d.0).unwrap();
        assert_eq!(
            o.snapshot.entries.values().next().unwrap().state,
            State::Uncertain
        );
        assert!(o.claim().unwrap().is_none());
    }
    #[test]
    fn recover_completed_file_without_ledger_entry() {
        let d = Temp::new();
        let dir = d.0.join("completed_observations");
        fs::create_dir(&dir).unwrap();
        let e = entry(1000, 4000);
        let path = dir.join("1000-4000.json");
        let mut f = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        f.write_all(&e.payload).unwrap();
        f.sync_all().unwrap();
        drop(f);
        let mut o = Outbox::new(&d.0);
        assert!(!d.0.join("session_outbox").exists());
        o.recover_existing().unwrap();
        o.recover_existing().unwrap();
        assert_eq!(o.entry_count(), 1);
        assert_eq!(o.snapshot.entries[&e.digest].payload, e.payload);
        assert_eq!(o.snapshot.entries[&e.digest].state, State::Pending);
        let mut changed = e.payload.clone();
        changed.push(b' ');
        fs::write(&path, changed).unwrap();
        assert!(o.import_completed(&d.0).is_err());
    }
    #[test]
    fn ambiguous_delivery_never_retries() {
        let d = Temp::new();
        let mut o = Outbox::open(&d.0).unwrap();
        let e = entry(1000, 4000);
        o.queue(e.clone()).unwrap();
        let mut m = Mock {
            calls: 0,
            reply: None,
            reconciled: None,
            path: o.directory.join("ledger.json"),
        };
        o.poll(&mut m).unwrap();
        assert_eq!(o.queue(e).unwrap(), State::Uncertain);
        o.poll(&mut m).unwrap();
        assert_eq!(m.calls, 1);
    }
    #[test]
    fn integrity_and_receipt_reuse() {
        let d = Temp::new();
        let mut o = Outbox::open(&d.0).unwrap();
        let e = entry(1000, 4000);
        let key = e.digest.clone();
        o.queue(e).unwrap();
        o.claim().unwrap();
        o.transition(
            &key,
            State::InFlight,
            State::Accepted,
            Some("receipt".into()),
        )
        .unwrap();
        let e = entry(4000, 7000);
        let k = e.digest.clone();
        o.queue(e).unwrap();
        o.claim().unwrap();
        assert!(
            o.transition(&k, State::InFlight, State::Accepted, Some("receipt".into()))
                .is_err()
        );
        let path = o.directory.join("ledger.json");
        let mut raw = o.snapshot.clone();
        raw.entries.get_mut(&key).unwrap().payload.push(b' ');
        drop(o);
        fs::write(path, serde_json::to_vec(&raw).unwrap()).unwrap();
        assert!(Outbox::open(&d.0).is_err());
    }
}
