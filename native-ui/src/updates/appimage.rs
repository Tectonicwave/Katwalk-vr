//! Verified, same-directory replacement of an explicitly selected AppImage.

use super::Asset;
use std::{
    ffi::OsString,
    fs::{self, File, Metadata, OpenOptions, Permissions},
    io::{self, Read, Seek, SeekFrom, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) const CURL: &str = "/usr/bin/curl";
const SHA256SUM: &str = "/usr/bin/sha256sum";
pub(super) const MIN_SIZE: u64 = 20;
pub(super) const MAX_SIZE: u64 = 1024 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Progress {
    bytes: AtomicU64,
    cancelled: AtomicBool,
}

impl Progress {
    pub(super) fn bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }

    pub(super) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    fn check(&self) -> Result<(), String> {
        if self.cancelled.load(Ordering::Relaxed) {
            Err("Update cancelled.".into())
        } else {
            Ok(())
        }
    }
}

fn io_error(action: &str, error: io::Error) -> String {
    format!("{action}: {error}")
}

fn owner_safe(meta: &Metadata) -> bool {
    // SAFETY: geteuid takes no arguments and does not dereference memory.
    meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o022 == 0
}

fn same_inode(a: &Metadata, b: &Metadata) -> bool {
    a.dev() == b.dev() && a.ino() == b.ino()
}

fn same_contents(a: &Metadata, b: &Metadata) -> bool {
    same_inode(a, b)
        && a.len() == b.len()
        && a.mode() == b.mode()
        && a.mtime() == b.mtime()
        && a.mtime_nsec() == b.mtime_nsec()
}

fn image_header(file: &mut File) -> Result<(), String> {
    let mut header = [0u8; MIN_SIZE as usize];
    file.seek(SeekFrom::Start(0))
        .and_then(|_| file.read_exact(&mut header))
        .map_err(|e| io_error("Cannot read AppImage header", e))?;
    if &header[..6] != b"\x7fELF\x02\x01"
        || &header[8..11] != b"AI\x02"
        || header[18..20] != [62, 0]
    {
        return Err("File is not an x86-64 type-2 AppImage.".into());
    }
    Ok(())
}

fn unique_suffix() -> Result<String, String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "System time is invalid.")?
        .as_nanos();
    Ok(format!(
        "{}-{time}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

pub(super) struct Target {
    path: PathBuf,
    parent: PathBuf,
    name: OsString,
    directory: File,
    file: File,
    original: Metadata,
}

impl Target {
    pub(super) fn packaged() -> Option<Arc<Self>> {
        if !cfg!(target_arch = "x86_64") {
            return None;
        }
        let path = PathBuf::from(std::env::var_os("KATWALK_APPIMAGE")?);
        let runtime_path = PathBuf::from(std::env::var_os("APPIMAGE")?);
        let appdir = fs::canonicalize(std::env::var_os("APPDIR")?).ok()?;
        if !runtime_path.is_absolute()
            || fs::canonicalize(runtime_path).ok()? != path
            || std::env::current_exe().ok()? != appdir.join("native-ui/target/release/katwalk-ui")
            || !appdir.join("AppRun").is_file()
        {
            return None;
        }
        Self::open(&path).ok().map(Arc::new)
    }

    fn open(path: &Path) -> Result<Self, String> {
        if !path.is_absolute()
            || fs::canonicalize(path).map_err(|e| io_error("Cannot resolve AppImage", e))? != path
        {
            return Err("AppImage path must be absolute and canonical.".into());
        }

        let parent = path
            .parent()
            .ok_or("AppImage has no parent directory.")?
            .to_owned();
        let name = path
            .file_name()
            .ok_or("AppImage has no filename.")?
            .to_owned();
        let directory = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&parent)
            .map_err(|e| io_error("Cannot open AppImage directory", e))?;
        let dir_meta = directory
            .metadata()
            .map_err(|e| io_error("Cannot inspect AppImage directory", e))?;
        if !dir_meta.is_dir() || !owner_safe(&dir_meta) {
            return Err(
                "AppImage directory must be owned by you and not writable by others.".into(),
            );
        }

        let pinned = PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd())).join(&name);
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(pinned)
            .map_err(|e| io_error("Cannot open current AppImage", e))?;
        let original = file
            .metadata()
            .map_err(|e| io_error("Cannot inspect current AppImage", e))?;
        if !original.is_file()
            || !owner_safe(&original)
            || original.mode() & 0o7000 != 0
            || original.mode() & 0o100 == 0
            || original.nlink() != 1
        {
            return Err("Current AppImage must be an owner-owned, executable regular file with no other hard links or writable permissions for others.".into());
        }
        image_header(&mut file)?;
        let target = Self {
            path: path.to_owned(),
            parent,
            name,
            directory,
            file,
            original,
        };
        target.recheck(1)?;
        Ok(target)
    }

    // All writes use the pinned directory, rather than re-resolving a mutable path.
    fn entry(&self, name: &std::ffi::OsStr) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}", self.directory.as_raw_fd())).join(name)
    }

    fn current(&self) -> PathBuf {
        self.entry(&self.name)
    }

    fn recheck(&self, links: u64) -> Result<(), String> {
        let dir = self
            .directory
            .metadata()
            .map_err(|e| io_error("Cannot inspect AppImage directory", e))?;
        let named_dir = fs::symlink_metadata(&self.parent)
            .map_err(|e| io_error("Cannot inspect named AppImage directory", e))?;
        if !dir.is_dir()
            || !owner_safe(&dir)
            || !named_dir.is_dir()
            || !same_inode(&dir, &named_dir)
            || fs::canonicalize(&self.parent)
                .map_err(|e| io_error("Cannot resolve AppImage directory", e))?
                != self.parent
        {
            return Err("AppImage directory changed during the update.".into());
        }

        let open = self
            .file
            .metadata()
            .map_err(|e| io_error("Cannot inspect current AppImage", e))?;
        let named = fs::symlink_metadata(self.current())
            .map_err(|e| io_error("Cannot inspect named AppImage", e))?;
        if !named.is_file()
            || !owner_safe(&named)
            || named.nlink() != links
            || !same_contents(&named, &self.original)
            || !same_contents(&open, &self.original)
            || fs::canonicalize(&self.path)
                .map_err(|e| io_error("Cannot resolve current AppImage", e))?
                != self.path
        {
            return Err("Current AppImage changed during the update.".into());
        }
        Ok(())
    }

    fn sync_directory(&self) -> Result<(), String> {
        self.directory
            .sync_all()
            .map_err(|e| io_error("Cannot sync AppImage directory", e))
    }
}

struct Temporary {
    target: Arc<Target>,
    path: PathBuf,
    file: File,
    armed: bool,
}

impl Temporary {
    fn create(target: Arc<Target>) -> Result<Self, String> {
        target.recheck(1)?;
        let name = OsString::from(format!(".katwalk-update-{}.tmp", unique_suffix()?));
        let path = target.entry(&name);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&path)
            .map_err(|e| io_error("Cannot create private update file", e))?;
        // Enforce an exact private mode even with an unusual process umask.
        if let Err(e) = file.set_permissions(Permissions::from_mode(0o600)) {
            let _ = fs::remove_file(&path);
            return Err(io_error("Cannot secure update file", e));
        }
        Ok(Self {
            target,
            path,
            file,
            armed: true,
        })
    }

    fn verify(mut self, asset: &Asset) -> Result<Prepared, String> {
        let meta = self
            .file
            .metadata()
            .map_err(|e| io_error("Cannot inspect downloaded file", e))?;
        if meta.len() != asset.size {
            return Err("Downloaded AppImage size does not match release metadata.".into());
        }
        self.file
            .seek(SeekFrom::Start(0))
            .map_err(|e| io_error("Cannot read downloaded file", e))?;
        let output = Command::new(SHA256SUM)
            .stdin(Stdio::from(
                self.file
                    .try_clone()
                    .map_err(|e| io_error("Cannot open checksum input", e))?,
            ))
            .output()
            .map_err(|e| io_error("Cannot start sha256sum", e))?;
        let expected = format!("{}  -\n", asset.digest);
        if !output.status.success() || output.stdout != expected.as_bytes() {
            return Err("Downloaded AppImage SHA-256 does not match release metadata.".into());
        }
        image_header(&mut self.file)?;
        let after_hash = self
            .file
            .metadata()
            .map_err(|e| io_error("Cannot inspect hashed AppImage", e))?;
        if !same_contents(&meta, &after_hash)
            || meta.ctime() != after_hash.ctime()
            || meta.ctime_nsec() != after_hash.ctime_nsec()
        {
            return Err("Downloaded AppImage changed during verification.".into());
        }
        self.file
            .set_permissions(Permissions::from_mode(0o500))
            .map_err(|e| io_error("Cannot secure verified AppImage", e))?;
        self.file
            .sync_all()
            .map_err(|e| io_error("Cannot sync verified AppImage", e))?;
        let verified = self
            .file
            .metadata()
            .map_err(|e| io_error("Cannot inspect verified AppImage", e))?;
        Ok(Prepared {
            temporary: self,
            verified,
        })
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        if self.armed
            && let (Ok(named), Ok(open)) = (fs::symlink_metadata(&self.path), self.file.metadata())
            && same_inode(&named, &open)
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn copy_exact(
    mut input: impl Read,
    file: &mut File,
    size: u64,
    progress: &Progress,
) -> Result<(), String> {
    if !(MIN_SIZE..=MAX_SIZE).contains(&size) {
        return Err("AppImage size is outside the permitted range.".into());
    }
    let mut written = 0;
    let mut buffer = [0u8; 64 * 1024];
    while written < size {
        progress.check()?;
        let limit = (size - written).min(buffer.len() as u64) as usize;
        let count = input
            .read(&mut buffer[..limit])
            .map_err(|e| io_error("Cannot read downloaded AppImage", e))?;
        if count == 0 {
            break;
        }
        file.write_all(&buffer[..count])
            .map_err(|e| io_error("Cannot write downloaded AppImage", e))?;
        written += count as u64;
        progress.bytes.store(written, Ordering::Relaxed);
    }
    progress.check()?;
    let mut extra = [0];
    if written != size
        || input
            .read(&mut extra)
            .map_err(|e| io_error("Cannot read downloaded AppImage", e))?
            != 0
    {
        return Err("Downloaded AppImage size does not match release metadata.".into());
    }
    Ok(())
}

fn transfer<T>(
    url: &str,
    size: u64,
    timeout: &str,
    read: impl FnOnce(&mut dyn Read) -> Result<T, String>,
) -> Result<T, String> {
    let size = size.to_string();
    // The validated URL is derived from the fixed repository and numeric tag.
    // Bound both curl's transfer and the number of bytes written to disk.
    let mut child = Command::new(CURL)
        .args([
            "-q",
            "--silent",
            "--show-error",
            "--fail",
            "--location",
            "--max-redirs",
            "5",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "10",
            "--max-time",
            timeout,
            "--max-filesize",
            &size,
            "--",
            url,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| io_error("Cannot start AppImage download", e))?;
    let copied = match child.stdout.take() {
        Some(mut stdout) => read(&mut stdout),
        None => Err("Cannot read AppImage download.".into()),
    };
    if copied.is_err() {
        let _ = child.kill();
    }
    let status = child
        .wait()
        .map_err(|e| io_error("Cannot finish AppImage download", e))?;
    let value = copied?;
    if !status.success() {
        return Err(format!("AppImage download failed ({status})."));
    }
    Ok(value)
}

fn verify_checksum_line(bytes: &[u8], asset: &Asset) -> Result<(), String> {
    let expected = format!("{}  {}\n", asset.digest, asset.name);
    if bytes != expected.as_bytes() || bytes.len() as u64 != asset.checksum_size {
        return Err(
            "Release checksum file does not match the AppImage digest and filename.".into(),
        );
    }
    Ok(())
}

pub(super) fn download(
    target: Arc<Target>,
    asset: Asset,
    progress: &Progress,
) -> Result<Prepared, String> {
    progress.check()?;
    let mut temporary = Temporary::create(target)?;
    let checksum = transfer(&asset.checksum_url, asset.checksum_size, "30", |input| {
        let mut bytes = Vec::new();
        input
            .take(asset.checksum_size + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| io_error("Cannot read release checksum", e))?;
        if bytes.len() as u64 != asset.checksum_size {
            return Err("Release checksum size does not match metadata.".into());
        }
        Ok(bytes)
    })?;
    verify_checksum_line(&checksum, &asset)?;
    progress.check()?;
    transfer(&asset.url, asset.size, "600", |input| {
        copy_exact(input, &mut temporary.file, asset.size, progress)
    })?;
    progress.check()?;
    temporary.verify(&asset)
}

pub(super) struct Prepared {
    temporary: Temporary,
    verified: Metadata,
}

impl Prepared {
    fn recheck(&self) -> Result<(), String> {
        let open = self
            .temporary
            .file
            .metadata()
            .map_err(|e| io_error("Cannot inspect verified AppImage", e))?;
        let named = fs::symlink_metadata(&self.temporary.path)
            .map_err(|e| io_error("Cannot inspect named update file", e))?;
        if !named.is_file()
            || !owner_safe(&named)
            || named.nlink() != 1
            || !same_contents(&named, &self.verified)
            || !same_contents(&open, &self.verified)
            || named.ctime() != self.verified.ctime()
            || named.ctime_nsec() != self.verified.ctime_nsec()
        {
            return Err("Verified AppImage changed before installation.".into());
        }
        Ok(())
    }

    // Called only with a fresh, safe-to-install decision from the UI.
    // Do not run the downloaded binary here; the launcher owns restart.
    pub(super) fn install(mut self) -> Result<(), String> {
        let target = Arc::clone(&self.temporary.target);
        target.recheck(1)?;
        self.recheck()?;

        let mode = target.original.mode() & 0o777;
        self.temporary
            .file
            .set_permissions(Permissions::from_mode(mode))
            .map_err(|e| io_error("Cannot set replacement AppImage permissions", e))?;
        self.temporary
            .file
            .sync_all()
            .map_err(|e| io_error("Cannot sync replacement AppImage", e))?;
        self.verified = self
            .temporary
            .file
            .metadata()
            .map_err(|e| io_error("Cannot inspect replacement AppImage", e))?;

        let mut backup_name = target.name.clone();
        backup_name.push(format!(".previous-{}", unique_suffix()?));
        let backup = target.entry(&backup_name);
        target.recheck(1)?;
        fs::hard_link(target.current(), &backup)
            .map_err(|e| io_error("Cannot retain previous AppImage", e))?;

        let before_replace = (|| {
            let old = fs::symlink_metadata(&backup)
                .map_err(|e| io_error("Cannot inspect previous AppImage", e))?;
            if !old.is_file() || !same_inode(&old, &target.original) {
                return Err("Previous AppImage backup does not match the current image.".into());
            }
            target.sync_directory()?;
            target.recheck(2)?;
            self.recheck()?;
            fs::rename(&self.temporary.path, target.current())
                .map_err(|e| io_error("Cannot atomically replace AppImage", e))
        })();
        if let Err(error) = before_replace {
            // Remove the redundant hard link only if the original is still at
            // its expected path. Otherwise leave the recovery copy untouched.
            if target.recheck(2).is_ok()
                && fs::symlink_metadata(&backup).is_ok_and(|m| same_inode(&m, &target.original))
            {
                fs::remove_file(&backup)
                    .map_err(|e| format!("{error} Backup cleanup failed: {e}"))?;
                target.sync_directory()?;
            }
            return Err(error);
        }

        self.temporary.armed = false;
        if let Err(error) = target.sync_directory() {
            // The replacement happened but its durability could not be confirmed.
            // Restore the old image and do not request restart.
            match fs::rename(&backup, target.current()) {
                Ok(()) => {
                    target.sync_directory().map_err(|e| {
                        format!("{error} Previous image restored but sync failed: {e}")
                    })?;
                    return Err(format!("{error} Previous image restored."));
                }
                Err(e) => {
                    return Err(format!(
                        "{error} Could not restore previous image: {e}. Recovery copy: {}",
                        target.parent.join(backup_name).display()
                    ));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::Write,
        os::unix::fs::{DirBuilderExt, symlink},
    };

    const DIGEST: &str = "731910b440138e99e3cb2697714d12f2e864ff33cd1b079cb3f7869c413c2c4c";

    fn image(payload: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0; MIN_SIZE as usize];
        bytes[..6].copy_from_slice(b"\x7fELF\x02\x01");
        bytes[8..11].copy_from_slice(b"AI\x02");
        bytes[18..20].copy_from_slice(&[62, 0]);
        bytes.extend_from_slice(payload);
        bytes
    }

    fn asset() -> Asset {
        let name = "KAT-Walk-0.4.0-x86_64.AppImage".to_owned();
        Asset {
            url: String::new(), // Tests never invoke curl.
            size: image(b"new").len() as u64,
            digest: DIGEST.into(),
            checksum_size: (67 + name.len()) as u64,
            name,
            checksum_url: String::new(),
        }
    }

    struct Fixture {
        directory: PathBuf,
        path: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let directory = fs::canonicalize(std::env::temp_dir())
                .unwrap()
                .join(format!(
                    "katwalk-appimage-test-{}",
                    unique_suffix().unwrap()
                ));
            fs::DirBuilder::new()
                .mode(0o700)
                .create(&directory)
                .unwrap();
            let path = directory.join("KAT-Walk.AppImage");
            fs::write(&path, image(b"old")).unwrap();
            fs::set_permissions(&path, Permissions::from_mode(0o755)).unwrap();
            Self { directory, path }
        }

        fn target(&self) -> Arc<Target> {
            Arc::new(Target::open(&self.path).unwrap())
        }

        fn stage(&self, asset: &Asset) -> Result<Prepared, String> {
            let mut temp = Temporary::create(self.target())?;
            copy_exact(
                image(b"new").as_slice(),
                &mut temp.file,
                asset.size,
                &Progress::default(),
            )?;
            temp.verify(asset)
        }

        fn entries(&self) -> Vec<PathBuf> {
            fs::read_dir(&self.directory)
                .unwrap()
                .map(|e| e.unwrap().path())
                .collect()
        }

        fn unchanged(&self) {
            assert_eq!(fs::read(&self.path).unwrap(), image(b"old"));
            assert_eq!(self.entries(), vec![self.path.clone()]);
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::set_permissions(&self.directory, Permissions::from_mode(0o700)).unwrap();
            fs::remove_dir_all(&self.directory).unwrap();
        }
    }

    #[test]
    fn verified_replacement_is_atomic_and_retains_previous_inode() {
        let fixture = Fixture::new();
        let old = fs::metadata(&fixture.path).unwrap();
        let prepared = fixture.stage(&asset()).unwrap();
        assert_eq!(
            fs::metadata(&prepared.temporary.path).unwrap().mode() & 0o777,
            0o500
        );
        assert_eq!(fs::read(&fixture.path).unwrap(), image(b"old"));
        prepared.install().unwrap();
        assert_eq!(fs::read(&fixture.path).unwrap(), image(b"new"));
        let new = fs::metadata(&fixture.path).unwrap();
        assert!(!same_inode(&old, &new));
        assert_eq!(new.mode() & 0o777, 0o755);
        let backups: Vec<_> = fixture
            .entries()
            .into_iter()
            .filter(|p| p != &fixture.path)
            .collect();
        assert_eq!(backups.len(), 1);
        assert!(
            backups[0]
                .file_name()
                .unwrap()
                .to_string_lossy()
                .contains(".previous-")
        );
        assert_eq!(fs::read(&backups[0]).unwrap(), image(b"old"));
        assert!(same_inode(&old, &fs::metadata(&backups[0]).unwrap()));
    }

    #[test]
    fn wrong_checksum_cleans_temporary_and_keeps_current() {
        let fixture = Fixture::new();
        let mut asset = asset();
        asset.digest = "0".repeat(64);
        assert!(fixture.stage(&asset).is_err());
        fixture.unchanged();
    }

    #[test]
    fn exact_size_bound_rejects_short_and_long_transfers() {
        let fixture = Fixture::new();
        let size = asset().size;
        for bytes in [image(b"n"), image(b"new plus unexpected bytes")] {
            let mut temp = Temporary::create(fixture.target()).unwrap();
            assert!(
                copy_exact(bytes.as_slice(), &mut temp.file, size, &Progress::default()).is_err()
            );
            assert!(temp.file.metadata().unwrap().len() <= size);
        }
        fixture.unchanged();
    }

    #[test]
    fn refuses_symlinks_writable_files_unsafe_directories_and_hardlinks() {
        let fixture = Fixture::new();
        let link = fixture.directory.join("linked.AppImage");
        symlink(&fixture.path, &link).unwrap();
        assert!(Target::open(&link).is_err());
        fs::remove_file(&link).unwrap();
        fs::hard_link(&fixture.path, &link).unwrap();
        assert!(Target::open(&fixture.path).is_err());
        fs::remove_file(&link).unwrap();
        fs::set_permissions(&fixture.path, Permissions::from_mode(0o775)).unwrap();
        assert!(Target::open(&fixture.path).is_err());
        fs::set_permissions(&fixture.path, Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&fixture.directory, Permissions::from_mode(0o770)).unwrap();
        assert!(Target::open(&fixture.path).is_err());
        fs::set_permissions(&fixture.directory, Permissions::from_mode(0o700)).unwrap();
        assert!(Target::open(&fixture.path).is_ok());
    }

    #[test]
    fn changed_current_image_is_not_overwritten() {
        let fixture = Fixture::new();
        let prepared = fixture.stage(&asset()).unwrap();
        let replacement = fixture.directory.join("unrelated");
        fs::write(&replacement, image(b"unrelated")).unwrap();
        fs::set_permissions(&replacement, Permissions::from_mode(0o755)).unwrap();
        fs::rename(&replacement, &fixture.path).unwrap();
        assert!(prepared.install().is_err());
        assert_eq!(fs::read(&fixture.path).unwrap(), image(b"unrelated"));
        assert_eq!(fixture.entries(), vec![fixture.path.clone()]);
    }

    #[test]
    fn changed_verified_file_is_not_installed() {
        let fixture = Fixture::new();
        let mut prepared = fixture.stage(&asset()).unwrap();
        prepared.temporary.file.seek(SeekFrom::End(0)).unwrap();
        prepared.temporary.file.write_all(b"tamper").unwrap();
        assert!(prepared.install().is_err());
        fixture.unchanged();
    }

    #[test]
    fn unsafe_gate_defers_and_cancellation_discards_verified_download() {
        let fixture = Fixture::new();
        let mut updates = super::super::Updates {
            target: Some(fixture.target()),
            prepared: Some(fixture.stage(&asset()).unwrap()),
            opted_in: true,
            ..Default::default()
        };
        updates.maybe_install(false);
        assert!(updates.prepared.is_some());
        assert!(!updates.take_restart_request());
        assert_eq!(fs::read(&fixture.path).unwrap(), image(b"old"));
        updates.cancel_update();
        updates.maybe_install(true);
        assert!(!updates.take_restart_request());
        fixture.unchanged();
    }

    #[test]
    fn opted_in_verified_update_installs_once_when_gate_becomes_safe() {
        let fixture = Fixture::new();
        let mut updates = super::super::Updates {
            target: Some(fixture.target()),
            prepared: Some(fixture.stage(&asset()).unwrap()),
            opted_in: true,
            ..Default::default()
        };
        updates.maybe_install(false);
        updates.maybe_install(true);
        assert!(updates.take_restart_request());
        assert!(!updates.take_restart_request());
        assert_eq!(fs::read(&fixture.path).unwrap(), image(b"new"));
        assert_eq!(fixture.entries().len(), 2);
    }

    #[test]
    fn checksum_file_must_match_digest_and_exact_filename() {
        let asset = asset();
        let valid = format!("{}  {}\n", asset.digest, asset.name);
        assert!(verify_checksum_line(valid.as_bytes(), &asset).is_ok());
        for invalid in [
            format!("{}  {}\n", "0".repeat(64), asset.name),
            format!("{}  other.AppImage\n", asset.digest),
            format!("{valid}{valid}"),
        ] {
            assert!(verify_checksum_line(invalid.as_bytes(), &asset).is_err());
        }
    }

    #[test]
    fn progress_is_bounded_and_cancelled_copy_is_not_written() {
        let fixture = Fixture::new();
        let mut temporary = Temporary::create(fixture.target()).unwrap();
        let progress = Progress::default();
        progress.cancel();
        assert!(
            copy_exact(
                image(b"new").as_slice(),
                &mut temporary.file,
                asset().size,
                &progress
            )
            .is_err()
        );
        assert_eq!(progress.bytes(), 0);
        assert_eq!(temporary.file.metadata().unwrap().len(), 0);
        let progress = Progress::default();
        copy_exact(
            image(b"new").as_slice(),
            &mut temporary.file,
            asset().size,
            &progress,
        )
        .unwrap();
        assert_eq!(progress.bytes(), asset().size);
    }
}
