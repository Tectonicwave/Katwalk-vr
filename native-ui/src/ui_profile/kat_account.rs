//! User-initiated KAT Gateway login and read-only own-account statistics.
use super::secret::Secret;
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const LOGIN: &str = "https://gatewayservice.katvr.com/api/v2/user/login";
const STATISTICS: &str = "https://gatewayservice.katvr.com/api/v2/gateway/fitnessRankingBord";
const LOGIN_LIMIT: usize = 1024 * 1024;
const STATISTICS_LIMIT: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AccountAction {
    LoginSnapshot,
    FitnessRefresh,
    SavedSignIn,
    Points,
    Avatars,
    Achievements,
    Ranking,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CapabilityStatus {
    VerifiedSnapshot,
    SessionRead,
    MetadataOnly,
    AuthenticationUnverified,
}

pub(crate) struct AccountCapability {
    pub action: AccountAction,
    pub status: CapabilityStatus,
    pub detail: &'static str,
}

// Metadata confirms request/response shapes, not permission to use a route or
// the existence of a reusable authenticated session. Do not promote a
// capability solely because an endpoint or token field is present.
pub(crate) const ACCOUNT_CAPABILITIES: [AccountCapability; 7] = [
    AccountCapability {
        action: AccountAction::LoginSnapshot,
        status: CapabilityStatus::VerifiedSnapshot,
        detail: "Sign in with your password and approve the Ethernet address to retrieve a fitness snapshot.",
    },
    AccountCapability {
        action: AccountAction::FitnessRefresh,
        status: CapabilityStatus::SessionRead,
        detail: "Refresh only the account returned by the current login. No saved sign-in or server writes.",
    },
    AccountCapability {
        action: AccountAction::SavedSignIn,
        status: CapabilityStatus::AuthenticationUnverified,
        detail: "Saved sign-in is unavailable. No reusable credential or refresh protocol has been verified.",
    },
    AccountCapability {
        action: AccountAction::Points,
        status: CapabilityStatus::VerifiedSnapshot,
        detail: "Points are read from the login profile when present. The separate points request is not enabled.",
    },
    AccountCapability {
        action: AccountAction::Avatars,
        status: CapabilityStatus::MetadataOnly,
        detail: "The login profile can include an avatar reference. Avatar-list access has not been verified.",
    },
    AccountCapability {
        action: AccountAction::Achievements,
        status: CapabilityStatus::MetadataOnly,
        detail: "Achievement-list schema identified; account access has not been verified.",
    },
    AccountCapability {
        action: AccountAction::Ranking,
        status: CapabilityStatus::MetadataOnly,
        detail: "Ranking schema identified; access and ranking conditions have not been verified.",
    },
];

// Classify the observed login response only. Never retain or display token
// contents, infer a credential scheme, or treat presence as authorization.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum LoginTokenStatus {
    #[default]
    NotObserved,
    Missing,
    Empty,
    NonemptyString,
    OtherType,
}

impl LoginTokenStatus {
    fn from_field(field: Option<&Value>) -> Self {
        match field {
            None => Self::Missing,
            Some(Value::Null) => Self::Empty,
            Some(Value::String(value)) if value.trim().is_empty() => Self::Empty,
            Some(Value::String(_)) => Self::NonemptyString,
            Some(_) => Self::OtherType,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::NotObserved => "Not observed",
            Self::Missing => "Not returned",
            Self::Empty => "Empty",
            Self::NonemptyString => "Nonempty string (purpose unverified)",
            Self::OtherType => "Unexpected type (purpose unverified)",
        }
    }
}

#[derive(Clone)]
pub(crate) struct Account {
    pub name: String,
    pub login_token_status: LoginTokenStatus,
    pub avatar: Option<String>,
    pub points: Option<f64>,
    pub history: History,
    pub initial_history_error: Option<String>,
    pub scope: Option<ReadScope>,
    pub country: Option<String>,
    pub gender: Option<String>,
    pub birthday: Option<String>,
    pub shoe_size: Option<String>,
    pub height: Option<String>,
    pub weight: Option<String>,
    pub waistline: Option<String>,
    pub membership_type: Option<String>,
    pub unit_type: Option<String>,
    pub registered_at: Option<String>,
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) struct Totals {
    pub steps: f64,
    pub hours: f64,
    pub distance_km: f64,
    pub calories: f64,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct EthernetAdapter {
    pub name: String,
    pub mac: String,
}

fn mac_address(text: &str) -> Option<String> {
    let parts: Vec<_> = text.trim().split(':').collect();
    if parts.len() != 6 || parts.iter().any(|p| p.len() != 2) {
        return None;
    }
    let bytes: Vec<_> = parts
        .iter()
        .map(|p| u8::from_str_radix(p, 16).ok())
        .collect::<Option<_>>()?;
    // Reject zero, broadcast and multicast addresses; do not fabricate an ID.
    if bytes.iter().all(|b| *b == 0) || bytes[0] & 1 != 0 {
        return None;
    }
    Some(
        bytes
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join("-"),
    )
}

fn adapter_at(root: &Path) -> Result<EthernetAdapter, String> {
    let entries = std::fs::read_dir(root).map_err(|_| "Cannot inspect Ethernet adapters.")?;
    let mut adapters = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|_| "Cannot inspect Ethernet adapters.")?;
        let path = entry.path();
        let exists = |name: &str| {
            path.join(name)
                .try_exists()
                .map_err(|_| "Cannot identify a physical network adapter.")
        };
        if !exists("device")? || exists("wireless")? || exists("phy80211")? {
            continue;
        }
        let kind = std::fs::read_to_string(path.join("type"))
            .map_err(|_| "Cannot identify a physical network adapter.")?;
        if kind.trim() != "1" {
            continue;
        }
        let raw = std::fs::read_to_string(path.join("address"))
            .map_err(|_| "Cannot read the Ethernet adapter address.")?;
        let mac = mac_address(&raw).ok_or("The Ethernet adapter has no valid address.")?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "Invalid Ethernet adapter name.")?;
        adapters.push(EthernetAdapter { name, mac });
    }
    match adapters.len() {
        0 => Err("No physical Ethernet adapter found. No login request sent.".into()),
        1 => Ok(adapters.remove(0)),
        _ => Err("Multiple physical Ethernet adapters found; no unambiguous adapter. No login request sent.".into()),
    }
}

/// Present this exact adapter and address to the user for explicit approval.
pub(crate) fn ethernet_adapter() -> Result<EthernetAdapter, String> {
    adapter_at(Path::new("/sys/class/net"))
}

fn approved_adapter_at(root: &Path, approved: &EthernetAdapter) -> Result<EthernetAdapter, String> {
    let adapter = adapter_at(root)?;
    if &adapter != approved {
        return Err(
            "Ethernet adapter changed. Review and approve its current address before signing in."
                .into(),
        );
    }
    Ok(adapter)
}

// Neither request contents nor subprocess output/errors may be logged. The
// child gets a clean environment (including no curl proxy or keylog settings).
// Nonblocking pipes allow revocation to interrupt both reads and writes.
// The process deadline is the existing HTTP transport limit, not a retry.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const CANCEL_POLL: Duration = Duration::from_millis(25);

fn nonblocking(fd: &impl AsRawFd) -> io::Result<()> {
    let fd = fd.as_raw_fd();
    // SAFETY: fd is owned by the live pipe for the duration of these calls.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd stays owned by the caller's live pipe across this call.
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn child_output(
    mut command: Command,
    input: &[u8],
    limit: usize,
    label: &str,
    cancelled: &dyn Fn() -> bool,
) -> Result<Secret<Vec<u8>>, String> {
    let cancellation = || format!("{label} cancelled.");
    if cancelled() {
        return Err(cancellation());
    }
    let deadline = Instant::now() + REQUEST_TIMEOUT;
    let mut child = command
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| format!("{label} could not start."))?;
    let result = (|| {
        let mut stdin = child.stdin.take();
        let mut stdout = child.stdout.take();
        nonblocking(
            stdin
                .as_ref()
                .ok_or_else(|| format!("{label} input unavailable."))?,
        )
        .map_err(|_| format!("{label} input unavailable."))?;
        nonblocking(
            stdout
                .as_ref()
                .ok_or_else(|| format!("{label} output unavailable."))?,
        )
        .map_err(|_| format!("{label} output unavailable."))?;
        let mut written = 0;
        let mut output = Secret::new(Vec::new());
        let mut buffer = Secret::new([0_u8; 8192]);
        loop {
            if cancelled() {
                return Err(cancellation());
            }
            if Instant::now() >= deadline {
                return Err(format!("{label} timed out."));
            }
            if let Some(pipe) = stdin.as_mut()
                && written < input.len()
            {
                match pipe.write(&input[written..]) {
                    Ok(0) => return Err(format!("{label} input failed.")),
                    Ok(n) => written += n,
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                        ) => {}
                    Err(_) => return Err(format!("{label} input failed.")),
                }
            }
            if written == input.len() {
                stdin = None;
            }
            if let Some(pipe) = stdout.as_mut() {
                match pipe.read(&mut *buffer) {
                    Ok(0) => stdout = None,
                    Ok(n) => {
                        if n > limit.saturating_sub(output.len()) {
                            return Err(format!("{label} response too large."));
                        }
                        output.extend_from_slice(&buffer[..n]);
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                        ) => {}
                    Err(_) => return Err(format!("{label} response failed.")),
                }
            }
            if let Some(status) = child
                .try_wait()
                .map_err(|_| format!("{label} process failed."))?
            {
                if !status.success() || stdin.is_some() {
                    return Err(format!("{label} failed."));
                }
                if stdout.is_none() {
                    return if cancelled() {
                        Err(cancellation())
                    } else {
                        Ok(output)
                    };
                }
            }
            let mut fds = [
                libc::pollfd {
                    fd: stdin.as_ref().map_or(-1, AsRawFd::as_raw_fd),
                    events: libc::POLLOUT,
                    revents: 0,
                },
                libc::pollfd {
                    fd: stdout.as_ref().map_or(-1, AsRawFd::as_raw_fd),
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            let wait = CANCEL_POLL.min(deadline.saturating_duration_since(Instant::now()));
            // SAFETY: fds points to two initialized pollfd entries.
            if unsafe {
                libc::poll(
                    fds.as_mut_ptr(),
                    fds.len() as libc::nfds_t,
                    wait.as_millis() as i32,
                )
            } < 0
                && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted
            {
                return Err(format!("{label} transport failed."));
            }
        }
    })();
    // On failure or cancellation, close the pipes, kill the owned child and
    // reap it. Never detach a curl process carrying account information.
    if result.is_err() {
        if let Err(e) = child.kill()
            && e.kind() != io::ErrorKind::InvalidInput
            && child.try_wait().ok().flatten().is_none()
        {
            return Err(format!("{label} process could not be stopped."));
        }
        child
            .wait()
            .map_err(|_| format!("{label} process cleanup failed."))?;
    }
    result
}

fn password_digest(password: &str, cancelled: &dyn Fn() -> bool) -> Result<Secret<String>, String> {
    if !password.is_ascii() {
        return Err("Non-ASCII password encoding has not been verified for KAT Gateway.".into());
    }
    // Gateway 2.4.3 probe trims whitespace and hashes ASCII bytes with MD5.
    let password = password.trim();
    if password.is_empty() {
        return Err("Enter your KAT account password.".into());
    }
    let output = child_output(
        Command::new("/usr/bin/md5sum"),
        password.as_bytes(),
        128,
        "Password encoding",
        cancelled,
    )?;
    let digest = std::str::from_utf8(&output)
        .ok()
        .and_then(|s| s.split_whitespace().next())
        .filter(|s| {
            s.len() == 32
                && s.bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        })
        .ok_or("Password encoding returned an unexpected result.")?;
    Ok(Secret::new(digest.to_owned()))
}

fn curl_command(limit: usize) -> Command {
    let mut command = Command::new("/usr/bin/curl");
    // -q must be first: do not load a local curlrc. No redirects, shell,
    // cookies on disk, proxy environment, verbose output or TLS exceptions.
    command
        .args([
            "-q",
            "--silent",
            "--tlsv1.2",
            "--proto",
            "=https",
            "--max-redirs",
            "0",
            "--noproxy",
            "*",
            "--globoff",
            "--connect-timeout",
            "30",
            "--max-time",
            "30",
            "--header",
            "Content-Type: application/json",
            "--write-out",
            "\n%{http_code}",
        ])
        .arg("--max-filesize")
        .arg(limit.to_string());
    command
}

fn response_json(output: &[u8], label: &str, limit: usize) -> Result<Value, String> {
    let separator = output
        .iter()
        .rposition(|b| *b == b'\n')
        .ok_or_else(|| format!("{label}: missing HTTP status."))?;
    let body = &output[..separator];
    let status = &output[separator + 1..];
    if status.len() != 3 || !status.iter().all(u8::is_ascii_digit) {
        return Err(format!("{label}: invalid HTTP status."));
    }
    if status[0] != b'2' {
        return Err(format!("{label}: HTTP request was not accepted."));
    }
    if body.len() > limit {
        return Err(format!("{label}: response too large."));
    }
    serde_json::from_slice(body).map_err(|_| format!("{label}: invalid JSON response."))
}

fn login_body(email: &str, digest: &str, mac: &str) -> Result<Secret<Vec<u8>>, String> {
    #[derive(serde::Serialize)]
    struct Request<'a> {
        username: &'a str,
        password: &'a str,
        #[serde(rename = "clientIp")]
        client_ip: &'a str,
    }
    let mut body = Secret::new(Vec::with_capacity(2048));
    serde_json::to_writer(
        &mut *body,
        &Request {
            username: email,
            password: digest,
            client_ip: mac,
        },
    )
    .map_err(|_| "Cannot encode KAT login request.".to_owned())?;
    Ok(body)
}

fn login(
    email: &str,
    digest: &str,
    mac: &str,
    cancelled: &dyn Fn() -> bool,
) -> Result<Value, String> {
    let body = login_body(email, digest, mac)?;
    let mut command = curl_command(LOGIN_LIMIT);
    command.args(["--request", "POST", "--data-binary", "@-", "--url", LOGIN]);
    let output = child_output(command, &body, LOGIN_LIMIT + 4, "KAT login", cancelled)?;
    response_json(&output, "KAT login", LOGIN_LIMIT)
}

// Even the account identifier is kept out of argv: the GET URL is supplied
// through curl's stdin config. Percent encoding prevents config injection.
fn percent_encode(text: &str) -> String {
    let mut encoded = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            encoded.push(char::from(b));
        } else {
            encoded.push_str(&format!("%{b:02X}"));
        }
    }
    encoded
}

fn statistics_config(user_id: &str, period: Period, timezone: &str) -> String {
    format!(
        "url = \"{STATISTICS}?condition={}&userId={}&timeZone={}\"\n",
        period.condition(),
        percent_encode(user_id),
        percent_encode(timezone)
    )
}

fn get_statistics(
    user_id: &str,
    period: Period,
    timezone: &str,
    cancelled: &dyn Fn() -> bool,
) -> Result<Value, String> {
    let config = Secret::new(statistics_config(user_id, period, timezone));
    let mut command = curl_command(STATISTICS_LIMIT);
    command.args(["--request", "GET", "--config", "-"]);
    let output = child_output(
        command,
        config.as_bytes(),
        STATISTICS_LIMIT + 4,
        period.label(),
        cancelled,
    )?;
    response_json(&output, period.label(), STATISTICS_LIMIT)
}

fn finite_nonnegative(value: &Value) -> Option<f64> {
    let number = value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse().ok())?;
    (number.is_finite() && number >= 0.0).then_some(number)
}

fn optional_text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) if !s.trim().is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn success_code(reply: &Value) -> bool {
    match reply.get("code") {
        Some(Value::Number(n)) => n.as_u64() == Some(20000),
        Some(Value::String(s)) => s == "20000",
        _ => false,
    }
}

fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.trim() == s && s != "0" && !s.chars().any(char::is_control)
}

fn parse_login(reply: &Value) -> Result<(String, Account), String> {
    if !success_code(reply) {
        return Err("KAT login was not confirmed. Check your credentials.".into());
    }
    let profile = reply
        .get("data")
        .and_then(Value::as_object)
        .ok_or("KAT login returned no usable profile.")?;
    // Both inspected Gateway versions require the inner login-success flag
    // before accepting account identity. An outer success code is not enough.
    if !matches!(profile.get("flag"), Some(Value::Number(n)) if n.as_i64() == Some(1))
        && !matches!(profile.get("flag"), Some(Value::String(s)) if s == "1")
    {
        return Err("KAT login was not confirmed by the account service.".into());
    }
    let id = match profile.get("userId") {
        Some(Value::String(s)) if valid_id(s) => s.clone(),
        Some(Value::Number(n)) if n.as_u64().is_some_and(|id| id > 0) => n.to_string(),
        _ => return Err("KAT login returned no usable account identifier.".into()),
    };
    let name = profile
        .get("userName")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or("KAT login returned no usable account name.")?
        .to_owned();
    let avatar = optional_text(profile.get("avatar"));
    Ok((
        id,
        Account {
            name,
            login_token_status: LoginTokenStatus::from_field(profile.get("token")),
            avatar,
            points: profile.get("totalPoints").and_then(finite_nonnegative),
            history: History::default(),
            initial_history_error: None,
            scope: None,
            country: optional_text(profile.get("country")),
            gender: optional_text(profile.get("sex")),
            birthday: optional_text(profile.get("birthday")),
            shoe_size: optional_text(profile.get("shoeSize")),
            height: optional_text(profile.get("height")),
            weight: optional_text(profile.get("weight")),
            waistline: optional_text(profile.get("waist")),
            membership_type: optional_text(profile.get("membershipType")),
            unit_type: optional_text(profile.get("unitType")),
            registered_at: optional_text(profile.get("registerTime")),
        },
    ))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Period {
    Lifetime,
    Month,
    Today,
}

impl Period {
    fn condition(self) -> u8 {
        match self {
            Self::Lifetime => 1,
            Self::Month => 2,
            Self::Today => 3,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Lifetime => "Lifetime statistics",
            Self::Month => "Monthly statistics",
            Self::Today => "Today's statistics",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Date {
    year: u32,
    month: u32,
    day: u32,
}

impl Date {
    fn label(self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

fn local_date_and_zone() -> Result<(Date, String), String> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| "Cannot determine local date.")?;
    let seconds: libc::time_t = now
        .as_secs()
        .try_into()
        .map_err(|_| "Cannot determine local date.")?;
    let mut tm = std::mem::MaybeUninit::<libc::tm>::uninit();
    // SAFETY: localtime_r writes into the uninitialized tm buffer only.
    if unsafe { libc::localtime_r(&seconds, tm.as_mut_ptr()) }.is_null() {
        return Err("Cannot determine local timezone.".into());
    }
    // SAFETY: localtime_r returned non-null, so it initialized the full tm value.
    let tm = unsafe { tm.assume_init() };
    let offset = tm.tm_gmtoff;
    let minutes = offset.unsigned_abs() / 60;
    if minutes >= 24 * 60 || offset % 60 != 0 {
        return Err("Unsupported local timezone offset.".into());
    }
    let zone = format!(
        "{}{:02}:{:02}",
        if offset < 0 { '-' } else { '+' },
        minutes / 60,
        minutes % 60
    );
    Ok((
        Date {
            year: (tm.tm_year + 1900) as u32,
            month: (tm.tm_mon + 1) as u32,
            day: tm.tm_mday as u32,
        },
        zone,
    ))
}

fn number_part(s: &str, max_len: usize) -> Option<u32> {
    if s.is_empty() || s.len() > max_len || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn parse_date(text: &str) -> Option<Date> {
    // The verified probe accepts YYYY-MM[-DD] and YYYY/MM[/DD] as well
    // as ISO datetime values. Dates are compared as returned, not shifted.
    let (date, timestamp) = text
        .split_once(['T', ' '])
        .map_or((text, None), |(d, t)| (d, Some(t)));
    if let Some(t) = timestamp
        && (!date.contains('-') || !valid_iso_time(t))
    {
        return None;
    }
    let separator = if date.contains('/') { '/' } else { '-' };
    let mut parts = date.split(separator);
    let year_text = parts.next()?;
    if year_text.len() != 4 {
        return None;
    }
    let year = number_part(year_text, 4)?;
    let month = number_part(parts.next()?, 2)?;
    let day = match parts.next() {
        Some(s) => number_part(s, 2)?,
        None if timestamp.is_none() => 1,
        None => return None,
    };
    if parts.next().is_some() || year == 0 {
        return None;
    }
    let max = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        _ => return None,
    };
    (day >= 1 && day <= max).then_some(Date { year, month, day })
}

fn valid_iso_time(text: &str) -> bool {
    let (clock, zone) = if let Some(t) = text.strip_suffix('Z') {
        (t, None)
    } else if let Some((clock, zone)) = text.split_once(['+', '-']) {
        (clock, Some(zone))
    } else {
        (text, None)
    };
    fn valid_clock(text: &str, allow_seconds: bool) -> bool {
        let mut p = text.split(':');
        let hour = p.next().and_then(|s| number_part(s, 2));
        let minute = p.next().and_then(|s| number_part(s, 2));
        if !hour.is_some_and(|n| n < 24) || !minute.is_some_and(|n| n < 60) {
            return false;
        }
        if let Some(seconds) = p.next() {
            if !allow_seconds {
                return false;
            }
            let (seconds, fraction) = seconds
                .split_once('.')
                .map_or((seconds, None), |(s, f)| (s, Some(f)));
            if !number_part(seconds, 2).is_some_and(|n| n < 60)
                || fraction.is_some_and(|f| f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit()))
            {
                return false;
            }
        }
        p.next().is_none()
    }
    valid_clock(clock, true) && zone.is_none_or(|z| valid_clock(z, false))
}

/// Created only from a successful login. Never accept an ID from UI, disk or a URL.
/// This is a local limit on reading the same statistics as at sign-in. It is
/// not an access token or authorization to submit data.
#[derive(Clone)]
pub(super) struct ReadScope {
    owner: Arc<Secret<String>>,
    opened: Instant,
    revoked: Arc<AtomicBool>,
}

/// Local ownership evidence for the currently installed UI login only.
/// Keeps the immutable owner and session identity in the existing ReadScope;
/// never persists the account ID, exposes credentials, or grants write access.
pub(super) struct OwnershipWindow {
    scope: ReadScope,
    installed_at: Instant,
    installed_epoch: Duration,
}

impl OwnershipWindow {
    fn installed(scope: &ReadScope) -> Option<Self> {
        if !scope.active() {
            return None;
        }
        let installed_at = Instant::now();
        let installed_epoch = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
        Some(Self {
            scope: scope.clone(),
            installed_at,
            installed_epoch,
        })
    }

    // A conservative local check: the entire recorded interval must be
    // strictly within the same still-active UI login. Earlier logins and
    // observations whose clock provenance is missing are not rebound.
    pub(super) fn covers(&self, current: Option<&ReadScope>, start: u64, end: u64) -> bool {
        let Ok(wall) = SystemTime::now().duration_since(UNIX_EPOCH) else {
            return false;
        };
        let Some(monotonic_end) = self
            .installed_epoch
            .checked_add(self.installed_at.elapsed())
        else {
            return false;
        };
        self.covers_at(current, start, end, wall.min(monotonic_end))
    }

    fn covers_at(
        &self,
        current: Option<&ReadScope>,
        start: u64,
        end: u64,
        latest: Duration,
    ) -> bool {
        // Round the lower bound up to avoid attributing the partial
        // millisecond before installation to the account.
        let earliest_ms = self.installed_epoch.as_nanos().div_ceil(1_000_000);
        start < end
            && u128::from(start) >= earliest_ms
            && u128::from(end) <= latest.as_millis()
            && current.is_some_and(|scope| {
                scope.active() && self.scope.active() && self.scope.same_session(scope)
            })
    }
}

impl ReadScope {
    pub(super) fn ownership_window(&self) -> Option<OwnershipWindow> {
        OwnershipWindow::installed(self)
    }

    fn new(owner: String, revoked: Arc<AtomicBool>) -> Self {
        Self {
            owner: Arc::new(Secret::new(owner)),
            opened: Instant::now(),
            revoked,
        }
    }

    #[cfg(test)]
    pub(super) fn fixture() -> Self {
        Self::new("42".into(), Arc::default())
    }

    pub(super) fn same_session(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.revoked, &other.revoked)
    }

    pub(super) fn revoke(&self) {
        self.revoked.store(true, Ordering::Release);
    }

    pub(super) fn active(&self) -> bool {
        !self.revoked.load(Ordering::Acquire) && self.opened.elapsed() < Duration::from_secs(3600)
    }

    pub(super) fn refresh(&self) -> Result<History, String> {
        self.read_with(|period, zone| get_statistics(&self.owner, period, zone, &|| !self.active()))
    }

    fn read_with(
        &self,
        mut fetch: impl FnMut(Period, &str) -> Result<Value, String>,
    ) -> Result<History, String> {
        let (now, zone) = local_date_and_zone()?;
        let mut result = History::default();
        for period in [Period::Lifetime, Period::Month, Period::Today] {
            if !self.active() {
                return Err("Sign in again to refresh KAT history.".into());
            }
            let reply = fetch(period, &zone)?;
            result.collect(&reply, period, &self.owner)?;
        }
        if !self.active() {
            return Err("This account session has ended.".into());
        }
        if local_date_and_zone()? != (now, zone) {
            return Err("The date or time zone changed. Refresh again.".into());
        }
        result.date = now.label();
        result.received = Some(Instant::now());
        Ok(result)
    }
}

#[derive(Clone, Default)]
pub(super) struct History {
    pub date: String,
    pub received: Option<Instant>,
    pub days: BTreeMap<String, Totals>,
    pub months: BTreeMap<String, Totals>,
    pub lifetime: Option<Totals>,
}

fn check_owner(value: &Value, owner: &str) -> Result<(), String> {
    if let Some(id) = value.get("userId") {
        let matches = match id {
            Value::String(id) => id == owner,
            Value::Number(id) => id.as_u64().is_some_and(|n| n.to_string() == owner),
            _ => false,
        };
        if !matches {
            return Err("The response did not match this KAT account.".into());
        }
    }
    Ok(())
}

impl Totals {
    fn accumulate(&mut self, value: Self) -> Result<(), String> {
        self.steps += value.steps;
        self.hours += value.hours;
        self.distance_km += value.distance_km;
        self.calories += value.calories;
        if self.steps > (1_u64 << 53) as f64
            || ![self.hours, self.distance_km, self.calories]
                .into_iter()
                .all(f64::is_finite)
        {
            return Err("KAT totals exceed the supported range.".into());
        }
        Ok(())
    }
}
impl History {
    pub(super) fn today(&self) -> Option<&Totals> {
        self.days.get(&self.date)
    }
    pub(super) fn month(&self) -> Option<&Totals> {
        self.months.get(self.date.get(..7)?)
    }
    fn collect(&mut self, reply: &Value, period: Period, owner: &str) -> Result<(), String> {
        let error = |message: &str| format!("{}: {message}", period.label());
        if !success_code(reply) {
            return Err(error("Gateway did not confirm the response."));
        }
        check_owner(reply, owner)?;
        let data = reply
            .get("data")
            .ok_or_else(|| error("Missing statistics data."))?;
        let decoded;
        let rows = if let Some(text) = data.as_str() {
            decoded = serde_json::from_str::<Value>(text)
                .map_err(|_| error("Invalid statistics JSON."))?;
            decoded.as_array()
        } else {
            data.as_array()
        }
        .ok_or_else(|| error("Unrecognized statistics data."))?;
        for row in rows {
            check_owner(row, owner)?;
            let read = |key: &str| {
                row.get(key)
                    .and_then(finite_nonnegative)
                    .ok_or_else(|| error("Missing or invalid statistics values."))
            };
            let totals = Totals {
                steps: read("totalSteps")?,
                hours: read("hours")?,
                distance_km: read("kilometers")?,
                calories: read("calories")?,
            };
            if totals.steps.fract() != 0. || totals.steps > (1_u64 << 53) as f64 {
                return Err(error("Invalid step count."));
            }
            let date = |key: &str| {
                let label = row
                    .get(key)
                    .and_then(Value::as_str)
                    .ok_or_else(|| error("Missing date."))?;
                if key == "day"
                    && label
                        .split(['T', ' '])
                        .next()
                        .unwrap_or_default()
                        .split(['-', '/'])
                        .count()
                        != 3
                {
                    return Err(error("Incomplete day."));
                }
                parse_date(label).ok_or_else(|| error("Unrecognized statistics date."))
            };
            match period {
                Period::Lifetime => self
                    .lifetime
                    .get_or_insert_with(Totals::default)
                    .accumulate(totals)?,
                Period::Month => {
                    let month = date("month")?;
                    self.months
                        .entry(format!("{:04}-{:02}", month.year, month.month))
                        .or_default()
                        .accumulate(totals)?;
                }
                // Gateway uses the first matching daily row. Do not add duplicate days.
                Period::Today => {
                    self.days.entry(date("day")?.label()).or_insert(totals);
                }
            }
        }
        Ok(())
    }
}

/// Call only after the user has explicitly approved the displayed Ethernet
/// adapter/address. Revalidate it before hashing credentials or contacting KAT.
pub(crate) fn connect(
    email: Secret<String>,
    password: Secret<String>,
    approved: EthernetAdapter,
    cancelled: Arc<AtomicBool>,
) -> Result<Account, String> {
    let adapter = approved_adapter_at(Path::new("/sys/class/net"), &approved)?;
    let email = email.trim();
    if email.is_empty() {
        return Err("Enter your KAT account email.".into());
    }
    // Bound the small login payload before writing to the child pipe.
    if email.len() > 254 || email.chars().any(char::is_control) {
        return Err("Invalid KAT account email.".into());
    }
    let digest = password_digest(&password, &|| cancelled.load(Ordering::Acquire))?;
    drop(password);
    if cancelled.load(Ordering::Acquire) {
        return Err("Sign-in cancelled.".into());
    }
    let reply = login(email, &digest, &adapter.mac, &|| {
        cancelled.load(Ordering::Acquire)
    })?;
    drop(digest);
    let (user_id, account) = parse_login(&reply)?;
    drop(reply);
    let scope = ReadScope::new(user_id, cancelled);
    finish_login(account, scope, ReadScope::refresh)
}

// Account confirmation and initial statistics retrieval are distinct operations.
// Keep the confirmed account if a read fails, but never publish partial totals or
// a cancelled login. A failed read does not create any new authorization.
fn finish_login(
    mut account: Account,
    scope: ReadScope,
    refresh: impl FnOnce(&ReadScope) -> Result<History, String>,
) -> Result<Account, String> {
    if !scope.active() {
        return Err("Sign-in cancelled or expired.".into());
    }
    let result = refresh(&scope);
    if !scope.active() {
        return Err("Sign-in cancelled or expired.".into());
    }
    match result {
        Ok(history) => account.history = history,
        Err(error) => account.initial_history_error = Some(error),
    }
    account.scope = Some(scope);
    Ok(account)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capabilities_do_not_enable_unverified_access_or_persistence() {
        for action in [AccountAction::LoginSnapshot, AccountAction::Points] {
            assert!(ACCOUNT_CAPABILITIES.iter().any(|c| c.action == action
                && c.status == CapabilityStatus::VerifiedSnapshot
                && !c.detail.is_empty()));
        }
        assert!(
            ACCOUNT_CAPABILITIES
                .iter()
                .any(|c| c.action == AccountAction::FitnessRefresh
                    && c.status == CapabilityStatus::SessionRead)
        );
        {
            let action = AccountAction::SavedSignIn;
            assert!(
                ACCOUNT_CAPABILITIES.iter().any(|c| c.action == action
                    && c.status == CapabilityStatus::AuthenticationUnverified)
            );
        }
        for action in [
            AccountAction::Avatars,
            AccountAction::Achievements,
            AccountAction::Ranking,
        ] {
            assert!(
                ACCOUNT_CAPABILITIES
                    .iter()
                    .any(|c| c.action == action && c.status == CapabilityStatus::MetadataOnly)
            );
        }
        assert_eq!(date().label(), "2026-12-12");
    }

    #[test]
    fn adapter_preview_requires_unique_physical_ethernet_and_unchanged_address() {
        let root = std::env::temp_dir().join(format!(
            "kat-account-adapters-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let add = |name: &str, physical: bool, wireless: bool| {
            let dir = root.join(name);
            std::fs::create_dir(&dir).unwrap();
            if physical {
                std::fs::create_dir(dir.join("device")).unwrap();
            }
            if wireless {
                std::fs::create_dir(dir.join("wireless")).unwrap();
            }
            std::fs::write(dir.join("type"), "1\n").unwrap();
            std::fs::write(dir.join("address"), "02:12:34:56:78:9a\n").unwrap();
        };
        add("virtual", false, false);
        add("wifi", true, true);
        assert!(adapter_at(&root).is_err());
        add("ethernet", true, false);
        let approved = adapter_at(&root).unwrap();
        assert_eq!(approved.name, "ethernet");
        assert_eq!(approved.mac, "02-12-34-56-78-9A");
        assert!(approved_adapter_at(&root, &approved).is_ok());
        std::fs::write(root.join("ethernet/address"), "02:12:34:56:78:9b").unwrap();
        assert!(approved_adapter_at(&root, &approved).is_err());
        add("other", true, false);
        assert!(adapter_at(&root).is_err());
    }

    fn date() -> Date {
        Date {
            year: 2026,
            month: 12,
            day: 12,
        }
    }

    #[test]
    fn subprocess_transport_cancels_and_reaps_and_bounds_output() {
        let echo = child_output(Command::new("/usr/bin/cat"), b"fixture", 7, "Test", &|| {
            false
        })
        .unwrap();
        assert_eq!(&echo[..], b"fixture");
        assert!(
            child_output(Command::new("/usr/bin/cat"), b"fixture", 6, "Test", &|| {
                false
            })
            .is_err()
        );
        assert!(child_output(Command::new("/usr/bin/false"), b"", 10, "Test", &|| false).is_err());
        assert_eq!(
            child_output(
                Command::new("/no-such-test-binary"),
                b"",
                10,
                "Test",
                &|| true
            )
            .unwrap_err(),
            "Test cancelled."
        );
        let cancel = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(100));
                cancel.store(true, Ordering::Release);
            });
            let started = Instant::now();
            let mut cmd = Command::new("/usr/bin/sleep");
            cmd.arg("30");
            assert_eq!(
                child_output(cmd, b"", 10, "Test", &|| cancel.load(Ordering::Acquire)).unwrap_err(),
                "Test cancelled."
            );
            assert!(started.elapsed() < REQUEST_TIMEOUT);
        });
    }

    #[test]
    fn ascii_password_encoding_and_mac_validation() {
        assert_eq!(
            password_digest(" abc ", &|| false).unwrap().as_str(),
            "900150983cd24fb0d6963f7d28e17f72"
        );
        assert!(password_digest("é", &|| false).is_err());
        assert!(password_digest(" ", &|| false).is_err());
        assert_eq!(
            mac_address("02:12:34:56:78:9a").as_deref(),
            Some("02-12-34-56-78-9A")
        );
        assert!(mac_address("00:00:00:00:00:00").is_none());
        assert!(mac_address("ff:ff:ff:ff:ff:ff").is_none());
        assert!(mac_address("01:12:34:56:78:9a").is_none());
    }

    #[test]
    fn login_token_diagnostics_classify_without_retaining_secret() {
        for (field, expected) in [
            (None, LoginTokenStatus::Missing),
            (Some(Value::Null), LoginTokenStatus::Empty),
            (Some(json!("   ")), LoginTokenStatus::Empty),
            (
                Some(json!("fixture-secret")),
                LoginTokenStatus::NonemptyString,
            ),
            (Some(json!(123)), LoginTokenStatus::OtherType),
            (
                Some(json!({"value": "fixture-secret"})),
                LoginTokenStatus::OtherType,
            ),
        ] {
            let mut response =
                json!({"code":20000,"data":{"flag":1,"userId":42,"userName":"Example"}});
            if let Some(field) = field {
                response["data"]["token"] = field;
            }
            let (_, account) = parse_login(&response).unwrap();
            assert_eq!(account.login_token_status, expected);
            assert!(
                !account
                    .login_token_status
                    .label()
                    .contains("fixture-secret")
            );
        }
    }

    #[test]
    fn login_profile_excludes_secrets_and_rejects_unconfirmed_login() {
        let reply = json!({"code":"20000","data":{"flag":1,"userId":42,"userName":"Example","totalPoints":"12.5","height":180,"sex":1,"waist":"90","avatar":7,"membershipType":2,"token":"synthetic"}});
        let (id, account) = parse_login(&reply).unwrap();
        assert_eq!(id, "42");
        assert_eq!(account.name, "Example");
        assert_eq!(account.points, Some(12.5));
        assert_eq!(account.height.as_deref(), Some("180"));
        assert_eq!(account.gender.as_deref(), Some("1"));
        assert_eq!(account.waistline.as_deref(), Some("90"));
        assert_eq!(account.avatar.as_deref(), Some("7"));
        assert_eq!(account.membership_type.as_deref(), Some("2"));
        assert!(account.history.today().is_none());
        assert!(
            parse_login(&json!({"code":40000,"data":{"flag":1,"userId":42,"userName":"Example"}}))
                .is_err()
        );
        assert!(
            parse_login(&json!({"code":20000,"data":{"flag":1,"userName":"Example"}})).is_err()
        );
    }

    #[test]
    fn login_requires_official_inner_success_flag_and_wire_field_names() {
        for flag in [
            None,
            Some(json!(0)),
            Some(json!(2)),
            Some(json!(true)),
            Some(json!(null)),
            Some(json!("0")),
        ] {
            let mut response =
                json!({"code":20000,"data":{"userId":42,"userName":"Example","token":"fixture"}});
            if let Some(flag) = flag {
                response["data"]["flag"] = flag;
            }
            assert!(parse_login(&response).is_err());
        }
        let response = json!({"code":20000,"data":{"flag":"1","userId":42,"userName":"Example","sex":2,"waist":90,"gender":1,"waistline":10}});
        let (_, account) = parse_login(&response).unwrap();
        assert_eq!(account.gender.as_deref(), Some("2"));
        assert_eq!(account.waistline.as_deref(), Some("90"));
        let (_, account) = parse_login(&json!({"code":20000,"data":{"flag":1,"userId":42,"userName":"Example","gender":1,"waistline":10}})).unwrap();
        assert_eq!(account.gender, None);
        assert_eq!(account.waistline, None);
    }

    #[test]
    fn initial_history_failure_preserves_confirmed_account_but_not_totals() {
        let response = json!({"code":20000,"data":{"flag":1,"userId":42,"userName":"Example","unitType":2,"registerTime":"2025-01-01"}});
        let (id, account) = parse_login(&response).unwrap();
        let scope = ReadScope::new(id, Arc::default());
        let linked = finish_login(account, scope.clone(), |_| {
            Err("Statistics unavailable.".into())
        })
        .unwrap();
        assert_eq!(linked.name, "Example");
        assert_eq!(linked.unit_type.as_deref(), Some("2"));
        assert_eq!(linked.registered_at.as_deref(), Some("2025-01-01"));
        assert!(linked.history.received.is_none());
        assert!(linked.history.lifetime.is_none());
        assert_eq!(
            linked.initial_history_error.as_deref(),
            Some("Statistics unavailable.")
        );
        assert!(linked.scope.as_ref().unwrap().same_session(&scope));
        let (id, account) = parse_login(&response).unwrap();
        let scope = ReadScope::new(id, Arc::default());
        assert!(
            finish_login(account, scope, |scope| {
                scope.revoke();
                Err("Cancelled".into())
            })
            .is_err()
        );
    }

    #[test]
    fn statistics_selects_dates_and_preserves_units() {
        let rows = json!([
            {"month":"2026-11","day":"2026-11-12","totalSteps":100,"hours":1,"kilometers":2,"calories":3},
            {"month":"2026/12","day":"2026-12-12T09:00:00+10:00","totalSteps":"20","hours":"0.5","kilometers":"0.1","calories":4},
            {"month":"2026-12","day":"2026-12-12","totalSteps":30,"hours":1,"kilometers":0.2,"calories":5}
        ]);
        let reply = json!({"code":20000,"data":rows.to_string()});
        let mut history = History {
            date: date().label(),
            ..Default::default()
        };
        for period in [Period::Today, Period::Month, Period::Lifetime] {
            history.collect(&reply, period, "42").unwrap();
        }
        assert_eq!(history.days["2026-11-12"].steps, 100.);
        assert_eq!(history.months["2026-11"].steps, 100.);
        let lifetime = history.lifetime.unwrap();
        assert_eq!(lifetime.steps, 150.0);
        let month = history.month().unwrap();
        assert_eq!(month.steps, 50.0);
        assert_eq!(month.hours, 1.5);
        let today = history.today().unwrap();
        assert_eq!(today.steps, 20.0);
        assert_eq!(today.distance_km, 0.1);
        assert_eq!(today.calories, 4.0);
    }

    #[test]
    fn invalid_statistics_are_errors_not_zero_totals() {
        let mut history = History::default();
        for data in [
            json!(null),
            json!("broken"),
            json!([{}]),
            json!([{"totalSteps":-1,"hours":0,"kilometers":0,"calories":0}]),
            json!([{"totalSteps":"NaN","hours":0,"kilometers":0,"calories":0}]),
            json!([{"totalSteps":0.5,"hours":0,"kilometers":0,"calories":0}]),
        ] {
            assert!(
                history
                    .collect(&json!({"code":20000,"data":data}), Period::Lifetime, "42")
                    .is_err()
            );
        }
        assert!(
            history
                .collect(&json!({"code":40000,"data":[]}), Period::Today, "42")
                .is_err()
        );
        for day in ["2026-02-30", "2026-12", "bad"] {
            assert!(history.collect(&json!({"code":20000,"data":[{"day":day,"totalSteps":0,"hours":0,"kilometers":0,"calories":0}]}),Period::Today,"42").is_err());
        }
        history
            .collect(&json!({"code":20000,"data":[]}), Period::Today, "42")
            .unwrap();
        assert!(history.today().is_none());
    }

    #[test]
    fn history_stops_on_disconnect_and_rejects_foreign_data() {
        let scope = ReadScope::new("42".into(), Arc::default());
        let mut calls = 0;
        let result = scope.read_with(|_, _| {
            calls += 1;
            scope.revoke();
            Ok(json!({"code":20000,"data":[]}))
        });
        assert!(result.is_err());
        assert_eq!(calls, 1);
        let scope = ReadScope::new("42".into(), Arc::default());
        for reply in [
            json!({"userId":41,"code":20000,"data":[]}),
            json!({"code":20000,"data":[{"userId":"100","totalSteps":5,"hours":0,"kilometers":0,"calories":0}]}),
        ] {
            assert!(scope.read_with(|_, _| Ok(reply.clone())).is_err());
        }
        let mut expired = scope;
        expired.opened -= Duration::from_secs(3601);
        assert!(expired.read_with(|_, _| panic!("expired")).is_err());
    }

    #[test]
    fn all_periods_are_required_to_publish_a_refresh() {
        let scope = ReadScope::new("42".into(), Arc::default());
        let (today, _) = local_date_and_zone().unwrap();
        let data = json!({"code":20000,"data":[{"userId":42,"day":today.label(),"month":today.label(),"totalSteps":"150","hours":0.1,"kilometers":0.105,"calories":10.8}]});
        let history = scope.read_with(|_, _| Ok(data.clone())).unwrap();
        assert_eq!(history.today().unwrap().steps, 150.);
        assert_eq!(history.month().unwrap().steps, 150.);
        assert_eq!(history.lifetime.unwrap().steps, 150.);
        assert!(
            scope
                .read_with(|period, _| if period == Period::Today {
                    Err("offline".into())
                } else {
                    Ok(data.clone())
                })
                .is_err()
        );
    }

    #[test]
    fn transport_constructs_only_fixed_arguments_and_escapes_private_query() {
        let body = login_body("example@example.invalid", "digest", "02-00-00-00-00-01").unwrap();
        let decoded: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(decoded["username"], "example@example.invalid");
        assert_eq!(decoded["password"], "digest");
        let config = statistics_config("id\"\nurl = evil", Period::Today, "+10:00");
        assert_eq!(config.lines().count(), 1);
        assert!(config.contains("userId=id%22%0Aurl%20%3D%20evil"));
        assert!(config.contains("timeZone=%2B10%3A00"));
        let mut command = curl_command(LOGIN_LIMIT);
        command.args(["--request", "POST", "--data-binary", "@-", "--url", LOGIN]);
        let args: Vec<_> = command.get_args().map(|s| s.to_str().unwrap()).collect();
        assert_eq!(args[0], "-q");
        assert!(args.contains(&"=https"));
        assert!(args.contains(&"@-"));
        assert!(!args.contains(&"--location"));
        assert!(!args.contains(&"--insecure"));
        assert!(
            !args
                .iter()
                .any(|s| s.contains("example@") || s.contains("digest"))
        );
        assert!(response_json(b"{}\n302", "test", 100).is_err());
        assert!(response_json(b"not json\n200", "test", 100).is_err());
        assert!(response_json(b"{}\n200", "test", 100).is_ok());
    }
}

#[cfg(test)]
mod ownership_tests {
    use super::*;

    #[test]
    fn entire_interval_requires_one_uninterrupted_active_login() {
        let scope = ReadScope::fixture();
        let window = OwnershipWindow {
            scope: scope.clone(),
            installed_at: Instant::now(),
            installed_epoch: Duration::from_micros(1_000_001),
        };
        let check =
            |current, start, end| window.covers_at(current, start, end, Duration::from_secs(3));
        assert!(check(Some(&scope), 1001, 2500));
        assert!(!check(Some(&scope), 1000, 2500)); // began before login
        assert!(!check(Some(&scope), 1001, 3001)); // future end
        assert!(!check(Some(&scope), 2000, 2000));
        assert!(!check(None, 1001, 2500));
        let replacement = ReadScope::fixture(); // same user ID, new login
        assert!(!check(Some(&replacement), 1001, 2500));
        scope.revoke();
        assert!(!check(Some(&scope), 1001, 2500));
        assert!(scope.ownership_window().is_none());
    }
}
