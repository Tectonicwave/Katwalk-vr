//! The existing global OpenXR wrist HUD configuration. No new runtime keys.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub struct Placement {
    pub hand: bool,
    pub offset: [f32; 3],
    pub rot: [f32; 3],
    pub width: f32,
    pub face_show: f32,
    pub face_hide: f32,
    pub max_dist: f32,
    pub hold: u32,
    pub always: bool,
    pub locked: bool,
}

impl Default for Placement {
    fn default() -> Self {
        Self {
            hand: false,
            offset: [0.0, 0.02, 0.10],
            rot: [-90.0, 0.0, 0.0],
            width: 0.13,
            face_show: 0.50,
            face_hide: 0.30,
            max_dist: 0.65,
            hold: 6,
            always: false,
            locked: false,
        }
    }
}

const KEYS: [&str; 10] = [
    "hand",
    "offset",
    "rot",
    "width",
    "face_show",
    "face_hide",
    "max_dist",
    "hold",
    "always",
    "locked",
];

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

#[cfg(not(test))]
pub fn path() -> io::Result<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|s| !s.is_empty())
                .map(|s| PathBuf::from(s).join(".config"))
        })
        .ok_or_else(|| invalid("Neither XDG_CONFIG_HOME nor HOME is set"))?;
    Ok(base.join("katwalk/hud.conf"))
}

fn scalar(value: &str) -> io::Result<f32> {
    let value = value
        .trim()
        .parse::<f32>()
        .map_err(|_| invalid("Expected a number"))?;
    if !value.is_finite() {
        return Err(invalid("Non-finite value"));
    }
    Ok(value)
}

fn triple(value: &str) -> io::Result<[f32; 3]> {
    let values = value
        .split(',')
        .map(scalar)
        .collect::<io::Result<Vec<_>>>()?;
    values
        .try_into()
        .map_err(|_| invalid("Expected three comma-separated numbers"))
}

fn flag(value: &str) -> io::Result<bool> {
    match scalar(value)? {
        0.0 => Ok(false),
        1.0 => Ok(true),
        _ => Err(invalid("Expected 0 or 1")),
    }
}

fn line_key(line: &str) -> io::Result<Option<(&str, &str)>> {
    let content = line.split('#').next().unwrap_or("").trim();
    if content.is_empty() {
        return Ok(None);
    }
    let (key, value) = content
        .split_once('=')
        .ok_or_else(|| invalid("Expected key = value"))?;
    let key = key.trim();
    if key.is_empty()
        || !key
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
        || value.trim().is_empty()
    {
        return Err(invalid("Malformed key or value"));
    }
    Ok(Some((key, value.trim())))
}

impl Placement {
    fn validate(&self) -> io::Result<()> {
        if !self.offset.iter().chain(&self.rot).all(|n| n.is_finite())
            || !self.width.is_finite()
            || self.width <= 0.0
            || !self.max_dist.is_finite()
            || self.max_dist <= 0.0
            || !(-1.0..=1.0).contains(&self.face_hide)
            || !(-1.0..=1.0).contains(&self.face_show)
            || self.face_hide > self.face_show
            || self.hold == 0
            || self.hold > i32::MAX as u32
        {
            return Err(invalid("HUD placement or visibility values are invalid"));
        }
        Ok(())
    }

    fn parse(text: &str) -> io::Result<Self> {
        let mut result = Self::default();
        let mut seen = [false; KEYS.len()];
        for (index, line) in text.lines().enumerate() {
            let context = |e: io::Error| invalid(format!("hud.conf line {}: {e}", index + 1));
            let Some((key, value)) = line_key(line).map_err(context)? else {
                continue;
            };
            let Some(slot) = KEYS.iter().position(|k| *k == key) else {
                continue; // Preserve unknown keys byte-for-byte.
            };
            if seen[slot] {
                return Err(invalid(format!(
                    "hud.conf line {}: duplicate {key}",
                    index + 1
                )));
            }
            seen[slot] = true;
            // The C++ parser does not recognize indented keys.
            if !line.starts_with(key) {
                return Err(invalid(format!(
                    "hud.conf line {}: indented {key}",
                    index + 1
                )));
            }
            match key {
                "hand" => result.hand = flag(value).map_err(context)?,
                "offset" => result.offset = triple(value).map_err(context)?,
                "rot" => result.rot = triple(value).map_err(context)?,
                "width" => result.width = scalar(value).map_err(context)?,
                "face_show" => result.face_show = scalar(value).map_err(context)?,
                "face_hide" => result.face_hide = scalar(value).map_err(context)?,
                "max_dist" => result.max_dist = scalar(value).map_err(context)?,
                "hold" => {
                    let n = value.trim().parse::<f64>().map_err(|_| {
                        invalid(format!("hud.conf line {}: invalid hold", index + 1))
                    })?;
                    if !n.is_finite() || n < 1.0 || n >= 2147483648.0 || n.fract() != 0.0 {
                        return Err(invalid(format!(
                            "hud.conf line {}: invalid hold",
                            index + 1
                        )));
                    }
                    result.hold = n as u32;
                }
                "always" => result.always = flag(value).map_err(context)?,
                "locked" => result.locked = flag(value).map_err(context)?,
                _ => unreachable!(),
            }
        }
        result.validate()?;
        Ok(result)
    }

    fn values(&self) -> [String; KEYS.len()] {
        let xyz = |v: [f32; 3]| format!("{}, {}, {}", v[0], v[1], v[2]);
        [
            u8::from(self.hand).to_string(),
            xyz(self.offset),
            xyz(self.rot),
            self.width.to_string(),
            self.face_show.to_string(),
            self.face_hide.to_string(),
            self.max_dist.to_string(),
            self.hold.to_string(),
            u8::from(self.always).to_string(),
            u8::from(self.locked).to_string(),
        ]
    }

    fn encode(&self, original: &str) -> io::Result<String> {
        self.validate()?;
        // Refuse an invalid original even if the caller supplied a valid draft.
        Self::parse(original)?;
        let values = self.values();
        let mut written = [false; KEYS.len()];
        let mut out = String::new();
        for line in original.split_inclusive('\n') {
            if let Some((key, _)) = line_key(line)?
                && let Some(slot) = KEYS.iter().position(|k| *k == key)
            {
                out.push_str(&format!("{key} = {}", values[slot]));
                if let Some((_, comment)) = line.trim_end_matches(['\n', '\r']).split_once('#') {
                    out.push_str("  #");
                    out.push_str(comment);
                }
                out.push('\n');
                written[slot] = true;
            } else {
                out.push_str(line);
            }
        }
        for (index, key) in KEYS.iter().enumerate() {
            if !written[index] {
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str(&format!("{key} = {}\n", values[index]));
            }
        }
        Ok(out)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Original {
    text: String,
    device: u64,
    inode: u64,
    mode: u32,
    modified: (i64, i64),
    changed: (i64, i64),
}

fn checked_meta(file: &File) -> io::Result<fs::Metadata> {
    let meta = file.metadata()?;
    if !crate::secure_fs::trusted_shared_file(&meta) {
        return Err(invalid(
            "HUD configuration must be a private, user-owned regular file",
        ));
    }
    Ok(meta)
}

fn original(path: &Path) -> io::Result<Option<Original>> {
    let mut file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let before = checked_meta(&file)?;
    let mut text = String::new();
    // The format is a small text configuration. Reject oversized inputs rather
    // than reading arbitrary amounts from an unexpected file.
    (&mut file).take(65_537).read_to_string(&mut text)?;
    let after = checked_meta(&file)?;
    if text.len() > 65_536 {
        return Err(invalid("HUD configuration exceeds 64 KiB"));
    }
    if (
        before.mtime(),
        before.mtime_nsec(),
        before.ctime(),
        before.ctime_nsec(),
        before.len(),
    ) != (
        after.mtime(),
        after.mtime_nsec(),
        after.ctime(),
        after.ctime_nsec(),
        after.len(),
    ) || after.len() != text.len() as u64
    {
        return Err(invalid("HUD configuration changed during reading; reload"));
    }
    Ok(Some(Original {
        text,
        device: after.dev(),
        inode: after.ino(),
        mode: after.mode() & 0o777,
        modified: (after.mtime(), after.mtime_nsec()),
        changed: (after.ctime(), after.ctime_nsec()),
    }))
}

#[derive(Debug)]
pub struct Snapshot {
    path: PathBuf,
    original: Option<Original>,
    pub placement: Placement,
}

impl Snapshot {
    pub fn test_preview() -> Self {
        Self {
            path: PathBuf::new(),
            original: None,
            placement: Placement::default(),
        }
    }

    pub fn load(path: PathBuf) -> io::Result<Self> {
        let original = original(&path)?;
        let placement = Placement::parse(original.as_ref().map_or("", |o| &o.text))?;
        Ok(Self {
            path,
            original,
            placement,
        })
    }

    pub fn missing(&self) -> bool {
        self.original.is_none()
    }

    pub fn apply(&self, draft: &Placement) -> io::Result<()> {
        let text = draft.encode(self.original.as_ref().map_or("", |o| &o.text))?;
        let parent = self
            .path
            .parent()
            .ok_or_else(|| invalid("No HUD configuration directory"))?;
        fs::create_dir_all(parent)?;
        let parent_meta = fs::symlink_metadata(parent)?;
        if !parent_meta.is_dir()
            // SAFETY: getuid takes no arguments and does not dereference memory.
            || parent_meta.uid() != unsafe { libc::getuid() }
            || parent_meta.mode() & 0o022 != 0
        {
            return Err(invalid(
                "HUD configuration directory must be owned by the current user",
            ));
        }
        self.check_unchanged()?;
        // Existing C++ writers do not share a lock. This optimistic check
        // is not an atomic CAS, so the UI additionally requires idle editing.
        crate::secure_fs::atomic_replace_checked(&self.path, text.as_bytes(), 0o600, true, || {
            self.check_unchanged()
        })
    }

    fn check_unchanged(&self) -> io::Result<()> {
        if original(&self.path)? != self.original {
            return Err(io::Error::other(
                "HUD settings changed externally. Reload before applying.",
            ));
        }
        Ok(())
    }
}

// The default overlay holds this exact lock for its writer lifetime. Never
// create or truncate the lock from the desktop settings UI.
#[cfg(not(test))]
pub fn idle_overlay_guard() -> io::Result<Option<File>> {
    let file = match crate::secure_fs::open_lock_file(Path::new("/tmp/katwalk/hud.lock"), false) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    match crate::secure_fs::try_lock_exclusive(&file) {
        Ok(()) => Ok(Some(file)),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Err(io::Error::other(
            "HUD overlay is running; stop it before applying",
        )),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let p = std::env::temp_dir().join(format!(
                "katwalk-vr-config-test-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&p).unwrap();
            Self(p)
        }
        fn path(&self) -> PathBuf {
            self.0.join("hud.conf")
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn defaults_and_round_trip_preserve_unknown_and_comments() {
        let initial =
            "# wrist\nwidth = 0.2 # original\nfuture_key = unknown data\noffset = 0, 0.03, 0.1\n";
        let mut draft = Placement::parse(initial).unwrap();
        draft.hand = true;
        draft.offset[0] = -0.07;
        let output = draft.encode(initial).unwrap();
        assert!(output.contains("future_key = unknown data\n"));
        assert!(output.contains("# wrist\n"));
        assert!(output.contains("width = 0.2  # original"));
        assert_eq!(Placement::parse(&output).unwrap(), draft);
        assert_eq!(Placement::parse("").unwrap(), Placement::default());
    }

    #[test]
    fn reject_malformed_without_modification() {
        let fixture = Fixture::new();
        let path = fixture.path();
        for value in [
            "width = NaN",
            "offset = 0, 1",
            "hand = 2",
            "width = 0.2\nwidth = 0.3",
            "invalid text",
            " width = 0.2",
            "face_show = 0.2\nface_hide = 0.8",
            "hold = 1.5",
        ] {
            fs::write(&path, value).unwrap();
            assert!(Snapshot::load(path.clone()).is_err(), "{value}");
            assert_eq!(fs::read_to_string(&path).unwrap(), value);
        }
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(64))]

        #[test]
        fn placement_encode_parse_round_trip(
            hand in proptest::prelude::any::<bool>(),
            offset in proptest::prelude::prop::array::uniform3(-10.0f32..10.0),
            rot in proptest::prelude::prop::array::uniform3(-360.0f32..360.0),
            width in 0.01f32..5.0,
            hide in -1.0f32..1.0,
            show_delta in 0.0f32..2.0,
            max_dist in 0.01f32..5.0,
            hold in 1u32..i32::MAX as u32,
            always in proptest::prelude::any::<bool>(),
            locked in proptest::prelude::any::<bool>(),
        ) {
            let placement = Placement {
                hand,
                offset,
                rot,
                width,
                face_show: (hide + show_delta).min(1.0),
                face_hide: hide,
                max_dist,
                hold,
                always,
                locked,
            };
            let encoded = placement.encode("").unwrap();
            let parsed = Placement::parse(&encoded).unwrap();
            proptest::prop_assert_eq!(parsed, placement);
        }

        #[test]
        fn arbitrary_config_text_never_panics(text in ".*") {
            if let Ok(placement) = Placement::parse(&text) {
                proptest::prop_assert!(placement.width.is_finite() && placement.width > 0.0);
                proptest::prop_assert!(placement.face_hide <= placement.face_show);
            }
        }
    }

    #[test]
    fn save_new_and_existing_but_reject_external_edit_and_symlink() {
        let fixture = Fixture::new();
        let path = fixture.path();
        let snapshot = Snapshot::load(path.clone()).unwrap();
        assert!(snapshot.missing());
        let mut draft = snapshot.placement.clone();
        draft.width = 0.22;
        snapshot.apply(&draft).unwrap();
        let snapshot = Snapshot::load(path.clone()).unwrap();
        assert_eq!(snapshot.placement, draft);
        fs::write(&path, "width = 0.3\n").unwrap();
        assert!(snapshot.apply(&draft).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "width = 0.3\n");
        let snapshot = Snapshot::load(path.clone()).unwrap();
        snapshot.apply(&draft).unwrap();
        assert_eq!(Snapshot::load(path.clone()).unwrap().placement, draft);
        fs::remove_file(&path).unwrap();
        let target = fixture.0.join("target");
        fs::write(&target, "width = 0.4\n").unwrap();
        symlink(&target, &path).unwrap();
        assert!(Snapshot::load(path.clone()).is_err());
        assert_eq!(fs::read_to_string(target).unwrap(), "width = 0.4\n");
    }
}
