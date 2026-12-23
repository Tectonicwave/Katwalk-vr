use super::*;

#[test]
fn xr_recenter_notification_is_consumed_once() {
    let dir = std::env::temp_dir().join(format!("katwalk-recenter-test-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("recenter");

    assert!(!take_xr_recenter(&path));

    fs::write(&path, []).unwrap();

    assert!(take_xr_recenter(&path));
    assert!(!take_xr_recenter(&path));

    fs::remove_dir(dir).unwrap();
}

#[test]
fn hmd_pose_requires_live_sequence_and_finite_valid_heading() {
    let mut reader = HmdYaw::default();
    let start = Instant::now();
    let mut bytes = [0u8; 168];
    bytes[0..4].copy_from_slice(&1u32.to_le_bytes());
    bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
    bytes[160..164].copy_from_slice(&32f32.to_le_bytes());

    assert_eq!(reader.observe(&bytes, start), None);

    bytes[0..4].copy_from_slice(&2u32.to_le_bytes());

    assert_eq!(
        reader.observe(&bytes, start + Duration::from_millis(20)),
        Some(32.)
    );
    assert_eq!(reader.observe(&bytes, start + Duration::from_secs(3)), None);

    bytes[0..4].copy_from_slice(&3u32.to_le_bytes());
    bytes[4..8].copy_from_slice(&0u32.to_le_bytes());

    assert_eq!(reader.observe(&bytes, start + Duration::from_secs(4)), None);

    bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
    bytes[160..164].copy_from_slice(&f32::NAN.to_le_bytes());

    assert_eq!(reader.observe(&bytes, start + Duration::from_secs(4)), None);
}

#[test]
fn pose_reader_rejects_unsafe_and_incomplete_files() {
    use std::os::unix::fs::symlink;

    let dir = std::env::temp_dir().join(format!("katwalk-pose-files-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("poses");
    let link = dir.join("link");
    let fifo = dir.join("fifo");

    fs::write(&path, [0; POSE_FRAME_BYTES - 1]).unwrap();
    assert!(read_pose_frame(&path).is_err());

    let frame = [1; POSE_FRAME_BYTES];
    fs::write(&path, frame).unwrap();
    assert_eq!(read_pose_frame(&path).unwrap(), Some(frame));

    symlink(&path, &link).unwrap();
    assert!(read_pose_frame(&link).is_err());

    let fifo_name = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: mkfifo reads the NUL-terminated path supplied above.
    assert_eq!(unsafe { libc::mkfifo(fifo_name.as_ptr(), 0o600) }, 0);
    assert!(read_pose_frame(&fifo).is_err());

    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn xr_recenter_is_preserved_while_muted_or_without_hmd() {
    let dir = std::env::temp_dir().join(format!(
        "katwalk-recenter-preserve-test-{}",
        std::process::id()
    ));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("recenter");
    fs::write(&path, []).unwrap();
    let mut session = SensorSession::new();
    let ui = AtomicBool::new(false);

    assert!(!session.apply_recenter(false, true, Some(15.0), &ui, &path));
    assert!(path.exists());
    assert!(!session.apply_recenter(false, false, None, &ui, &path));
    assert!(path.exists());
    assert!(session.apply_recenter(false, false, Some(15.0), &ui, &path));
    assert!(!path.exists());
    assert_eq!(session.model.recenter_seq, 1);

    fs::remove_dir_all(dir).unwrap();
}
