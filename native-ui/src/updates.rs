//! Public release discovery and explicitly requested, verified AppImage updates.
//! Network requests never run on the UI or sensor thread.

mod appimage;

use serde::Deserialize;
use std::{
    process::Command,
    sync::{
        Arc,
        mpsc::{self, Receiver, TryRecvError},
    },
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
    Available(String, Option<Asset>),
    NoPublicRelease,
    Failed(String),
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    #[serde(default)]
    assets: serde_json::Value,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Asset {
    url: String,
    size: u64,
    digest: String,
    name: String,
    checksum_url: String,
    checksum_size: u64,
}

impl Asset {
    fn for_release(release: &Release, version: Version) -> Option<Self> {
        let name = format!(
            "KAT-Walk-{}.{}.{}-x86_64.AppImage",
            version.0, version.1, version.2
        );
        let assets = release.assets.as_array()?;
        let find = |name: &str| {
            let mut matches = assets
                .iter()
                .filter(|asset| asset.get("name").and_then(|value| value.as_str()) == Some(name));
            let asset = matches.next()?;
            let url = format!("{RELEASES}/download/{}/{name}", release.tag_name);
            if matches.next().is_some()
                || asset.get("state")?.as_str()? != "uploaded"
                || asset.get("browser_download_url")?.as_str()? != url
            {
                return None;
            }
            Some((asset, url))
        };
        let (asset, url) = find(&name)?;
        let size = asset.get("size")?.as_u64()?;
        if !(appimage::MIN_SIZE..=appimage::MAX_SIZE).contains(&size) {
            return None;
        }
        let digest = asset.get("digest")?.as_str()?.strip_prefix("sha256:")?;
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let (checksum, checksum_url) = find(&format!("{name}.sha256"))?;
        let checksum_size = checksum.get("size")?.as_u64()?;
        // Packaging writes one GNU sha256sum line, with the exact asset name.
        if checksum_size != (64 + 2 + name.len() + 1) as u64 {
            return None;
        }
        Some(Self {
            url,
            size,
            digest: digest.to_ascii_lowercase(),
            name,
            checksum_url,
            checksum_size,
        })
    }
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
        let asset = Asset::for_release(&release, latest);
        Ok(Status::Available(release.tag_name, asset))
    } else {
        Ok(Status::Current(release.tag_name))
    }
}

fn check() -> Result<Status, String> {
    // curl is a normal Linux distribution dependency. Ignore local curlrc,
    // use HTTPS only, and send no credentials or local telemetry.
    let output = Command::new(appimage::CURL)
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
    target: Option<Arc<appimage::Target>>,
    download: Option<Receiver<Result<appimage::Prepared, String>>>,
    progress: Option<(Arc<appimage::Progress>, u64)>,
    prepared: Option<appimage::Prepared>,
    opted_in: bool,
    update_error: Option<String>,
    restart_requested: bool,
}

impl Default for Updates {
    fn default() -> Self {
        Self {
            status: Status::Pending,
            result: None,
            next: None,
            open: false,
            target: appimage::Target::packaged(),
            download: None,
            progress: None,
            prepared: None,
            opted_in: false,
            update_error: None,
            restart_requested: false,
        }
    }
}

impl Updates {
    pub(crate) fn poll(&mut self, ctx: &eframe::egui::Context) {
        if let Some(receiver) = &self.download {
            let result = match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Disconnected) => {
                    Some(Err("AppImage download stopped unexpectedly.".into()))
                }
                Err(TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                self.download = None;
                self.progress = None;
                if self.opted_in {
                    match result {
                        Ok(prepared) => self.prepared = Some(prepared),
                        Err(error) => {
                            self.opted_in = false;
                            self.update_error = Some(error);
                        }
                    }
                }
            }
        }
        if self.download.is_some() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }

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
        if !cfg!(test)
            && self.result.is_none()
            && !self.update_busy()
            && self.next.is_none_or(|t| Instant::now() >= t)
        {
            self.start(ctx);
        }
    }

    fn start(&mut self, ctx: &eframe::egui::Context) {
        if self.result.is_some() || self.update_busy() {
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

    fn update_busy(&self) -> bool {
        self.download.is_some() || self.prepared.is_some() || self.restart_requested
    }

    fn start_download(&mut self, ctx: &eframe::egui::Context, asset: Asset) {
        if self.update_busy() || self.result.is_some() {
            return;
        }
        let Some(target) = self.target.clone() else {
            return;
        };
        let (send, receive) = mpsc::channel();
        let context = ctx.clone();
        let progress = Arc::new(appimage::Progress::default());
        let worker_progress = Arc::clone(&progress);
        let size = asset.size;
        match std::thread::Builder::new()
            .name("katwalk-appimage-download".into())
            .spawn(move || {
                let _ = send.send(appimage::download(target, asset, &worker_progress));
                context.request_repaint();
            }) {
            Ok(_) => {
                self.download = Some(receive);
                self.progress = Some((progress, size));
                self.opted_in = true;
                self.update_error = None;
            }
            Err(error) => {
                self.update_error = Some(format!("Cannot start AppImage download: {error}"));
            }
        }
    }

    fn cancel_update(&mut self) {
        if let Some((progress, _)) = &self.progress {
            progress.cancel();
        }
        self.opted_in = false;
        self.prepared = None;
        self.update_error = None;
    }

    fn maybe_install(&mut self, can_install: bool) {
        if !can_install || !self.opted_in {
            return;
        }
        let Some(prepared) = self.prepared.take() else {
            return;
        };
        self.opted_in = false;
        match prepared.install() {
            Ok(()) => {
                self.target = None;
                self.restart_requested = true;
            }
            Err(error) => self.update_error = Some(error),
        }
    }

    pub(crate) fn take_restart_request(&mut self) -> bool {
        std::mem::take(&mut self.restart_requested)
    }

    pub(crate) fn navigation(&mut self, ui: &mut eframe::egui::Ui) {
        let available = matches!(self.status, Status::Available(..));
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

    pub(crate) fn dialog(&mut self, ctx: &eframe::egui::Context, can_install: bool) {
        if !self.open {
            self.maybe_install(can_install);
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
                Status::Available(tag, _) => {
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

            if self.download.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(if self.opted_in {
                        "Downloading AppImage…"
                    } else {
                        "Finishing cancelled download…"
                    });
                });
                if let Some((progress, size)) = &self.progress {
                    let bytes = progress.bytes();
                    let fraction = bytes as f32 / *size as f32;
                    ui.add(eframe::egui::ProgressBar::new(fraction).show_percentage());
                    if self.opted_in && bytes == *size {
                        ui.label("Verifying downloaded AppImage…");
                    }
                }
            } else if self.prepared.is_some() {
                ui.label(if can_install {
                    "Download verified. Preparing to restart…"
                } else {
                    "Download verified. Waiting until walking, calibration and games have stopped."
                });
            }
            if self.opted_in && ui.button("Cancel update").clicked() {
                self.cancel_update();
            }
            if let Status::Available(_, Some(asset)) = &self.status
                && self.target.is_some()
                && !self.update_busy()
            {
                let asset = asset.clone();
                if ui
                    .add_enabled(
                        can_install && self.result.is_none(),
                        eframe::egui::Button::new("Download and restart"),
                    )
                    .clicked()
                {
                    self.start_download(ctx, asset);
                }
            }
            if let Some(error) = &self.update_error {
                ui.label(error);
            }

            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(
                        self.result.is_none() && !self.update_busy(),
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
        self.maybe_install(can_install);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(tag: &str) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({"tag_name":tag,"draft":false,"prerelease":false}))
            .unwrap()
    }

    fn release_with_assets(assets: serde_json::Value) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({
            "tag_name": "v0.4.0",
            "draft": false,
            "prerelease": false,
            "assets": assets
        }))
        .unwrap()
    }

    fn matching_asset() -> serde_json::Value {
        serde_json::json!({
            "name": "KAT-Walk-0.4.0-x86_64.AppImage",
            "state": "uploaded",
            "size": 123456,
            "digest": format!("sha256:{}", "ab".repeat(32)),
            "browser_download_url": format!("{RELEASES}/download/v0.4.0/KAT-Walk-0.4.0-x86_64.AppImage")
        })
    }

    fn matching_checksum() -> serde_json::Value {
        let name = "KAT-Walk-0.4.0-x86_64.AppImage";
        serde_json::json!({
            "name": format!("{name}.sha256"),
            "state": "uploaded",
            "size": 67 + name.len(),
            "browser_download_url": format!("{RELEASES}/download/v0.4.0/{name}.sha256")
        })
    }

    #[test]
    fn only_exact_stable_release_asset_is_eligible_for_self_update() {
        let valid = matching_asset();
        let body = release_with_assets(
            serde_json::json!([{"name":"other.AppImage"}, valid, matching_checksum()]),
        );
        let Status::Available(tag, Some(asset)) = interpret(200, &body, "0.3.0").unwrap() else {
            panic!("Expected validated asset");
        };
        assert_eq!(tag, "v0.4.0");
        assert_eq!(
            asset.url,
            format!("{RELEASES}/download/v0.4.0/KAT-Walk-0.4.0-x86_64.AppImage")
        );
        assert_eq!(asset.size, 123456);
        assert_eq!(asset.digest, "ab".repeat(32));
        assert_eq!(
            interpret(200, &body, "0.4.0").unwrap(),
            Status::Current(tag)
        );
    }

    #[test]
    fn invalid_or_ambiguous_asset_metadata_leaves_only_manual_release_link() {
        use serde_json::json;
        for (field, value) in [
            ("name", json!("KAT-Walk-0.4.0-aarch64.AppImage")),
            ("state", json!("new")),
            ("size", json!(0)),
            ("size", json!(appimage::MAX_SIZE + 1)),
            ("size", json!("123456")),
            ("digest", json!(null)),
            ("digest", json!("sha256:bad")),
            ("digest", json!(format!("sha256:{}", "gg".repeat(32)))),
            ("digest", json!(format!("sha512:{}", "ab".repeat(32)))),
            (
                "browser_download_url",
                json!("https://example.org/KAT-Walk-0.4.0-x86_64.AppImage"),
            ),
            (
                "browser_download_url",
                json!(format!(
                    "{RELEASES}/download/v0.4.0/KAT-Walk-0.4.0-x86_64.AppImage?redirect=1"
                )),
            ),
        ] {
            let mut invalid = matching_asset();
            invalid[field] = value;
            let body = release_with_assets(json!([invalid, matching_checksum()]));
            assert_eq!(
                interpret(200, &body, "0.3.0").unwrap(),
                Status::Available("v0.4.0".into(), None),
                "{field}"
            );
        }
        for assets in [
            json!([matching_asset(), matching_asset(), matching_checksum()]),
            json!([matching_asset(), matching_checksum(), matching_checksum()]),
            json!([matching_asset()]),
            json!([]),
            json!(null),
        ] {
            let body = release_with_assets(assets);
            assert_eq!(
                interpret(200, &body, "0.3.0").unwrap(),
                Status::Available("v0.4.0".into(), None)
            );
        }
    }

    #[test]
    fn checksum_asset_requires_exact_name_url_state_and_size() {
        use serde_json::json;
        for (field, value) in [
            ("name", json!("SHA256SUMS")),
            ("state", json!("new")),
            ("size", json!(0)),
            (
                "browser_download_url",
                json!("https://example.org/checksum"),
            ),
        ] {
            let mut invalid = matching_checksum();
            invalid[field] = value;
            let body = release_with_assets(json!([matching_asset(), invalid]));
            assert_eq!(
                interpret(200, &body, "0.3.0").unwrap(),
                Status::Available("v0.4.0".into(), None),
                "{field}"
            );
        }
    }

    #[test]
    fn compares_numeric_versions_not_strings() {
        assert_eq!(
            interpret(200, &response("v0.10.0"), "0.3.0").unwrap(),
            Status::Available("v0.10.0".into(), None)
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
