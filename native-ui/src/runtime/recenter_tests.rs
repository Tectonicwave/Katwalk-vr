use super::pose::{HmdYaw, POSE_FRAME_BYTES, PoseFrame, VrPoseReaders};
use super::*;

#[test]
fn hmd_pose_requires_live_sequence_and_finite_valid_heading() {
    let mut reader = HmdYaw::default();
    let start = Instant::now();
    let frame = |seq, hmd_valid, yaw| {
        PoseFrame {
            seq,
            hmd_valid,
            yaw,
            recenter_seq: 0,
        }
        .encode()
    };

    assert_eq!(reader.observe(&frame(1, true, 32.0), start).yaw, None);
    assert_eq!(
        reader
            .observe(&frame(2, true, 32.0), start + Duration::from_millis(20))
            .yaw,
        Some(32.)
    );
    assert_eq!(
        reader
            .observe(&frame(2, true, 32.0), start + Duration::from_secs(3))
            .yaw,
        None
    );
    assert_eq!(
        reader
            .observe(&frame(3, false, 32.0), start + Duration::from_secs(4))
            .yaw,
        None
    );
    assert_eq!(
        reader
            .observe(&frame(3, true, f32::NAN), start + Duration::from_secs(4))
            .yaw,
        None
    );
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
    let frame = |seq| {
        PoseFrame {
            seq,
            hmd_valid: true,
            yaw: 32.0,
            recenter_seq: 0,
        }
        .encode()
    };

    fs::write(&path, &frame(1)[..POSE_FRAME_BYTES - 1]).unwrap();
    let mut reader = HmdYaw::default();
    assert_eq!(reader.poll_path(&path, now).yaw, None);

    fs::write(&path, frame(1)).unwrap();
    assert_eq!(
        reader
            .poll_path(&path, now + Duration::from_millis(300))
            .yaw,
        None
    );
    fs::write(&path, frame(2)).unwrap();
    assert_eq!(
        reader
            .poll_path(&path, now + Duration::from_millis(600))
            .yaw,
        Some(32.0)
    );

    symlink(&path, &link).unwrap();
    let mut linked = HmdYaw::default();
    assert_eq!(linked.poll_path(&link, now).yaw, None);
    assert_eq!(
        linked
            .poll_path(&link, now + Duration::from_millis(300))
            .yaw,
        None
    );

    let fifo_name = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: mkfifo reads the NUL-terminated path supplied above.
    assert_eq!(unsafe { libc::mkfifo(fifo_name.as_ptr(), 0o600) }, 0);
    let mut fifo_reader = HmdYaw::default();
    assert_eq!(fifo_reader.poll_path(&fifo, now).yaw, None);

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
        fs::write(
            target,
            PoseFrame {
                seq,
                hmd_valid: true,
                yaw: seq as f32,
                recenter_seq: 0,
            }
            .encode(),
        )
        .unwrap();
    };
    let missing = dir.join("missing");
    write_frame(&path, 1);
    let mut reader = VrPoseReaders::default();
    assert_eq!(reader.poll_paths(&path, &missing, now).yaw, None);
    write_frame(&path, 2);
    assert_eq!(
        reader
            .poll_paths(&path, &missing, now + Duration::from_millis(100))
            .yaw,
        Some(2.0)
    );
    write_frame(&replacement, 3);
    fs::rename(&replacement, &path).unwrap();
    assert_eq!(
        reader
            .poll_paths(&path, &missing, now + Duration::from_millis(200))
            .yaw,
        Some(2.0)
    );
    assert_eq!(
        reader
            .poll_paths(&path, &missing, now + Duration::from_millis(400))
            .yaw,
        Some(3.0)
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn pose_recenter_sequence_triggers_once_and_ignores_initial_or_reset_value() {
    let start = Instant::now();
    let frame = |seq: u32, recenter: u32| {
        PoseFrame {
            seq,
            hmd_valid: true,
            yaw: 32.0,
            recenter_seq: recenter,
        }
        .encode()
    };
    let mut reader = HmdYaw::default();
    assert!(!reader.observe(&frame(1, 5), start).recenter);
    assert!(
        !reader
            .observe(&frame(2, 5), start + Duration::from_millis(10))
            .recenter
    );
    assert!(
        reader
            .observe(&frame(3, 6), start + Duration::from_millis(20))
            .recenter
    );
    assert!(
        !reader
            .observe(&frame(4, 6), start + Duration::from_millis(30))
            .recenter
    );
    assert!(
        !reader
            .observe(&frame(5, 0), start + Duration::from_millis(40))
            .recenter
    );
    assert!(
        reader
            .observe(&frame(6, 1), start + Duration::from_millis(50))
            .recenter
    );
    assert!(
        !reader
            .observe(&frame(7, 0), start + Duration::from_millis(60))
            .recenter
    );
    assert!(
        reader
            .observe(&frame(8, 1), start + Duration::from_millis(70))
            .recenter
    );
    assert!(
        !reader
            .observe(&frame(0, 5), start + Duration::from_millis(80))
            .recenter
    );
    assert!(
        !reader
            .observe(&frame(9, 5), start + Duration::from_millis(90))
            .recenter
    );
    assert!(
        !reader
            .observe(&frame(10, 5), start + Duration::from_millis(100))
            .recenter
    );
}

#[test]
fn xr_recenter_is_preserved_while_muted_or_without_hmd() {
    let mut session = SensorSession::new();
    let ui = AtomicBool::new(false);
    session.recenter_requests.pending = true;
    assert!(!session.runtime_recenter_request(true, Some(15.0)));
    assert!(session.recenter_requests.pending);
    assert!(!session.runtime_recenter_request(false, None));
    assert!(session.recenter_requests.pending);
    let runtime_recenter = session.runtime_recenter_request(false, Some(15.0));
    assert!(runtime_recenter);
    assert!(!session.recenter_requests.pending);
    assert!(session.apply_recenter(false, false, Some(15.0), &ui, runtime_recenter));
    assert_eq!(session.model.recenter_seq, 1);

    session.replay_mode = true;
    session.replay_xr_recenter = true;
    assert!(!session.runtime_recenter_request(true, Some(15.0)));
    assert!(session.replay_xr_recenter);
    assert!(!session.runtime_recenter_request(false, None));
    assert!(session.replay_xr_recenter);
    assert!(session.runtime_recenter_request(false, Some(15.0)));
    assert!(!session.replay_xr_recenter);
}

fn write_pose(path: &Path, seq: u32) {
    fs::write(
        path,
        PoseFrame {
            seq,
            hmd_valid: true,
            yaw: seq as f32,
            recenter_seq: 0,
        }
        .encode(),
    )
    .unwrap();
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
    assert_eq!(reader.poll_path(&path, now).yaw, None);
    write_pose(&path, 2);
    assert_eq!(
        reader
            .poll_path(&path, now + Duration::from_millis(100))
            .yaw,
        Some(2.0)
    );

    fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
    let mut writable = HmdYaw::default();
    assert_eq!(writable.poll_path(&path, now).yaw, None);
    write_pose(&path, 3);
    assert_eq!(
        writable
            .poll_path(&path, now + Duration::from_millis(100))
            .yaw,
        None
    );
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let retry = now + Duration::from_millis(300);
    assert_eq!(writable.poll_path(&path, retry).yaw, None);
    write_pose(&path, 4);
    assert_eq!(
        writable
            .poll_path(&path, retry + Duration::from_millis(100))
            .yaw,
        Some(4.0)
    );

    let link = root.join("hardlink");
    fs::hard_link(&path, &link).unwrap();
    write_pose(&path, 5);
    let mut linked = HmdYaw::default();
    assert_eq!(linked.poll_path(&path, now).yaw, None);
    write_pose(&path, 6);
    assert_eq!(
        linked
            .poll_path(&path, now + Duration::from_millis(300))
            .yaw,
        None
    );
    fs::remove_file(&link).unwrap();

    fs::set_permissions(&root, fs::Permissions::from_mode(0o775)).unwrap();
    write_pose(&path, 7);
    let mut group_writable = HmdYaw::default();
    assert_eq!(group_writable.poll_path(&path, now).yaw, None);
    write_pose(&path, 8);
    assert_eq!(
        group_writable
            .poll_path(&path, now + Duration::from_millis(300))
            .yaw,
        None
    );
    fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn combined_pose_readers_observe_fallback_while_primary_is_live() {
    let root = std::env::temp_dir().join(format!("katwalk-pose-combined-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    create_shared_dir(&root).unwrap();
    let primary = root.join("openxr");
    let fallback = root.join("openvr");
    let write = |path: &Path, seq, yaw, recenter_seq| {
        fs::write(
            path,
            PoseFrame {
                seq,
                hmd_valid: true,
                yaw,
                recenter_seq,
            }
            .encode(),
        )
        .unwrap();
    };
    let now = Instant::now();
    write(&primary, 1, 10.0, 0);
    write(&fallback, 1, 20.0, 0);
    let mut reader = VrPoseReaders::default();
    assert_eq!(reader.poll_paths(&primary, &fallback, now).yaw, None);

    write(&primary, 2, 11.0, 0);
    write(&fallback, 2, 21.0, 1);
    let readout = reader.poll_paths(&primary, &fallback, now + Duration::from_millis(100));
    assert_eq!(readout.yaw, Some(11.0));
    assert!(readout.recenter);

    write(&fallback, 3, 22.0, 1);
    let readout = reader.poll_paths(&primary, &fallback, now + Duration::from_millis(200));
    assert_eq!(readout.yaw, Some(11.0));
    assert!(!readout.recenter);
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
    assert_eq!(reader.poll_paths(&path, &missing, now).yaw, None);
    write_pose(&path, 2);
    assert_eq!(
        reader
            .poll_paths(&path, &missing, now + Duration::from_millis(100))
            .yaw,
        Some(2.0)
    );

    fs::remove_file(&path).unwrap();
    assert_eq!(
        reader
            .poll_paths(&path, &missing, now + Duration::from_millis(400))
            .yaw,
        None
    );
    write_pose(&path, 3);
    assert_eq!(
        reader
            .poll_paths(&path, &missing, now + Duration::from_millis(450))
            .yaw,
        None
    );
    assert_eq!(
        reader
            .poll_paths(&path, &missing, now + Duration::from_millis(700))
            .yaw,
        None
    );
    write_pose(&path, 4);
    assert_eq!(
        reader
            .poll_paths(&path, &missing, now + Duration::from_millis(800))
            .yaw,
        Some(4.0)
    );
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
            let yaw = reader.observe(&bytes, now).yaw;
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
