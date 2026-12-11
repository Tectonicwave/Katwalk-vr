//! Runtime acknowledgements are intentionally distinct from hardware telemetry.

use std::fs;
use std::path::Path;
use std::time::Duration;

const ACK_FRAME_BYTES: usize = 20;
const ACK_PID_OFFSET: usize = 0;
const ACK_SEQUENCE_OFFSET: usize = 4;
const ACK_FLAGS_OFFSET: usize = 8;
const ACK_X_OFFSET: usize = 12;
const ACK_Y_OFFSET: usize = 16;
pub(crate) const ACK_READY: u32 = 1;
pub(crate) const ACK_ERROR: u32 = 2;
const ACK_MAX_AGE: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Backend {
    OpenXr,
    OpenVr,
    Gamepad,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Ack {
    pub backend: Backend,
    pub flags: u32,
    pub x: f32,
    pub y: f32,
}

fn parse(name: &str, bytes: &[u8]) -> Option<Ack> {
    let (backend_name, process_id) = name.strip_prefix("output-")?.rsplit_once('-')?;
    let backend = match backend_name {
        "openxr" => Backend::OpenXr,
        "openvr" => Backend::OpenVr,
        "gamepad" => Backend::Gamepad,
        _ => return None,
    };

    if bytes.len() != ACK_FRAME_BYTES {
        return None;
    }

    let read_word = |n: usize| u32::from_le_bytes(bytes[n..n + 4].try_into().unwrap());
    let pid = process_id.parse::<u32>().ok()?;

    if pid == 0
        || read_word(ACK_PID_OFFSET) != pid
        || read_word(ACK_SEQUENCE_OFFSET) == 0
        || !matches!(read_word(ACK_FLAGS_OFFSET), ACK_READY | ACK_ERROR)
    {
        return None;
    }

    let x = f32::from_bits(read_word(ACK_X_OFFSET));
    let y = f32::from_bits(read_word(ACK_Y_OFFSET));

    if !x.is_finite() || !y.is_finite() || x.abs() > 1.0 || y.abs() > 1.0 {
        return None;
    }

    Some(Ack {
        backend,
        flags: read_word(ACK_FLAGS_OFFSET),
        x,
        y,
    })
}

pub(crate) fn live() -> Vec<Ack> {
    let Ok(entries) = fs::read_dir("/tmp/katwalk") else {
        return Vec::new();
    };

    let mut result = Vec::new();

    for entry in entries.flatten() {
        let name = entry.file_name();

        let Some(name) = name.to_str() else { continue };
        if !name.starts_with("output-") {
            continue;
        }
        if !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if meta.len() != ACK_FRAME_BYTES as u64
            || !meta
                .modified()
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age <= ACK_MAX_AGE)
        {
            continue;
        }
        let Ok(first) = fs::read(entry.path()) else {
            continue;
        };
        let Ok(second) = fs::read(entry.path()) else {
            continue;
        };
        if first != second {
            continue;
        }
        let Some(ack) = parse(name, &first) else {
            continue;
        };
        let Some((_, id)) = name.rsplit_once('-') else {
            continue;
        };
        if !Path::new("/proc").join(id).exists() {
            continue;
        }

        result.push(ack);
    }

    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_requires_valid_pid_sequence_flags_and_axes() {
        let mut bytes = Vec::new();

        for word in [123u32, 7, 1, 0.5f32.to_bits(), (-0.25f32).to_bits()] {
            bytes.extend(word.to_le_bytes());
        }

        let ack = parse("output-openvr-123", &bytes).unwrap();

        assert_eq!(ack.backend, Backend::OpenVr);
        assert_eq!(ack.x, 0.5);
        assert!(parse("output-openvr-124", &bytes).is_none());
        assert!(parse("output-openvr-123", &bytes[..19]).is_none());

        bytes[12..16].copy_from_slice(&f32::NAN.to_bits().to_le_bytes());

        assert!(parse("output-openvr-123", &bytes).is_none());
    }
}
