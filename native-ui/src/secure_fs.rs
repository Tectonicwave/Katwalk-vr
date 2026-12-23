//! Shared file ownership, locking and atomic publication primitives.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

pub fn effective_uid() -> u32 {
    // SAFETY: geteuid takes no arguments and does not dereference memory.
    unsafe { libc::geteuid() }
}

pub fn owned_regular_file(metadata: &fs::Metadata) -> bool {
    metadata.is_file() && metadata.nlink() == 1 && metadata.uid() == effective_uid()
}

pub fn trusted_shared_file(metadata: &fs::Metadata) -> bool {
    owned_regular_file(metadata) && metadata.mode() & 0o022 == 0
}

pub fn trusted_directory(metadata: &fs::Metadata) -> bool {
    metadata.is_dir()
        && ((metadata.uid() == effective_uid() && metadata.mode() & 0o022 == 0)
            || (metadata.uid() == 0 && metadata.mode() & 0o1000 != 0))
}

pub fn trusted_shared_parent(path: &Path) -> bool {
    path.parent()
        .and_then(|parent| fs::symlink_metadata(parent).ok())
        .is_some_and(|metadata| trusted_directory(&metadata))
}

pub fn sync_directory(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

pub fn create_shared_dir(path: &Path) -> io::Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            match fs::DirBuilder::new()
                .recursive(true)
                .mode(0o755)
                .create(path)
            {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
            fs::symlink_metadata(path)?
        }
        Err(error) => return Err(error),
    };
    if !metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "runtime directory must not be a symlink or non-directory",
        ));
    }
    if metadata.uid() == effective_uid() && metadata.mode() & 0o022 != 0 {
        let mode = metadata.mode() & 0o777 & !0o022;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    } else if !trusted_directory(&metadata) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "runtime directory must be owned by this user",
        ));
    }

    Ok(())
}

pub fn ensure_private_dir(path: &Path) -> io::Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {
            let parent = path.parent().unwrap_or_else(|| Path::new("."));
            sync_directory(parent)?;
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || metadata.uid() != effective_uid() || metadata.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "private directory must be owned by this user and not a symlink",
        ));
    }
    Ok(())
}

pub fn open_private_file(path: &Path, create: bool) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(create)
        .create(create)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.uid() != effective_uid()
        || metadata.mode() & 0o077 != 0
        || metadata.nlink() != 1
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "file must be a private regular file owned by this user",
        ));
    }
    Ok(file)
}

pub fn lock_exclusive(file: &File) -> io::Result<()> {
    loop {
        // SAFETY: flock operates on the descriptor owned by file and passes no pointers.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

pub fn try_lock_exclusive(file: &File) -> io::Result<()> {
    // SAFETY: flock operates on the descriptor owned by file and passes no pointers.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub fn open_lock_file(path: &Path, create: bool) -> io::Result<File> {
    if create && let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let flags = if create {
        libc::O_RDWR | libc::O_CREAT
    } else {
        libc::O_RDONLY
    };
    let file = OpenOptions::new()
        .read(true)
        .write(create)
        .custom_flags(flags | libc::O_CLOEXEC | libc::O_NOFOLLOW)
        .mode(0o600)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.uid() != effective_uid() || metadata.nlink() != 1 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "lock file must be an owned regular file",
        ));
    }
    Ok(file)
}

fn temp_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    name.push(format!(
        ".tmp.{}.{}",
        std::process::id(),
        TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ));
    path.with_file_name(name)
}

fn create_temp(path: &Path, mode: u32) -> io::Result<(PathBuf, File)> {
    let temp = temp_path(path);
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&temp)?;
    Ok((temp, file))
}

fn write_synced(mut file: File, data: &[u8]) -> io::Result<()> {
    file.write_all(data)?;
    file.sync_all()
}

fn parent_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

/// Replace `path` atomically after file and directory sync. `before_rename`
/// re-checks optimistic preconditions while the temporary file is durable.
pub fn atomic_replace_checked(
    path: &Path,
    data: &[u8],
    mode: u32,
    preserve_mode: bool,
    before_rename: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let (temp, mut file) = create_temp(path, mode)?;
    let result = (|| {
        if preserve_mode {
            match fs::symlink_metadata(path) {
                Ok(metadata) if metadata.is_file() => {
                    file.set_permissions(fs::Permissions::from_mode(metadata.mode() & 0o777))?;
                }
                Ok(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "existing path is not a regular file",
                    ));
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        before_rename()?;
        fs::rename(&temp, path)?;
        sync_directory(parent_dir(path))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

pub fn atomic_replace(path: &Path, data: &[u8], mode: u32, preserve_mode: bool) -> io::Result<()> {
    atomic_replace_checked(path, data, mode, preserve_mode, || Ok(()))
}

/// Publish a new file without replacing an existing one.
pub fn atomic_create(path: &Path, data: &[u8], mode: u32) -> io::Result<()> {
    let (temp, file) = create_temp(path, mode)?;
    let result = write_synced(file, data).and_then(|()| {
        fs::hard_link(&temp, path)?;
        fs::remove_file(&temp)?;
        sync_directory(parent_dir(path))
    });
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

pub fn read_bounded(mut file: File, limit: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    (&mut file).take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file exceeds size limit",
        ));
    }
    Ok(bytes)
}

pub fn read_shared_bounded(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    if !trusted_shared_file(&metadata) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "file is not an owned shared regular file",
        ));
    }
    read_bounded(file, limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(PathBuf);
    impl Temp {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("katwalk-secure-fs-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn atomic_replace_preserves_mode_and_failure_keeps_original() {
        let temp = Temp::new("replace");
        let path = temp.0.join("value");
        atomic_replace(&path, b"first", 0o600, true).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        atomic_replace(&path, b"second", 0o600, true).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"second");
        assert_eq!(fs::symlink_metadata(&path).unwrap().mode() & 0o777, 0o640);
        let error = atomic_replace_checked(&path, b"third", 0o600, true, || {
            Err(io::Error::other("precondition changed"))
        });
        assert!(error.is_err());
        assert_eq!(fs::read(&path).unwrap(), b"second");
    }

    #[test]
    fn atomic_create_never_replaces_existing_file() {
        let temp = Temp::new("create");
        let path = temp.0.join("value");
        atomic_create(&path, b"first", 0o600).unwrap();
        assert!(atomic_create(&path, b"second", 0o600).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"first");
        assert_eq!(fs::symlink_metadata(&path).unwrap().nlink(), 1);
    }

    #[test]
    fn bounded_read_rejects_oversized_input() {
        let temp = Temp::new("bounded");
        let path = temp.0.join("value");
        fs::write(&path, b"12345").unwrap();
        assert_eq!(read_shared_bounded(&path, 5).unwrap(), b"12345");
        assert!(read_shared_bounded(&path, 4).is_err());
    }
}
