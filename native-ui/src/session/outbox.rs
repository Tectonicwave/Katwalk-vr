//! Local immutable observation ledger. No account, service, or network code.
//! A receipt is an adapter's independently verified record-specific evidence;
//! a generic success flag or aggregate counter is not sufficient.
use super::accumulator::CompletedSession;
#[cfg(test)]
use super::validator;
use crate::secure_fs::{
    atomic_replace, ensure_private_dir, open_private_file, read_bounded, try_lock_exclusive,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, String>;
const VERSION: u32 = 1;
fn error(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn sha256(bytes: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    fn compress(state: &mut [u32; 8], block: &[u8]) {
        let mut w = [0u32; 64];
        for (index, chunk) in block.as_chunks::<4>().0.iter().enumerate() {
            w[index] = u32::from_be_bytes(*chunk);
        }
        for index in 16..64 {
            let s0 = w[index - 15].rotate_right(7)
                ^ w[index - 15].rotate_right(18)
                ^ (w[index - 15] >> 3);
            let s1 = w[index - 2].rotate_right(17)
                ^ w[index - 2].rotate_right(19)
                ^ (w[index - 2] >> 10);
            w[index] = w[index - 16]
                .wrapping_add(s0)
                .wrapping_add(w[index - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[index])
                .wrapping_add(w[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (slot, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *slot = slot.wrapping_add(value);
        }
    }

    let mut state = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let (blocks, remainder) = bytes.as_chunks::<64>();
    for block in blocks {
        compress(&mut state, block);
    }
    let mut tail = [0u8; 64];
    tail[..remainder.len()].copy_from_slice(remainder);
    tail[remainder.len()] = 0x80;
    if remainder.len() >= 56 {
        compress(&mut state, &tail);
        tail = [0u8; 64];
    }
    tail[56..].copy_from_slice(&(bytes.len() as u64).wrapping_mul(8).to_be_bytes());
    compress(&mut state, &tail);
    let mut digest = String::with_capacity(64);
    for word in state {
        use std::fmt::Write as _;
        let _ = write!(&mut digest, "{word:08x}");
    }
    digest
}
fn valid_receipt(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 4096 && !s.chars().any(char::is_control)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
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
        let window = record.window();
        Ok(Self {
            start_ms: window.0,
            end_ms: window.1,
            digest: sha256(&payload),
            payload,
            state: State::Pending,
            receipt: None,
        })
    }
    fn validate(&self) -> Result<()> {
        let record = CompletedSession::decode(&self.payload)?;
        let window = record.window();
        if window.0 != self.start_ms
            || window.1 != self.end_ms
            || sha256(&self.payload) != self.digest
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
pub trait OutboxTransport {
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
pub struct LocalOnly;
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
        ensure_private_dir(&directory).map_err(error)?;
        let lock = open_private_file(&directory.join("ledger.lock"), true).map_err(error)?;
        try_lock_exclusive(&lock)
            .map_err(|error| format!("Session ledger already in use: {error}"))?;
        let lock = LedgerLock(lock);
        let path = directory.join("ledger.json");
        let mut existed = true;
        let snapshot = match open_private_file(&path, false) {
            Ok(file) => {
                let raw = read_bounded(file, 16 * 1024 * 1024).map_err(error)?;
                serde_json::from_slice::<Snapshot>(&raw).map_err(error)?
            }
            Err(e) => {
                if path
                    .symlink_metadata()
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
                {
                    existed = false;
                    Snapshot::default()
                } else {
                    return Err(error(e));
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
        let mut changed = false;
        for e in this.snapshot.entries.values_mut() {
            if e.state == State::InFlight {
                e.state = State::Uncertain;
                changed = true;
            }
        }
        if changed || !existed {
            this.commit()?;
        }
        Ok(this)
    }
    fn commit(&mut self) -> Result<()> {
        if self.lock.is_none() {
            return Err("Cannot persist unopened ledger".into());
        }
        if self.poisoned {
            return Err("Ledger stopped after persistence error".into());
        }
        let raw = serde_json::to_vec(&self.snapshot).map_err(error)?;
        let result =
            atomic_replace(&self.directory.join("ledger.json"), &raw, 0o600, false).map_err(error);
        if result.is_err() {
            self.poisoned = true;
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
        self.snapshot.entries.insert(entry.digest.clone(), entry);
        self.commit()?;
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
        let file = open_private_file(path, false).map_err(error)?;
        let payload = read_bounded(file, 4 * 1024 * 1024).map_err(error)?;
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
        {
            let e = self
                .snapshot
                .entries
                .get_mut(digest)
                .ok_or("Unknown ledger record")?;
            if e.state != from {
                return Err("Invalid ledger transition".into());
            }
            e.state = to;
            e.receipt = receipt;
        }
        self.commit()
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
    use proptest::prelude::*;
    use std::collections::VecDeque;
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};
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
    fn sha256_known_vectors_cover_padding_and_multiple_blocks() {
        assert_eq!(
            sha256(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn sha256_large_payload_matches_reference_spacing() {
        let bytes: Vec<u8> = (0..200_000u32).map(|value| (value % 251) as u8).collect();
        let mut state = [
            0x6a09e667u32,
            0xbb67ae85,
            0x3c6ef372,
            0xa54ff53a,
            0x510e527f,
            0x9b05688c,
            0x1f83d9ab,
            0x5be0cd19,
        ];
        // Recompute with a one-shot complete padded buffer to cross-check streaming.
        let mut padded = bytes.clone();
        let bit_len = (bytes.len() as u64) * 8;
        padded.push(0x80);
        while padded.len() % 64 != 56 {
            padded.push(0);
        }
        padded.extend_from_slice(&bit_len.to_be_bytes());
        for block in padded.as_chunks::<64>().0 {
            let mut w = [0u32; 64];
            for (index, chunk) in block.as_chunks::<4>().0.iter().enumerate() {
                w[index] = u32::from_be_bytes(*chunk);
            }
            for index in 16..64 {
                let s0 = w[index - 15].rotate_right(7)
                    ^ w[index - 15].rotate_right(18)
                    ^ (w[index - 15] >> 3);
                let s1 = w[index - 2].rotate_right(17)
                    ^ w[index - 2].rotate_right(19)
                    ^ (w[index - 2] >> 10);
                w[index] = w[index - 16]
                    .wrapping_add(s0)
                    .wrapping_add(w[index - 7])
                    .wrapping_add(s1);
            }
            let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
            const K: [u32; 64] = [
                0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
                0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
                0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
                0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
                0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
                0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
                0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
                0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
                0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
                0xc67178f2,
            ];
            for index in 0..64 {
                let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
                let ch = (e & f) ^ (!e & g);
                let temp1 = h
                    .wrapping_add(s1)
                    .wrapping_add(ch)
                    .wrapping_add(K[index])
                    .wrapping_add(w[index]);
                let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
                let maj = (a & b) ^ (a & c) ^ (b & c);
                let temp2 = s0.wrapping_add(maj);
                h = g;
                g = f;
                f = e;
                e = d.wrapping_add(temp1);
                d = c;
                c = b;
                b = a;
                a = temp1.wrapping_add(temp2);
            }
            for (slot, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
                *slot = slot.wrapping_add(value);
            }
        }
        let expected: String = state.iter().map(|word| format!("{word:08x}")).collect();
        assert_eq!(sha256(&bytes), expected);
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
    #[derive(Clone, Copy, Debug)]
    enum FaultStep {
        Accept,
        Empty,
        Fail,
        ReconcileAccept,
        ReconcileEmpty,
        ReconcileFail,
    }
    struct ScriptedTransport {
        steps: VecDeque<FaultStep>,
        receipts: u32,
    }
    impl OutboxTransport for ScriptedTransport {
        fn enabled(&self) -> bool {
            true
        }
        fn deliver(&mut self, _: &str, _: &[u8]) -> Result<Option<String>> {
            match self.steps.pop_front().unwrap_or(FaultStep::Empty) {
                FaultStep::Accept => {
                    self.receipts += 1;
                    Ok(Some(format!("receipt-{}", self.receipts)))
                }
                FaultStep::Fail => Err("scripted transport failure".into()),
                FaultStep::ReconcileFail => Err("scripted reconcile failure".into()),
                _ => Ok(None),
            }
        }
        fn reconcile(&mut self, _: &str, _: &[u8]) -> Result<Option<String>> {
            match self.steps.pop_front().unwrap_or(FaultStep::ReconcileEmpty) {
                FaultStep::ReconcileAccept => {
                    self.receipts += 1;
                    Ok(Some(format!("reconcile-{}", self.receipts)))
                }
                FaultStep::Fail | FaultStep::ReconcileFail => {
                    Err("scripted reconcile failure".into())
                }
                _ => Ok(None),
            }
        }
    }
    proptest! {
        #![proptest_config(ProptestConfig::with_cases(32))]

        #[test]
        fn scripted_transport_faults_preserve_ledger_invariants(
            steps in prop::collection::vec(
                prop_oneof![
                    Just(FaultStep::Accept),
                    Just(FaultStep::Empty),
                    Just(FaultStep::Fail),
                    Just(FaultStep::ReconcileAccept),
                    Just(FaultStep::ReconcileEmpty),
                    Just(FaultStep::ReconcileFail),
                ],
                0..24,
            ),
        ) {
            let d = Temp::new();
            let mut o = Outbox::open(&d.0).unwrap();
            o.queue(entry(1000, 4000)).unwrap();
            o.queue(entry(4000, 7000)).unwrap();
            let mut transport = ScriptedTransport {
                steps: steps.into(),
                receipts: 0,
            };
            for _ in 0..24 {
                let _ = o.poll(&mut transport);
                o.snapshot.validate().unwrap();
                prop_assert_eq!(o.entry_count(), 2);
                let unresolved = o
                    .snapshot
                    .entries
                    .values()
                    .filter(|e| matches!(e.state, State::InFlight | State::Uncertain))
                    .count();
                prop_assert!(unresolved <= 1);
                let receipt_consistent = o.snapshot.entries.values().all(|e| {
                    matches!(e.state, State::Accepted | State::Reconciled) == e.receipt.is_some()
                });
                prop_assert!(receipt_consistent);
                let all_settled = o
                    .snapshot
                    .entries
                    .values()
                    .all(|e| e.state != State::InFlight);
                prop_assert!(all_settled);
            }
        }
    }

    #[test]
    fn model_transitions_keep_unique_receipts_and_one_unresolved_entry() {
        let d = Temp::new();
        let mut o = Outbox::open(&d.0).unwrap();
        let first = entry(1000, 4000);
        let first_key = first.digest.clone();
        o.queue(first).unwrap();
        assert!(
            o.transition(
                &first_key,
                State::Pending,
                State::Accepted,
                Some("early-receipt".into())
            )
            .is_err()
        );
        assert!(o.claim().unwrap().is_some());
        let second = entry(4000, 7000);
        let second_key = second.digest.clone();
        o.queue(second).unwrap();
        assert!(o.claim().unwrap().is_none());
        assert_eq!(o.snapshot.entries[&second_key].state, State::Pending);
        assert!(
            o.transition(&first_key, State::InFlight, State::Accepted, None)
                .is_err()
        );
        assert!(
            o.transition(
                &first_key,
                State::InFlight,
                State::Accepted,
                Some("first-receipt".into())
            )
            .is_ok()
        );
        assert!(
            o.transition(
                &first_key,
                State::Accepted,
                State::Reconciled,
                Some("first-receipt".into())
            )
            .is_err()
        );
        assert!(
            o.transition(&first_key, State::InFlight, State::Uncertain, None)
                .is_err()
        );
        assert_eq!(o.claim().unwrap().unwrap().digest, second_key);
        assert!(
            o.transition(&second_key, State::InFlight, State::Uncertain, None)
                .is_ok()
        );
        assert!(
            o.transition(
                &second_key,
                State::Uncertain,
                State::Reconciled,
                Some("first-receipt".into())
            )
            .is_err()
        );
        assert!(
            o.transition(
                &second_key,
                State::Uncertain,
                State::Reconciled,
                Some("second-receipt".into())
            )
            .is_ok()
        );
        let mut invalid = o.snapshot.clone();
        for e in invalid.entries.values_mut() {
            e.state = State::InFlight;
            e.receipt = None;
        }
        assert!(invalid.validate().is_err());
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
