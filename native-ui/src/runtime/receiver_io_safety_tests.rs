use super::*;
use std::collections::VecDeque;
use std::io::ErrorKind;

struct ScriptedWriter {
    outcomes: VecDeque<Result<usize, ErrorKind>>,
    reports: Vec<Vec<u8>>,
    calls: usize,
}

impl ScriptedWriter {
    fn new(outcomes: impl IntoIterator<Item = Result<usize, ErrorKind>>) -> Self {
        Self {
            outcomes: outcomes.into_iter().collect(),
            reports: Vec::new(),
            calls: 0,
        }
    }
}

impl Write for ScriptedWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.calls += 1;
        self.reports.push(bytes.to_vec());

        match self.outcomes.pop_front().unwrap_or(Ok(bytes.len())) {
            Ok(count) => Ok(count),
            Err(kind) => Err(std::io::Error::new(kind, "injected HID write failure")),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn expected_report(command: &[u8]) -> Vec<u8> {
    let mut report = vec![0; 33];
    report[1..1 + command.len()].copy_from_slice(command);

    report
}

fn receiver_devices() -> Vec<HidDevice> {
    vec![
        HidDevice {
            path: PathBuf::from("/dev/hidraw0"),
            pid: "3F12".into(),
            name: "KATVR receiver A".into(),
            serial: "receiver-a".into(),
            role: Some("receiver"),
        },
        HidDevice {
            path: PathBuf::from("/dev/hidraw1"),
            pid: "2F37".into(),
            name: "KATVR receiver B".into(),
            serial: "receiver-b".into(),
            role: Some("receiver"),
        },
    ]
}

#[test]
fn command_is_one_complete_hid_report_write() {
    let mut writer = ScriptedWriter::new([Ok(33)]);
    send_command(&mut writer, &POLL).unwrap();

    assert_eq!(writer.calls, 1);
    assert_eq!(writer.reports, vec![expected_report(&POLL)]);
}

#[test]
fn command_short_write_fails_without_retry_or_report_splitting() {
    let mut writer = ScriptedWriter::new([Ok(12), Ok(33)]);
    let error = send_command(&mut writer, &POLL).unwrap_err();

    assert_eq!(error.kind(), ErrorKind::WriteZero);
    assert_eq!(writer.calls, 1);
    assert_eq!(writer.reports, vec![expected_report(&POLL)]);
}

#[test]
fn command_write_error_is_propagated_without_retry() {
    let mut writer = ScriptedWriter::new([Err(ErrorKind::BrokenPipe), Ok(33)]);
    let error = send_command(&mut writer, &INIT[0]).unwrap_err();

    assert_eq!(error.kind(), ErrorKind::BrokenPipe);
    assert_eq!(writer.calls, 1);
}

#[test]
fn init_stops_at_first_failed_single_report_write() {
    let mut writer = ScriptedWriter::new([Ok(33), Err(ErrorKind::BrokenPipe), Ok(33), Ok(33)]);
    let mut delays = 0;
    let error = send_init_commands(&mut writer, || delays += 1).unwrap_err();

    assert_eq!(error.kind(), ErrorKind::BrokenPipe);
    assert_eq!(writer.calls, 2);
    assert_eq!(delays, 1);
    assert_eq!(
        writer.reports,
        vec![expected_report(&INIT[0]), expected_report(&INIT[1])]
    );
}

#[test]
fn invalid_command_length_fails_before_writing() {
    let mut writer = ScriptedWriter::new([]);

    assert_eq!(
        send_command(&mut writer, &[0; 33]).unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
    assert_eq!(
        send_command(&mut writer, &[]).unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
    assert_eq!(writer.calls, 0);
}

#[test]
fn seat_keepalive_is_one_complete_hid_report_write() {
    let mut writer = ScriptedWriter::new([Ok(33)]);
    write_hid_report_once(&mut writer, &[0; 33]).unwrap();

    assert_eq!(writer.calls, 1);
    assert_eq!(writer.reports, vec![vec![0; 33]]);
}

#[test]
fn seat_keepalive_short_write_fails_without_retry() {
    let mut writer = ScriptedWriter::new([Ok(12), Ok(33)]);
    let error = write_hid_report_once(&mut writer, &[0; 33]).unwrap_err();

    assert_eq!(error.kind(), ErrorKind::WriteZero);
    assert_eq!(writer.calls, 1);
    assert_eq!(writer.reports, vec![vec![0; 33]]);
}

#[test]
fn shutdown_always_attempts_stop_after_sleep_write_failure() {
    let mut writer = ScriptedWriter::new([Err(ErrorKind::BrokenPipe), Ok(33)]);
    let mut delay_called = false;
    let (sleep, stop) = send_shutdown_commands(&mut writer, || delay_called = true);

    assert_eq!(sleep.as_ref().unwrap_err().kind(), ErrorKind::BrokenPipe);
    assert!(stop.is_ok());
    assert!(delay_called);
    assert_eq!(writer.calls, 2);
    assert_eq!(
        writer.reports,
        vec![expected_report(&SLEEP), expected_report(&STOP)]
    );

    let status = shutdown_status(&sleep, &stop);

    assert!(status.starts_with("Shutdown incomplete"));
    assert!(status.contains("SLEEP:"));
    assert!(!status.contains("device asleep"));
}

#[test]
fn shutdown_is_incomplete_when_stop_write_fails() {
    let mut writer = ScriptedWriter::new([Ok(33), Err(ErrorKind::PermissionDenied)]);
    let (sleep, stop) = send_shutdown_commands(&mut writer, || {});

    assert!(sleep.is_ok());
    assert_eq!(
        stop.as_ref().unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
    assert_eq!(writer.calls, 2);

    let status = shutdown_status(&sleep, &stop);

    assert!(status.starts_with("Shutdown incomplete"));
    assert!(status.contains("STOP:"));
}

#[test]
fn shutdown_reports_success_only_after_both_reports_are_written() {
    let mut writer = ScriptedWriter::new([Ok(33), Ok(33)]);
    let (sleep, stop) = send_shutdown_commands(&mut writer, || {});

    assert!(sleep.is_ok() && stop.is_ok());
    assert_eq!(writer.calls, 2);

    let status = shutdown_status(&sleep, &stop);

    assert_eq!(status, "Stopped · SLEEP and STOP reports sent");
    assert!(!status.contains("asleep"));
}

#[test]
fn poll_errors_and_hangups_force_disconnect() {
    assert!(
        receiver_poll_readable(-1, 0, Some(std::io::Error::other("injected poll error"))).is_err()
    );

    for flag in [libc::POLLERR, libc::POLLHUP, libc::POLLNVAL] {
        assert!(receiver_poll_readable(1, flag, None).is_err());
    }

    assert!(!receiver_poll_readable(0, 0, None).unwrap());
    assert!(receiver_poll_readable(1, libc::POLLIN, None).unwrap());
    assert!(!receiver_poll_readable(-1, 0, Some(ErrorKind::Interrupted.into())).unwrap());
}

#[test]
fn receiver_read_error_and_eof_force_disconnect() {
    assert_eq!(receiver_read_count(Ok(8)).unwrap(), 8);
    assert_eq!(
        receiver_read_count(Ok(0)).unwrap_err().kind(),
        ErrorKind::UnexpectedEof
    );
    assert_eq!(
        receiver_read_count(Err(std::io::Error::new(ErrorKind::BrokenPipe, "injected")))
            .unwrap_err()
            .kind(),
        ErrorKind::BrokenPipe
    );
}

struct ScriptedReader {
    outcomes: VecDeque<Result<Vec<u8>, ErrorKind>>,
    calls: usize,
}

impl Read for ScriptedReader {
    fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
        self.calls += 1;
        let report = self
            .outcomes
            .pop_front()
            .unwrap_or(Err(ErrorKind::WouldBlock))?;
        bytes[..report.len()].copy_from_slice(&report);
        Ok(report.len())
    }
}

#[test]
fn receiver_drain_processes_in_order_without_read_ahead_or_false_disconnect() {
    let mut reader = ScriptedReader {
        outcomes: [
            Ok(vec![1, 2]),
            Err(ErrorKind::Interrupted),
            Ok(vec![3]),
            Err(ErrorKind::WouldBlock),
            Ok(vec![4]),
        ]
        .into(),
        calls: 0,
    };
    let stop = AtomicBool::new(false);
    let mut seen = Vec::new();
    let mut consume = |reader: &mut ScriptedReader, bytes: &[u8]| {
        seen.push((reader.calls, bytes.to_vec()));
        ControlFlow::Continue(())
    };
    assert!(
        drain_receiver_reports(&mut reader, &stop, &mut consume)
            .unwrap()
            .is_continue()
    );
    assert_eq!(reader.calls, 4);
    assert!(
        drain_receiver_reports(&mut reader, &stop, &mut consume)
            .unwrap()
            .is_continue()
    );
    assert_eq!(seen, vec![(1, vec![1, 2]), (3, vec![3]), (5, vec![4])]);
}

#[test]
fn receiver_drain_bounds_attempts_and_preserves_next_report() {
    let mut reader = ScriptedReader {
        outcomes: (0..=RECEIVER_DRAIN_ATTEMPTS)
            .map(|i| Ok(vec![i as u8]))
            .collect(),
        calls: 0,
    };
    let stop = AtomicBool::new(false);
    let mut seen = Vec::new();
    let mut consume = |_: &mut ScriptedReader, bytes: &[u8]| {
        seen.push(bytes[0]);
        ControlFlow::Continue(())
    };
    assert!(
        drain_receiver_reports(&mut reader, &stop, &mut consume)
            .unwrap()
            .is_continue()
    );
    assert_eq!(reader.calls, RECEIVER_DRAIN_ATTEMPTS);
    assert_eq!(reader.outcomes.len(), 1);
    assert!(
        drain_receiver_reports(&mut reader, &stop, &mut consume)
            .unwrap()
            .is_continue()
    );
    assert_eq!(
        seen,
        (0..=RECEIVER_DRAIN_ATTEMPTS as u8).collect::<Vec<_>>()
    );

    reader.outcomes = (0..=RECEIVER_DRAIN_ATTEMPTS)
        .map(|_| Err(ErrorKind::Interrupted))
        .collect();
    let start_calls = reader.calls;
    assert!(
        drain_receiver_reports(&mut reader, &stop, |_, _| unreachable!())
            .unwrap()
            .is_continue()
    );
    assert_eq!(reader.calls - start_calls, RECEIVER_DRAIN_ATTEMPTS);
}

#[test]
fn receiver_drain_stops_on_invalid_frame_stop_signal_and_real_io_error() {
    let mut reader = ScriptedReader {
        outcomes: [Ok(vec![1]), Ok(vec![2]), Ok(vec![3]), Ok(vec![])].into(),
        calls: 0,
    };
    let stop = AtomicBool::new(false);
    assert!(
        drain_receiver_reports(&mut reader, &stop, |_, _| ControlFlow::Break(()))
            .unwrap()
            .is_break()
    );
    assert_eq!(reader.calls, 1);
    assert!(
        drain_receiver_reports(&mut reader, &stop, |_, bytes| {
            assert_eq!(bytes, &[2]);
            stop.store(true, Ordering::Release);
            ControlFlow::Continue(())
        })
        .unwrap()
        .is_continue()
    );
    assert_eq!(reader.calls, 2);
    stop.store(false, Ordering::Release);
    assert_eq!(
        drain_receiver_reports(&mut reader, &stop, |_, bytes| {
            assert_eq!(bytes, &[3]);
            ControlFlow::Continue(())
        })
        .unwrap_err()
        .kind(),
        ErrorKind::UnexpectedEof
    );
    reader.outcomes.push_back(Err(ErrorKind::BrokenPipe));
    assert_eq!(
        drain_receiver_reports(&mut reader, &stop, |_, _| unreachable!())
            .unwrap_err()
            .kind(),
        ErrorKind::BrokenPipe
    );
}

#[test]
fn resolver_accepts_unpinned_config_and_empty_serial() {
    let devices = receiver_devices();
    let unconfigured = serde_json::json!({});

    assert_eq!(
        resolve_from_config(&devices, "receiver", &unconfigured)
            .unwrap()
            .unwrap()
            .serial,
        "receiver-a"
    );

    let empty_pin = serde_json::json!({"receiver": {"serial": ""}});

    assert_eq!(
        resolve_from_config(&devices, "receiver", &empty_pin)
            .unwrap()
            .unwrap()
            .serial,
        "receiver-a"
    );
}

#[test]
fn resolver_nonempty_serial_is_authoritative() {
    let devices = receiver_devices();
    let exact_pin = serde_json::json!({"receiver": {"serial": "receiver-b"}});

    assert_eq!(
        resolve_from_config(&devices, "receiver", &exact_pin)
            .unwrap()
            .unwrap()
            .serial,
        "receiver-b"
    );

    let missing_pin = serde_json::json!({"receiver": {"serial": "not-connected"}});

    assert!(
        resolve_from_config(&devices, "receiver", &missing_pin)
            .unwrap()
            .is_none()
    );
}

#[test]
fn resolver_rejects_malformed_root_role_and_pin_values() {
    let devices = receiver_devices();

    for malformed in [
        serde_json::json!(null),
        serde_json::json!([]),
        serde_json::json!("receiver-a"),
        serde_json::json!({"receiver": null}),
        serde_json::json!({"receiver": "receiver-a"}),
        serde_json::json!({"receiver": []}),
        serde_json::json!({"receiver": {}}),
        serde_json::json!({"receiver": {"serial": null}}),
        serde_json::json!({"receiver": {"serial": 123}}),
    ] {
        assert!(
            resolve_from_config(&devices, "receiver", &malformed).is_err(),
            "accepted malformed configuration: {malformed}"
        );
    }
}

#[test]
fn resolver_rejects_ambiguous_pinned_serial() {
    let mut devices = receiver_devices();
    devices[1].serial = devices[0].serial.clone();
    let config = serde_json::json!({"receiver": {"serial": "receiver-a"}});

    assert!(resolve_from_config(&devices, "receiver", &config).is_err());
}

#[test]
fn unsupported_receiver_pid_is_rejected_before_open() {
    for pid in [0x2f37, 0x3f37, 0x3f12] {
        assert!(Decoder::for_receiver(pid).is_some());
    }
    for pid in [0, 0x3f58, 0x3f59, 0xbf12, 0xbf13, 0xffff] {
        assert!(Decoder::for_receiver(pid).is_none());
    }

    let mut devices = receiver_devices();
    devices[0].pid = "FFFF".into();
    devices[1].pid = "3F58".into();
    devices[1].name = "Generic HID".into();
    devices[1].role = None;
    // An empty path would fail with NotFound if open were attempted.
    for device in &mut devices {
        device.path = PathBuf::new();
    }
    let selected = resolve_unpinned(&devices, "receiver").unwrap();
    assert_eq!(selected.pid, "3F58");
    assert_eq!(
        unsupported_receiver_status(0x3f58),
        "Unsupported receiver (PID 0x3F58). KAT Walk Core 3 isn't supported yet."
    );
    assert_eq!(
        open_verified_hid(&selected).unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );

    let pinned = serde_json::json!({"receiver": {"serial": "receiver-a"}});
    let selected = resolve_from_config(&devices, "receiver", &pinned)
        .unwrap()
        .unwrap();
    let pid = u16::from_str_radix(&selected.pid, 16).unwrap();
    assert!(Decoder::for_receiver(pid).is_none());
    assert_eq!(
        open_verified_hid(&selected).unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
}

#[test]
fn resolver_reports_unreadable_or_invalid_device_configuration() {
    let devices = receiver_devices();
    let dir = std::env::temp_dir().join(format!("katwalk-resolve-config-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let config = dir.join("device.json");

    assert_eq!(
        resolve_at(&devices, "receiver", &config)
            .unwrap()
            .unwrap()
            .serial,
        "receiver-a"
    );

    fs::write(&config, b"{ not json").unwrap();
    assert!(resolve_at(&devices, "receiver", &config).is_err());
    assert!(resolve_at(&devices, "seat", &config).is_err());

    let unreadable = dir.join("unreadable");
    fs::create_dir(&unreadable).unwrap();
    assert!(resolve_at(&devices, "receiver", &unreadable).is_err());

    fs::remove_dir_all(dir).unwrap();
}

mod resolver_properties {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]
        #[test]
        fn pinned_serial_selects_only_unambiguous_matches(
            serials in prop::collection::vec("[a-z]{0,4}", 0..5),
            pin in "[a-z]{0,4}",
        ) {
            let mut devices: Vec<HidDevice> = serials
                .iter()
                .enumerate()
                .map(|(i, serial)| HidDevice {
                    path: PathBuf::from(format!("/dev/hidraw{i}")),
                    pid: "2F37".into(),
                    name: "receiver".into(),
                    serial: serial.clone(),
                    role: Some("receiver"),
                })
                .collect();
            let config = serde_json::json!({"receiver": {"serial": pin}});
            let result = resolve_from_config(&devices, "receiver", &config);
            if pin.is_empty() {
                prop_assert_eq!(result.unwrap().map(|d| d.path), devices.first().map(|d| d.path.clone()));
            } else {
                let matches: Vec<_> = devices
                    .iter()
                    .filter(|d| d.serial == pin)
                    .map(|d| d.path.clone())
                    .collect();
                match result {
                    Err(_) => prop_assert!(matches.len() > 1),
                    Ok(None) => prop_assert!(matches.is_empty()),
                    Ok(Some(device)) => prop_assert_eq!(matches, vec![device.path]),
                }
            }
            devices.clear();
        }
    }
}
