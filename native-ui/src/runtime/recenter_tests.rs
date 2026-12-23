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
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("poses");
    let link = dir.join("link");
    let fifo = dir.join("fifo");
    let now = Instant::now();
    let mut frame = [0u8; POSE_FRAME_BYTES];
    frame[0..4].copy_from_slice(&1u32.to_le_bytes());
    frame[4..8].copy_from_slice(&1u32.to_le_bytes());
    frame[160..164].copy_from_slice(&32f32.to_le_bytes());

    fs::write(&path, &frame[..POSE_FRAME_BYTES - 1]).unwrap();
    let mut reader = HmdYaw::default();
    assert_eq!(reader.poll_path(&path, now), None);

    fs::write(&path, frame).unwrap();
    assert_eq!(
        reader.poll_path(&path, now + Duration::from_millis(300)),
        None
    );
    frame[0..4].copy_from_slice(&2u32.to_le_bytes());
    fs::write(&path, frame).unwrap();
    assert_eq!(
        reader.poll_path(&path, now + Duration::from_millis(600)),
        Some(32.0)
    );

    symlink(&path, &link).unwrap();
    let mut linked = HmdYaw::default();
    assert_eq!(linked.poll_path(&link, now), None);
    assert_eq!(
        linked.poll_path(&link, now + Duration::from_millis(300)),
        None
    );

    let fifo_name = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: mkfifo reads the NUL-terminated path supplied above.
    assert_eq!(unsafe { libc::mkfifo(fifo_name.as_ptr(), 0o600) }, 0);
    let mut fifo_reader = HmdYaw::default();
    assert_eq!(fifo_reader.poll_path(&fifo, now), None);

    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn pose_reader_follows_replaced_pose_file() {
    let dir = std::env::temp_dir().join(format!("katwalk-pose-replace-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("poses");
    let replacement = dir.join("replacement");
    let now = Instant::now();
    let write_frame = |target: &Path, seq: u32| {
        let mut frame = [0u8; POSE_FRAME_BYTES];
        frame[0..4].copy_from_slice(&seq.to_le_bytes());
        frame[4..8].copy_from_slice(&1u32.to_le_bytes());
        frame[160..164].copy_from_slice(&(seq as f32).to_le_bytes());
        fs::write(target, frame).unwrap();
    };
    let missing = dir.join("missing");
    write_frame(&path, 1);
    let mut reader = VrPoseReaders::default();
    assert_eq!(reader.poll_paths(&path, &missing, now), None);
    write_frame(&path, 2);
    assert_eq!(
        reader.poll_paths(&path, &missing, now + Duration::from_millis(100)),
        Some(2.0)
    );
    write_frame(&replacement, 3);
    fs::rename(&replacement, &path).unwrap();
    assert_eq!(
        reader.poll_paths(&path, &missing, now + Duration::from_millis(200)),
        Some(2.0)
    );
    assert_eq!(
        reader.poll_paths(&path, &missing, now + Duration::from_millis(400)),
        Some(3.0)
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn xr_recenter_check_is_throttled_to_period() {
    let dir = std::env::temp_dir().join(format!(
        "katwalk-recenter-throttle-test-{}",
        std::process::id()
    ));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("recenter");
    let start = Instant::now();
    let mut session = SensorSession::new();
    fs::write(&path, []).unwrap();
    assert!(session.runtime_recenter_request(false, Some(10.0), &path, start));
    fs::write(&path, []).unwrap();
    assert!(!session.runtime_recenter_request(
        false,
        Some(10.0),
        &path,
        start + RECENTER_CHECK_PERIOD - Duration::from_millis(1)
    ));
    assert!(path.exists());
    assert!(session.runtime_recenter_request(
        false,
        Some(10.0),
        &path,
        start + RECENTER_CHECK_PERIOD
    ));
    assert!(!path.exists());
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
    let now = Instant::now();
    assert!(!session.runtime_recenter_request(true, Some(15.0), &path, now));
    assert!(path.exists());
    assert!(!session.runtime_recenter_request(false, None, &path, now));
    assert!(path.exists());
    let runtime_recenter = session.runtime_recenter_request(false, Some(15.0), &path, now);
    assert!(runtime_recenter);
    assert!(!path.exists());
    assert!(session.apply_recenter(false, false, Some(15.0), &ui, runtime_recenter));
    assert_eq!(session.model.recenter_seq, 1);

    session.replay_mode = true;
    session.replay_xr_recenter = true;
    fs::write(&path, []).unwrap();
    assert!(!session.runtime_recenter_request(true, Some(15.0), &path, now));
    assert!(session.replay_xr_recenter);
    assert!(!session.runtime_recenter_request(false, None, &path, now));
    assert!(session.replay_xr_recenter);
    assert!(session.runtime_recenter_request(false, Some(15.0), &path, now));
    assert!(!session.replay_xr_recenter);
    assert!(path.exists());

    fs::remove_dir_all(dir).unwrap();
}

fn write_pose(path: &Path, seq: u32) {
    let mut frame = [0u8; POSE_FRAME_BYTES];
    frame[0..4].copy_from_slice(&seq.to_le_bytes());
    frame[4..8].copy_from_slice(&1u32.to_le_bytes());
    frame[160..164].copy_from_slice(&(seq as f32).to_le_bytes());
    fs::write(path, frame).unwrap();
}

#[test]
fn pose_reader_rejects_untrusted_files_and_directories() {
    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!("katwalk-pose-trust-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    create_shared_dir(&root).unwrap();
    let path = root.join("poses");
    let now = Instant::now();

    write_pose(&path, 1);
    let mut reader = HmdYaw::default();
    assert_eq!(reader.poll_path(&path, now), None);
    write_pose(&path, 2);
    assert_eq!(
        reader.poll_path(&path, now + Duration::from_millis(100)),
        Some(2.0)
    );

    fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
    let mut writable = HmdYaw::default();
    assert_eq!(writable.poll_path(&path, now), None);
    write_pose(&path, 3);
    assert_eq!(
        writable.poll_path(&path, now + Duration::from_millis(100)),
        None
    );
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let retry = now + Duration::from_millis(300);
    assert_eq!(writable.poll_path(&path, retry), None);
    write_pose(&path, 4);
    assert_eq!(
        writable.poll_path(&path, retry + Duration::from_millis(100)),
        Some(4.0)
    );

    let link = root.join("hardlink");
    fs::hard_link(&path, &link).unwrap();
    write_pose(&path, 5);
    let mut linked = HmdYaw::default();
    assert_eq!(linked.poll_path(&path, now), None);
    write_pose(&path, 6);
    assert_eq!(
        linked.poll_path(&path, now + Duration::from_millis(300)),
        None
    );
    fs::remove_file(&link).unwrap();

    fs::set_permissions(&root, fs::Permissions::from_mode(0o775)).unwrap();
    write_pose(&path, 7);
    let mut group_writable = HmdYaw::default();
    assert_eq!(group_writable.poll_path(&path, now), None);
    write_pose(&path, 8);
    assert_eq!(
        group_writable.poll_path(&path, now + Duration::from_millis(300)),
        None
    );
    fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn pose_reader_detects_deleted_and_recreated_file() {
    let root = std::env::temp_dir().join(format!("katwalk-pose-delete-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    create_shared_dir(&root).unwrap();
    let path = root.join("poses");
    let now = Instant::now();
    let missing = root.join("missing");
    write_pose(&path, 1);
    let mut reader = VrPoseReaders::default();
    assert_eq!(reader.poll_paths(&path, &missing, now), None);
    write_pose(&path, 2);
    assert_eq!(
        reader.poll_paths(&path, &missing, now + Duration::from_millis(100)),
        Some(2.0)
    );

    fs::remove_file(&path).unwrap();
    assert_eq!(
        reader.poll_paths(&path, &missing, now + Duration::from_millis(400)),
        None
    );
    write_pose(&path, 3);
    assert_eq!(
        reader.poll_paths(&path, &missing, now + Duration::from_millis(450)),
        None
    );
    assert_eq!(
        reader.poll_paths(&path, &missing, now + Duration::from_millis(700)),
        None
    );
    write_pose(&path, 4);
    assert_eq!(
        reader.poll_paths(&path, &missing, now + Duration::from_millis(800)),
        Some(4.0)
    );
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn xr_recenter_rejects_untrusted_files() {
    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!("katwalk-recenter-trust-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    create_shared_dir(&root).unwrap();
    let path = root.join("recenter");
    fs::write(&path, []).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
    assert!(!take_xr_recenter(&path));
    assert!(path.exists());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    let target = root.join("target");
    fs::write(&target, []).unwrap();
    fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();
    assert!(!take_xr_recenter(&path));
    assert!(path.exists());
    fs::remove_dir_all(&root).unwrap();
}

mod observe_properties {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]
        #[test]
        fn observe_only_returns_finite_yaw_for_complete_small_packets(
            bytes in prop::collection::vec(any::<u8>(), 0..220),
            now_ms in 0u64..5000,
        ) {
            let mut reader = HmdYaw::default();
            let now = Instant::now() + Duration::from_millis(now_ms);
            let yaw = reader.observe(&bytes, now);
            if bytes.len() < POSE_FRAME_BYTES {
                prop_assert_eq!(yaw, None);
            }
            if let Some(value) = yaw {
                prop_assert!(value.is_finite());
            }
            if bytes.len() >= 4 && bytes[0..4] == [0, 0, 0, 0] {
                prop_assert_eq!(yaw, None);
            }
        }
    }
}
