use super::*;

pub(super) const INIT: [[u8; 6]; 4] = [
    [0x1f, 0x55, 0xaa, 0, 0, 0x31],
    [0x1f, 0x55, 0xaa, 0, 0, 0x05],
    [0x1f, 0x55, 0xaa, 0, 0, 0x21],
    [0x1f, 0x55, 0xaa, 0, 0, 0x31],
];
pub(super) const POLL: [u8; 6] = [0x1f, 0x55, 0xaa, 0, 0, 0x30];
pub(super) const STOP: [u8; 6] = [0x1f, 0x55, 0xaa, 0, 0, 0x31];
pub(super) const SLEEP: [u8; 6] = [0x1f, 0x55, 0xaa, 0, 0, 0xa0];

#[derive(Clone)]
pub(super) struct HidDevice {
    pub(super) path: PathBuf,
    pub(super) pid: String,
    pub(super) name: String,
    pub(super) serial: String,
    pub(super) role: Option<&'static str>,
}

pub(super) fn retired_daemon_running() -> std::io::Result<bool> {
    retired_daemon_running_at(
        Path::new("/proc/mounts"),
        Path::new("/proc"),
        std::process::id(),
    )
}

pub(super) fn retired_daemon_running_at(
    mounts_path: &Path,
    proc_root: &Path,
    self_pid: u32,
) -> std::io::Result<bool> {
    let mounts = fs::read_to_string(mounts_path)?;
    let mut proc_mount_found = false;

    for line in mounts.lines() {
        let mut fields = line.split_whitespace();

        let (_source, Some(mountpoint), Some(filesystem), Some(options)) =
            (fields.next(), fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if mountpoint != "/proc" || filesystem != "proc" {
            continue;
        }

        proc_mount_found = true;
        for option in options.split(',') {
            if option == "hidepid"
                || option
                    .strip_prefix("hidepid=")
                    .is_some_and(|value| value != "0")
            {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "procfs hides other processes; cannot verify legacy device ownership",
                ));
            }
        }
    }
    if !proc_mount_found {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "could not verify a fully visible procfs mount",
        ));
    }

    // Check for older daemons using the mounted procfs view; ui.lock covers this application.
    // Reading PID 1's namespace requires ptrace permission, so validate the current PID instead.
    // Unreadable command lines must fail the scan.
    let status = fs::read_to_string(proc_root.join("self/status"))?;
    let mut nspid_lines = status.lines().filter(|line| line.starts_with("NSpid:"));
    let nspid = nspid_lines.next().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "proc status has no NSpid entry",
        )
    })?;

    if nspid_lines.next().is_some() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "proc status has duplicate NSpid entries",
        ));
    }

    let mut nspid_values = nspid[6..].split_whitespace();
    let parsed_nspid = nspid_values
        .next()
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|value| *value > 0);

    if parsed_nspid != Some(self_pid) || nspid_values.next().is_some() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "nested or mismatched PID view; cannot check for older KatWalk processes",
        ));
    }

    let entries = fs::read_dir(proc_root)?;
    let mut self_seen = false;

    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();

        let Some(name) = name.to_str() else {
            continue;
        };
        if name.is_empty() || !name.bytes().all(|byte| byte.is_ascii_digit()) {
            continue;
        }

        let pid = name.parse::<u32>().map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "malformed numeric PID entry",
            )
        })?;

        if pid == self_pid {
            self_seen = true;

            continue;
        }

        let process_path = entry.path();
        let command = match fs::read(process_path.join("cmdline")) {
            Ok(command) => command,
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    && matches!(fs::metadata(&process_path), Err(ref metadata_error)
                        if metadata_error.kind() == std::io::ErrorKind::NotFound) =>
            {
                continue; // process exited between enumeration and cmdline read
            }
            Err(error) => return Err(error),
        };

        if command.split(|&byte| byte == 0).any(|arg| {
            arg == b"katwalk.daemon"
                || arg.ends_with(b"/katwalk/daemon.py")
                || arg == b"katwalk/daemon.py"
        }) {
            return Ok(true);
        }
    }
    if !self_seen {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "proc enumeration did not include this process; refusing incomplete ownership result",
        ));
    }

    Ok(false)
}

pub(super) fn scan_devices() -> Vec<HidDevice> {
    let Ok(entries) = fs::read_dir("/sys/class/hidraw") else {
        return Vec::new();
    };

    let mut devices = Vec::new();

    for entry in entries.flatten() {
        let name = entry.file_name();
        let uevent_path = entry.path().join("device/uevent");

        let Ok(text) = fs::read_to_string(uevent_path) else {
            continue;
        };

        let values: std::collections::HashMap<_, _> = text
            .lines()
            .filter_map(|line| line.split_once('='))
            .collect();
        let hid_id = values
            .get("HID_ID")
            .copied()
            .unwrap_or("")
            .to_ascii_uppercase();

        if hid_id.split(':').nth(1) != Some("0000C4F4") {
            continue;
        }

        let pid = hid_id
            .rsplit(':')
            .next()
            .unwrap_or("")
            .chars()
            .rev()
            .take(4)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        let hid_name = values.get("HID_NAME").copied().unwrap_or("").to_owned();
        let low = hid_name.to_lowercase();
        let role = if low.contains("receiver") {
            Some("receiver")
        } else if low.contains("position") {
            Some("seat")
        } else if low.contains("armband") {
            Some("armband")
        } else {
            None
        };
        devices.push(HidDevice {
            path: PathBuf::from("/dev").join(name),
            pid,
            name: hid_name,
            serial: values.get("HID_UNIQ").copied().unwrap_or("").to_owned(),
            role,
        });
    }

    devices.sort_by(|a, b| a.path.cmp(&b.path));

    devices
}

pub(super) fn unsupported_receiver_status(pid: u16) -> String {
    if pid == 0x3f58 {
        "Unsupported receiver (PID 0x3F58). KAT Walk Core 3 isn't supported yet.".into()
    } else {
        format!("Unsupported receiver PID {pid:04X} · refusing access")
    }
}

pub(super) fn resolve_unpinned(devices: &[HidDevice], role: &str) -> Option<HidDevice> {
    if role == "receiver" {
        let supported = |d: &&HidDevice| {
            u16::from_str_radix(&d.pid, 16)
                .ok()
                .is_some_and(Decoder::supports_receiver)
        };
        return devices
            .iter()
            .filter(supported)
            .find(|d| d.role == Some(role))
            .cloned()
            .or_else(|| devices.iter().find(supported).cloned())
            // Identify unsupported Core 3 by PID even with a generic HID name.
            .or_else(|| {
                devices
                    .iter()
                    .find(|d| d.pid.eq_ignore_ascii_case("3F58"))
                    .cloned()
            })
            .or_else(|| devices.iter().find(|d| d.role == Some(role)).cloned());
    }
    devices
        .iter()
        .find(|d| d.role == Some(role))
        .cloned()
        .or_else(|| {
            let pid = match role {
                "seat" => "BF12",
                "armband" => "BF13",
                _ => return None,
            };

            devices.iter().find(|d| d.pid == pid).cloned()
        })
}

pub(super) fn resolve_from_config(
    devices: &[HidDevice],
    role: &str,
    root: &serde_json::Value,
) -> Result<Option<HidDevice>, String> {
    if !root.is_object() {
        return Err("device configuration root must be an object".into());
    }
    let Some(role_config) = root.get(role) else {
        return Ok(resolve_unpinned(devices, role));
    };
    let Some(role_object) = role_config.as_object() else {
        return Err(format!(
            "device configuration entry '{role}' must be an object"
        ));
    };
    let Some(serial_value) = role_object.get("serial") else {
        return Err(format!(
            "device configuration entry '{role}' is missing its serial field"
        ));
    };
    let Some(serial) = serial_value.as_str() else {
        return Err(format!(
            "device configuration entry '{role}'.serial must be a string"
        ));
    };
    if serial.is_empty() {
        return Ok(resolve_unpinned(devices, role));
    }

    let mut matches = devices.iter().filter(|device| device.serial == serial);
    let first = matches.next();

    if matches.next().is_some() {
        return Err(format!("ambiguous configured device identity for {role}"));
    }

    Ok(first.cloned())
}

pub(super) fn resolve(devices: &[HidDevice], role: &str) -> Result<Option<HidDevice>, String> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("katwalk/device.json");

    resolve_at(devices, role, &config)
}

pub(super) fn resolve_at(
    devices: &[HidDevice],
    role: &str,
    config: &Path,
) -> Result<Option<HidDevice>, String> {
    let root = match fs::read(config) {
        Ok(data) => serde_json::from_slice::<serde_json::Value>(&data)
            .map_err(|error| format!("{} is not valid JSON: {error}", config.display()))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => serde_json::json!({}),
        Err(error) => {
            return Err(format!("cannot read {}: {error}", config.display()));
        }
    };

    resolve_from_config(devices, role, &root)
}

// Linux hidraw_devinfo and HIDIOCGRAWINFO/HIDIOCGRAWNAME/HIDIOCGRAWUNIQ
// from linux/hidraw.h, using the x86_64 Linux _IOC layout.
#[repr(C)]
struct HidRawInfo {
    bustype: u32,
    vendor: u16,
    product: u16,
}

pub(super) fn hid_read_ioctl(nr: u8, size: usize) -> libc::c_ulong {
    ((2u64 << 30) | ((size as u64) << 16) | (u64::from(b'H') << 8) | u64::from(nr)) as libc::c_ulong
}

pub(super) fn open_verified_hid(device: &HidDevice) -> std::io::Result<File> {
    if !u16::from_str_radix(&device.pid, 16)
        .ok()
        .is_some_and(|pid| Decoder::supports_receiver(pid) || pid == 0xbf12)
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Unsupported HID product; refusing access",
        ));
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(&device.path)?;
    let path = fs::metadata(&device.path)?;
    let opened = file.metadata()?;
    let invalid = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "HID descriptor identity mismatch",
        )
    };

    if !opened.file_type().is_char_device()
        || !path.file_type().is_char_device()
        || opened.rdev() != path.rdev()
    {
        return Err(invalid());
    }
    let mut info = HidRawInfo {
        bustype: 0,
        vendor: 0,
        product: 0,
    };

    // SAFETY: ioctl writes a HidRawInfo matching the requested HIDIOCGRAWINFO size.
    if unsafe {
        libc::ioctl(
            file.as_raw_fd(),
            hid_read_ioctl(3, std::mem::size_of::<HidRawInfo>()),
            &mut info,
        )
    } < 0
    {
        return Err(std::io::Error::last_os_error());
    }
    // Linux BUS_USB. A matching vendor/product on another bus is not this device.
    if info.bustype != 0x03
        || info.vendor != 0xc4f4
        || u16::from_str_radix(&device.pid, 16).ok() != Some(info.product)
    {
        return Err(invalid());
    }

    let query = |nr| -> std::io::Result<String> {
        let mut bytes = [0u8; 256];

        // SAFETY: ioctl writes at most bytes.len() bytes to the stack buffer above.
        if unsafe {
            libc::ioctl(
                file.as_raw_fd(),
                hid_read_ioctl(nr, bytes.len()),
                bytes.as_mut_ptr(),
            )
        } < 0
        {
            return Err(std::io::Error::last_os_error());
        }
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());

        String::from_utf8(bytes[..end].to_vec()).map_err(|_| invalid())
    };

    if query(4)? != device.name {
        return Err(invalid());
    }
    match query(8) {
        Ok(serial) if serial == device.serial => {}
        Err(_) if device.serial.is_empty() => {}
        _ => return Err(invalid()),
    }

    Ok(file)
}

pub(super) fn write_hid_report_once(
    writer: &mut impl Write,
    report: &[u8; HID_REPORT_BYTES],
) -> std::io::Result<()> {
    let written = writer.write(report)?;

    if written != report.len() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::WriteZero,
            format!("short HID report write: {written}/{} bytes", report.len()),
        ));
    }

    Ok(())
}

pub(super) fn send_command<W: Write>(writer: &mut W, command: &[u8]) -> std::io::Result<()> {
    if command.is_empty() || command.len() > HID_PAYLOAD_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "HID command must contain between 1 and 32 bytes",
        ));
    }

    let mut report = [0u8; HID_REPORT_BYTES];
    report[1..1 + command.len()].copy_from_slice(command);

    write_hid_report_once(writer, &report)
}

pub(super) fn send_init_commands<W: Write, F: FnMut()>(
    writer: &mut W,
    mut between_commands: F,
) -> std::io::Result<()> {
    for command in INIT {
        send_command(writer, &command)?;
        between_commands();
    }

    Ok(())
}

pub(super) fn send_shutdown_commands<W: Write, F: FnOnce()>(
    writer: &mut W,
    between_commands: F,
) -> (std::io::Result<()>, std::io::Result<()>) {
    let sleep_result = send_command(writer, &SLEEP);
    between_commands();
    // STOP is attempted even when SLEEP failed; it is an independent safety command.
    let stop_result = send_command(writer, &STOP);

    (sleep_result, stop_result)
}

pub(super) fn shutdown_status(
    sleep_result: &std::io::Result<()>,
    stop_result: &std::io::Result<()>,
) -> String {
    if sleep_result.is_ok() && stop_result.is_ok() {
        return "Stopped · SLEEP and STOP reports sent".into();
    }

    let mut failures = Vec::new();

    if let Err(error) = sleep_result {
        failures.push(format!("SLEEP: {error}"));
    }
    if let Err(error) = stop_result {
        failures.push(format!("STOP: {error}"));
    }

    format!("Shutdown incomplete · {}", failures.join("; "))
}

pub(super) fn receiver_poll_readable(
    ready: i32,
    revents: libc::c_short,
    poll_error: Option<std::io::Error>,
) -> std::io::Result<bool> {
    if ready < 0 {
        if poll_error
            .as_ref()
            .is_some_and(|error| error.kind() == std::io::ErrorKind::Interrupted)
        {
            return Ok(false);
        }
        return Err(
            poll_error.unwrap_or_else(|| std::io::Error::other("poll failed without an OS error"))
        );
    }
    if ready > 0 && revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::ConnectionAborted,
            format!("poll reported receiver error flags 0x{:x}", revents),
        ));
    }

    Ok(ready > 0 && revents & libc::POLLIN != 0)
}

pub(super) fn receiver_read_count(result: std::io::Result<usize>) -> std::io::Result<usize> {
    match result {
        Ok(0) => Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "receiver HID stream closed",
        )),
        other => other,
    }
}

/// Read the nonblocking HID descriptor until drained or the work budget is
/// exhausted. Each successful read is a single report; never concatenate reads.
pub(super) fn drain_receiver_reports<R: Read>(
    reader: &mut R,
    stop: &AtomicBool,
    mut consume: impl FnMut(&mut R, &[u8]) -> ControlFlow<()>,
) -> std::io::Result<ControlFlow<()>> {
    use std::io::ErrorKind;

    let mut buf = [0u8; 64];
    for _ in 0..RECEIVER_DRAIN_ATTEMPTS {
        if stop.load(Ordering::Acquire) {
            break;
        }
        match receiver_read_count(reader.read(&mut buf)) {
            Ok(n) => {
                if consume(reader, &buf[..n]).is_break() {
                    return Ok(ControlFlow::Break(()));
                }
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => break,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(ControlFlow::Continue(()))
}
