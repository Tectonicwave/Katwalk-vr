//! Public release discovery. Network requests never run on the UI or sensor
//! thread, and this module never installs or executes a downloaded program.

use serde::Deserialize;
use std::{
    process::Command,
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

const API: &str = "https://api.github.com/repos/Tectonicwave/Katwalk-vr/releases/latest";
pub(crate) const RELEASES: &str = "https://github.com/Tectonicwave/Katwalk-vr/releases";
pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");
const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 3600);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Version(u64, u64, u64);

impl Version {
    fn parse(tag: &str) -> Option<Self> {
        let mut parts = tag.strip_prefix('v').unwrap_or(tag).split('.');
        let parse = |s: &str| {
            if s.is_empty()
                || (s.len() > 1 && s.starts_with('0'))
                || !s.bytes().all(|b| b.is_ascii_digit())
            {
                None
            } else {
                s.parse().ok()
            }
        };
        let version = Self(
            parse(parts.next()?)?,
            parse(parts.next()?)?,
            parse(parts.next()?)?,
        );

        parts.next().is_none().then_some(version)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Status {
    Pending,
    Checking,
    Current(String),
    Available(String),
    NoPublicRelease,
    Failed(String),
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
}

fn interpret(http: u16, body: &[u8], current: &str) -> Result<Status, String> {
    match http {
        404 => return Ok(Status::NoPublicRelease),
        403 | 429 => return Err("GitHub refused the request or rate-limited it.".into()),
        200 => {}
        n => return Err(format!("GitHub returned HTTP {n}.")),
    }

    let release: Release =
        serde_json::from_slice(body).map_err(|_| "Invalid GitHub release response.")?;

    if release.draft || release.prerelease {
        return Err("GitHub did not return a stable published release.".into());
    }

    let latest = Version::parse(&release.tag_name)
        .ok_or("Release tag is not a supported stable version.")?;
    let installed = Version::parse(current).ok_or("Installed version is invalid.")?;

    if latest > installed {
        Ok(Status::Available(release.tag_name))
    } else {
        Ok(Status::Current(release.tag_name))
    }
}

fn check() -> Result<Status, String> {
    // curl is a normal Linux distribution dependency. Ignore local curlrc,
    // use HTTPS only, and send no credentials or local telemetry.
    let output = Command::new("curl")
        .args([
            "-q",
            "--silent",
            "--show-error",
            "--connect-timeout",
            "5",
            "--max-time",
            "15",
            "--max-filesize",
            "1048576",
            "--proto",
            "=https",
            "--header",
            "Accept: application/vnd.github+json",
            "--header",
            "X-GitHub-Api-Version: 2022-11-28",
            "--user-agent",
            "katwalk-linux-release-check",
            "--write-out",
            "\n%{http_code}",
            API,
        ])
        .output()
        .map_err(|e| format!("Cannot start release check: {e}"))?;

    if !output.status.success() {
        return Err(format!(
            "GitHub request failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }

    let split = output
        .stdout
        .iter()
        .rposition(|b| *b == b'\n')
        .ok_or("Missing HTTP status.")?;
    let http = std::str::from_utf8(&output.stdout[split + 1..])
        .ok()
        .and_then(|s| s.parse().ok())
        .ok_or("Invalid HTTP status.")?;

    interpret(http, &output.stdout[..split], VERSION)
}

pub(crate) struct Updates {
    status: Status,
    result: Option<Receiver<Result<Status, String>>>,
    next: Option<Instant>,
    pub(crate) open: bool,
}

impl Default for Updates {
    fn default() -> Self {
        Self {
            status: Status::Pending,
            result: None,
            next: None,
            open: false,
        }
    }
}

impl Updates {
    pub(crate) fn poll(&mut self, ctx: &eframe::egui::Context) {
        if let Some(receiver) = &self.result {
            let result = match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Disconnected) => {
                    Some(Err("Release checker stopped unexpectedly.".into()))
                }
                Err(TryRecvError::Empty) => None,
            };

            if let Some(result) = result {
                self.status = result.unwrap_or_else(Status::Failed);
                self.result = None;
                self.next = Some(Instant::now() + CHECK_INTERVAL);
            }
        }
        if !cfg!(test) && self.result.is_none() && self.next.is_none_or(|t| Instant::now() >= t) {
            self.start(ctx);
        }
    }

    fn start(&mut self, ctx: &eframe::egui::Context) {
        if self.result.is_some() {
            return;
        }

        let (send, receive) = mpsc::channel();
        let context = ctx.clone();

        match std::thread::Builder::new()
            .name("katwalk-updates".into())
            .spawn(move || {
                let _ = send.send(check());
                context.request_repaint();
            }) {
            Ok(_) => {
                self.result = Some(receive);
                self.status = Status::Checking;
            }
            Err(error) => {
                self.status = Status::Failed(format!("Cannot start update checker: {error}"));
                self.next = Some(Instant::now() + CHECK_INTERVAL);
            }
        }
    }

    pub(crate) fn navigation(&mut self, ui: &mut eframe::egui::Ui) {
        let available = matches!(self.status, Status::Available(_));
        let button = ui.add(
            eframe::egui::Button::new(crate::emphasis("Updates", 13.).color(if available {
                crate::accent()
            } else {
                crate::muted()
            }))
            .frame(false),
        );
        if available {
            ui.painter().circle_filled(
                button.rect.right_top() + eframe::egui::vec2(-4., 6.),
                3.,
                crate::accent(),
            );
        }
        if button
            .on_hover_text(if available {
                format!("KAT Walk {VERSION} · Update available")
            } else {
                format!("KAT Walk {VERSION} · Check for updates")
            })
            .clicked()
        {
            self.open = true;
        }
    }

    pub(crate) fn dialog(&mut self, ctx: &eframe::egui::Context) {
        if !self.open {
            return;
        }
        let closed = crate::dialog(ctx, "katwalk-updates", "Application updates", 414., |ui| {
            ui.label(format!("Installed version: {VERSION}"));

            match &self.status {
                Status::Pending => {
                    ui.label("Not checked yet.");
                }
                Status::Checking => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Checking GitHub…");
                    });
                }
                Status::Current(tag) => {
                    ui.label(format!("No newer stable release · GitHub: {tag}"));
                }
                Status::Available(tag) => {
                    ui.label(format!("New stable release: {tag}"));
                    ui.hyperlink_to("Download latest release", format!("{RELEASES}/tag/{tag}"));
                    ui.label("Close KAT Walk and any VR games before installing an update.");
                }
                Status::NoPublicRelease => {
                    ui.label("No accessible public release found. The repository may be private or have no published release.");
                }
                Status::Failed(reason) => {
                    ui.label(reason);
                }
            }

            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(
                        self.result.is_none(),
                        eframe::egui::Button::new("Check now"),
                    )
                    .clicked()
                {
                    self.start(ctx);
                }

                ui.hyperlink_to("All releases", RELEASES);
            });

            ui.label("Checks GitHub at startup and every six hours while open. Downloads and installation are your choice.");
        });
        self.open = !closed;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(tag: &str) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({"tag_name":tag,"draft":false,"prerelease":false}))
            .unwrap()
    }

    #[test]
    fn compares_numeric_versions_not_strings() {
        assert_eq!(
            interpret(200, &response("v0.10.0"), "0.3.0").unwrap(),
            Status::Available("v0.10.0".into())
        );
        assert_eq!(
            interpret(200, &response("0.3.0"), "0.3.0").unwrap(),
            Status::Current("0.3.0".into())
        );
        assert_eq!(
            interpret(200, &response("0.2.9"), "0.3.0").unwrap(),
            Status::Current("0.2.9".into())
        );
    }

    #[test]
    fn rejects_untrusted_tags_and_unstable_releases() {
        for tag in [
            "v0.4.0-rc.1",
            "latest",
            "v01.0.0",
            "v0.3.0/evil",
            "https://bad.example",
            "0.4",
            "0.4.0+meta",
        ] {
            assert!(interpret(200, &response(tag), "0.3.0").is_err());
        }

        assert!(
            interpret(
                200,
                br#"{"tag_name":"0.4.0","draft":true,"prerelease":false}"#,
                "0.3.0"
            )
            .is_err()
        );
        assert!(
            interpret(
                200,
                br#"{"tag_name":"0.4.0","draft":false,"prerelease":true}"#,
                "0.3.0"
            )
            .is_err()
        );
    }

    #[test]
    fn distinguishes_unpublished_release_and_network_failures() {
        assert_eq!(
            interpret(404, b"{}", "0.3.0").unwrap(),
            Status::NoPublicRelease
        );

        for status in [301, 403, 429, 500] {
            assert!(interpret(status, b"{}", "0.3.0").is_err());
        }

        assert!(interpret(200, b"invalid", "0.3.0").is_err());
    }

    #[test]
    #[ignore = "explicit online check"]
    fn current_public_endpoint() {
        eprintln!("GitHub release check: {:?}", check());

        assert!(check().is_ok());
    }
}
