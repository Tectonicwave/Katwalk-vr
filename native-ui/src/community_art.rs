//! Read-only, lazy community tile artwork from validated vendor and Steam hosts.
use image::{ImageFormat, ImageReader, Limits};
use std::{
    collections::{HashMap, HashSet},
    io::{Cursor, Read},
    net::{IpAddr, Ipv4Addr, ToSocketAddrs},
    process::{Command, Stdio},
    sync::{Arc, mpsc},
    thread,
};

const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_DIMENSION: u32 = 2048;
const TILE_DIMENSION: u32 = 512;
const MAX_ACTIVE: usize = 3;
const MAX_CACHE: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ArtUrl(String);

impl ArtUrl {
    /// Accept only the exact public hosts and image path families seen in the
    /// catalogue. No arbitrary host, port, credentials, fragments or escapes.
    pub fn parse(value: &str) -> Option<Self> {
        if value.len() > 1024 || !value.is_ascii() {
            return None;
        }
        let (legacy, rest) = if let Some(rest) = value.strip_prefix("https://") {
            (false, rest)
        } else {
            (true, value.strip_prefix("http://")?)
        };
        let (host, tail) = rest.split_once('/')?;
        let (path, query) = match tail.split_once('?') {
            Some((path, query)) => (path, Some(query)),
            None => (tail, None),
        };
        if path.split('/').any(|part| {
            part.is_empty()
                || part == "."
                || part == ".."
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        }) {
            return None;
        }
        let lower = path.to_ascii_lowercase();
        if ![".jpg", ".jpeg", ".png"]
            .iter()
            .any(|ext| lower.ends_with(ext))
        {
            return None;
        }
        let steam_header = path
            .strip_prefix("steam/apps/")
            .and_then(|path| path.split_once('/'))
            .is_some_and(|(id, filename)| {
                !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) && filename == "header.jpg"
            });
        let accepted = match host {
            "steamcdn-a.akamaihd.net" => steam_header && query.is_none(),
            "cdn.cloudflare.steamstatic.com" => !legacy && steam_header,
            "shared.fastly.steamstatic.com" | "shared.akamai.steamstatic.com" => {
                !legacy && path.starts_with("store_item_assets/steam/apps/")
            }
            "download.katvr.com" => {
                !legacy
                    && query.is_none()
                    && [
                        "IOBusiness/gameIcon/",
                        "Gateway/uploadGameIcon/",
                        "Gateway/OculusGameIcon/",
                        "Gateway/QuestGameIcon/",
                    ]
                    .iter()
                    .any(|prefix| path.starts_with(prefix))
            }
            _ => false,
        };
        if !accepted {
            return None;
        }
        // Permit only a numeric Steam cache-buster, never arbitrary query data.
        if query.is_some_and(|q| {
            !q.strip_prefix("t=").is_some_and(|value| {
                !value.is_empty() && value.len() <= 20 && value.bytes().all(|b| b.is_ascii_digit())
            })
        }) {
            return None;
        }
        Some(Self(format!("https://{rest}")))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn host(&self) -> &str {
        // Safe by construction: parse always checks the prefix and slash.
        self.0["https://".len()..].split('/').next().unwrap()
    }
}

#[derive(Clone, Debug)]
pub struct ArtImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Debug)]
pub enum ArtState {
    Pending,
    Ready(Arc<ArtImage>),
    Unavailable,
}

type Load = dyn Fn(&ArtUrl) -> Option<ArtImage> + Send + Sync;
type Completion = (ArtUrl, Option<ArtImage>);

struct Cached {
    image: Arc<ArtImage>,
    used: u64,
}

/// An in-memory LRU with at most three active fetches and no eager queue.
/// The UI calls request only for visible tiles and polls completions on redraw.
pub struct CommunityArt {
    cache: HashMap<ArtUrl, Cached>,
    // Keep failures separate from the image LRU: eviction of successful
    // thumbnails must not silently authorize another failed download.
    failed: HashSet<ArtUrl>,
    active: HashSet<ArtUrl>,
    tx: mpsc::Sender<Completion>,
    rx: mpsc::Receiver<Completion>,
    clock: u64,
    loader: Arc<Load>,
}

impl Default for CommunityArt {
    fn default() -> Self {
        Self::new()
    }
}

impl CommunityArt {
    pub fn new() -> Self {
        Self::with_loader(Arc::new(load))
    }

    fn with_loader(loader: Arc<Load>) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            cache: HashMap::new(),
            failed: HashSet::new(),
            active: HashSet::new(),
            tx,
            rx,
            clock: 0,
            loader,
        }
    }

    /// Returns true if a fetch finished. Call before requesting visible tiles.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok((url, image)) = self.rx.try_recv() {
            self.active.remove(&url);
            self.insert(url, image);
            changed = true;
        }
        changed
    }

    pub fn has_pending(&self) -> bool {
        !self.active.is_empty()
    }

    /// Keep failure markers only for the current catalogue, across filters.
    pub fn retain_catalogue<'a>(&mut self, urls: impl IntoIterator<Item = &'a ArtUrl>) {
        if !self.failed.is_empty() {
            let catalogue: HashSet<_> = urls.into_iter().collect();
            self.failed.retain(|url| catalogue.contains(url));
        }
    }

    /// Whether at least one of these entries has a completed failed request.
    pub fn has_failures<'a>(&self, urls: impl IntoIterator<Item = &'a ArtUrl>) -> bool {
        urls.into_iter().any(|url| self.failed.contains(url))
    }

    /// Explicitly allow retry of matching failures only. Never starts a fetch;
    /// the ordinary visible-tile request path still enforces concurrency limits.
    pub fn retry_failed<'a>(&mut self, urls: impl IntoIterator<Item = &'a ArtUrl>) {
        for url in urls {
            self.failed.remove(url);
        }
    }

    /// Non-blocking. If all slots are occupied, return Pending without queuing;
    /// the next visible-frame request may start it. Failures are cached too.
    pub fn request(&mut self, url: &ArtUrl) -> ArtState {
        self.clock = self.clock.wrapping_add(1);
        if let Some(cached) = self.cache.get_mut(url) {
            cached.used = self.clock;
            return ArtState::Ready(Arc::clone(&cached.image));
        }
        if self.failed.contains(url) {
            return ArtState::Unavailable;
        }
        if self.active.contains(url) || self.active.len() >= MAX_ACTIVE {
            return ArtState::Pending;
        }
        let tx = self.tx.clone();
        let loader = Arc::clone(&self.loader);
        let owned = url.clone();
        if thread::Builder::new()
            .name("community-art".into())
            .spawn(move || {
                let image =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| loader(&owned)))
                        .ok()
                        .flatten();
                let _ = tx.send((owned, image));
            })
            .is_err()
        {
            self.insert(url.clone(), None);
            return ArtState::Unavailable;
        }
        self.active.insert(url.clone());
        ArtState::Pending
    }

    fn insert(&mut self, url: ArtUrl, image: Option<ArtImage>) {
        let Some(image) = image else {
            self.failed.insert(url);
            return;
        };
        self.clock = self.clock.wrapping_add(1);
        if self.cache.len() >= MAX_CACHE
            && let Some(old) = self
                .cache
                .iter()
                .min_by_key(|(_, item)| item.used)
                .map(|(url, _)| url.clone())
        {
            self.cache.remove(&old);
        }
        self.cache.insert(
            url,
            Cached {
                image: Arc::new(image),
                used: self.clock,
            },
        );
    }
}

// Pin one public IPv4 address to the curl connection. The hostname remains
// in the URL for normal TLS hostname verification. No proxy or redirect can
// change the destination; private, special-use and mapped addresses are refused.
fn public_ipv4(address: Ipv4Addr) -> bool {
    let [a, b, c, _] = address.octets();
    !matches!(a, 0 | 10 | 127 | 224..=255)
        && !(a == 100 && (64..=127).contains(&b))
        && !(a == 169 && b == 254)
        && !(a == 172 && (16..=31).contains(&b))
        && !(a == 192 && (b == 168 || b == 0 || (b == 88 && c == 99)))
        && !(a == 198 && ((18..=19).contains(&b) || (b == 51 && c == 100)))
        && !(a == 203 && b == 0 && c == 113)
}

fn resolve(url: &ArtUrl) -> Option<Ipv4Addr> {
    (url.host(), 443)
        .to_socket_addrs()
        .ok()?
        .find_map(|address| match address.ip() {
            IpAddr::V4(ip) if public_ipv4(ip) => Some(ip),
            _ => None,
        })
}

fn download(url: &ArtUrl) -> Option<Vec<u8>> {
    let address = resolve(url)?;
    let pinned = format!("{}:443:{address}", url.host());
    let mut child = Command::new("curl")
        .args([
            "-q",
            "--silent",
            "--fail",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-redirs",
            "0",
            "--noproxy",
            "*",
            "--connect-timeout",
            "8",
            "--max-time",
            "20",
            "--max-filesize",
            "4194304",
            "--request",
            "GET",
            "--resolve",
            &pinned,
            "--write-out",
            "\n%{http_code}",
            "--url",
            url.as_str(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()
        .map(|out| out.take((MAX_BYTES + 5) as u64).read_to_end(&mut bytes));
    if !matches!(read, Some(Ok(_))) || bytes.len() > MAX_BYTES + 4 {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    }
    if !child.wait().ok()?.success() || !bytes.ends_with(b"\n200") {
        return None;
    }
    bytes.truncate(bytes.len() - 4);
    Some(bytes)
}

fn decode(bytes: &[u8]) -> Option<ArtImage> {
    if bytes.is_empty() || bytes.len() > MAX_BYTES {
        return None;
    }
    let format = image::guess_format(bytes).ok()?;
    if !matches!(format, ImageFormat::Jpeg | ImageFormat::Png) {
        return None;
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader.decode().ok()?;
    if decoded.width() == 0
        || decoded.height() == 0
        || decoded.width() > MAX_DIMENSION
        || decoded.height() > MAX_DIMENSION
    {
        return None;
    }
    let tile = if decoded.width() > TILE_DIMENSION || decoded.height() > TILE_DIMENSION {
        decoded.thumbnail(TILE_DIMENSION, TILE_DIMENSION)
    } else {
        decoded
    }
    .into_rgba8();
    Some(ArtImage {
        width: tile.width(),
        height: tile.height(),
        rgba: tile.into_raw(),
    })
}

fn load(url: &ArtUrl) -> Option<ArtImage> {
    decode(&download(url)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, RgbaImage};
    use std::{
        sync::atomic::{AtomicUsize, Ordering},
        time::{Duration, Instant},
    };

    fn steam(id: usize) -> ArtUrl {
        ArtUrl::parse(&format!(
            "https://steamcdn-a.akamaihd.net/steam/apps/{id}/header.jpg"
        ))
        .unwrap()
    }

    #[test]
    fn exact_url_policy() {
        for value in [
            "https://download.katvr.com/IOBusiness/gameIcon/foo.png",
            "https://download.katvr.com/Gateway/QuestGameIcon/foo.jpg",
            "https://shared.fastly.steamstatic.com/store_item_assets/steam/apps/123/header.jpg?t=123",
            "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/123/hash/header.jpg?t=123",
            "https://cdn.cloudflare.steamstatic.com/steam/apps/123/header.jpg?t=123",
        ] {
            assert!(ArtUrl::parse(value).is_some(), "{value}");
        }
        let upgraded =
            ArtUrl::parse("http://steamcdn-a.akamaihd.net/steam/apps/123/header.jpg").unwrap();
        assert_eq!(
            upgraded.as_str(),
            "https://steamcdn-a.akamaihd.net/steam/apps/123/header.jpg"
        );
        for value in [
            "http://download.katvr.com/IOBusiness/gameIcon/foo.png",
            "https://download.katvr.com.evil.example/IOBusiness/gameIcon/foo.png",
            "https://download.katvr.com@127.0.0.1/IOBusiness/gameIcon/foo.png",
            "https://download.katvr.com:443/IOBusiness/gameIcon/foo.png",
            "https://download.katvr.com/Gateway/QuestGameIcon/../foo.jpg",
            "https://download.katvr.com/Gateway/QuestGameIcon/%2e%2e/foo.jpg",
            "https://download.katvr.com/Gateway/QuestGameIcon/foo.jpg?token=x",
            "https://download.katvr.com/api/file.jpg",
            "https://steamcdn-a.akamaihd.net/steam/apps/123/header.jpg#fragment",
            "https://cdn.cloudflare.steamstatic.com/steam/apps/123/header.jpg?token=x",
            "https://127.0.0.1/a.jpg",
            "file:///tmp/a.jpg",
        ] {
            assert!(ArtUrl::parse(value).is_none(), "{value}");
        }
    }

    #[test]
    fn private_and_reserved_addresses_are_refused() {
        for ip in [
            "0.0.0.0",
            "10.0.0.1",
            "127.0.0.1",
            "100.64.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "192.168.1.1",
            "192.0.2.1",
            "198.18.0.1",
            "198.51.100.1",
            "203.0.113.1",
            "224.0.0.1",
            "255.255.255.255",
        ] {
            assert!(!public_ipv4(ip.parse().unwrap()), "{ip}");
        }
        assert!(public_ipv4("23.46.179.114".parse().unwrap()));
    }

    #[test]
    fn decode_png_and_jpeg_resize_and_reject() {
        for format in [ImageFormat::Png, ImageFormat::Jpeg] {
            let image = DynamicImage::ImageRgba8(RgbaImage::new(1024, 512));
            let mut encoded = Cursor::new(Vec::new());
            image.write_to(&mut encoded, format).unwrap();
            let result = decode(encoded.get_ref()).unwrap();
            assert_eq!(
                (result.width, result.height, result.rgba.len()),
                (512, 256, 512 * 256 * 4)
            );
        }
        let oversized = DynamicImage::ImageRgba8(RgbaImage::new(MAX_DIMENSION + 1, 1));
        let mut encoded = Cursor::new(Vec::new());
        oversized.write_to(&mut encoded, ImageFormat::Png).unwrap();
        assert!(decode(encoded.get_ref()).is_none());
        assert!(decode(b"<html>not art</html>").is_none());
        assert!(decode(&vec![0; MAX_BYTES + 1]).is_none());
    }

    #[test]
    fn bounded_lazy_requests_and_cache() {
        let calls = Arc::new(AtomicUsize::new(0));
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let release = Arc::new(std::sync::Mutex::new(release_rx));
        let loader_calls = Arc::clone(&calls);
        let mut art = CommunityArt::with_loader(Arc::new(move |_| {
            loader_calls.fetch_add(1, Ordering::SeqCst);
            release.lock().unwrap().recv().unwrap();
            Some(ArtImage {
                width: 1,
                height: 1,
                rgba: vec![0; 4],
            })
        }));
        assert!(!art.has_pending());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        for id in 1..=10 {
            assert!(matches!(art.request(&steam(id)), ArtState::Pending));
        }
        assert_eq!(art.active.len(), MAX_ACTIVE);
        assert!(matches!(art.request(&steam(1)), ArtState::Pending));
        for _ in 0..MAX_ACTIVE {
            release_tx.send(()).unwrap();
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while art.has_pending() {
            art.poll();
            assert!(Instant::now() < deadline);
            thread::yield_now();
        }
        assert_eq!(calls.load(Ordering::SeqCst), MAX_ACTIVE);
        assert!(matches!(art.request(&steam(1)), ArtState::Ready(_)));
        assert_eq!(calls.load(Ordering::SeqCst), MAX_ACTIVE);
        for id in 4..100 {
            art.insert(
                steam(id),
                Some(ArtImage {
                    width: 1,
                    height: 1,
                    rgba: vec![0; 4],
                }),
            );
        }
        assert_eq!(art.cache.len(), MAX_CACHE);
        assert!(matches!(art.request(&steam(99)), ArtState::Ready(_)));
    }

    #[test]
    fn explicit_retry_is_scoped_lazy_and_preserves_successes() {
        let good = steam(1);
        let retry = steam(2);
        let unrelated = steam(3);
        let unseen = steam(4);
        let attempts = Arc::new(std::sync::Mutex::new(HashMap::<ArtUrl, usize>::new()));
        let loader_attempts = Arc::clone(&attempts);
        let good_url = good.clone();
        let retry_url = retry.clone();
        let mut art = CommunityArt::with_loader(Arc::new(move |url| {
            let mut attempts = loader_attempts.lock().unwrap();
            let count = attempts.entry(url.clone()).or_default();
            *count += 1;
            (url == &good_url || (url == &retry_url && *count == 2)).then(|| ArtImage {
                width: 1,
                height: 1,
                rgba: vec![0; 4],
            })
        }));
        let drain = |art: &mut CommunityArt| {
            let deadline = Instant::now() + Duration::from_secs(2);
            while art.has_pending() {
                art.poll();
                assert!(Instant::now() < deadline);
                thread::yield_now();
            }
        };
        assert!(!art.has_failures([&good, &retry, &unrelated, &unseen]));
        for url in [&good, &retry, &unrelated] {
            assert!(matches!(art.request(url), ArtState::Pending));
        }
        drain(&mut art);
        let ArtState::Ready(original) = art.request(&good) else {
            panic!("successful thumbnail missing");
        };
        for _ in 0..10 {
            assert!(matches!(art.request(&retry), ArtState::Unavailable));
        }
        assert!(art.has_failures([&retry]));
        assert!(!art.has_failures([&good, &unseen]));
        art.retry_failed([&good, &retry, &retry, &unseen]);
        assert!(!art.has_pending());
        assert!(!art.has_failures([&good, &retry, &unseen]));
        assert!(art.has_failures([&unrelated]));
        assert_eq!(attempts.lock().unwrap().get(&retry), Some(&1));
        assert!(matches!(art.request(&unrelated), ArtState::Unavailable));
        assert!(matches!(art.request(&retry), ArtState::Pending));
        drain(&mut art);
        assert!(matches!(art.request(&retry), ArtState::Ready(_)));
        let ArtState::Ready(retained) = art.request(&good) else {
            panic!("retry removed successful thumbnail");
        };
        assert!(Arc::ptr_eq(&original, &retained));
        let counts = attempts.lock().unwrap();
        assert_eq!(counts.get(&good), Some(&1));
        assert_eq!(counts.get(&retry), Some(&2));
        assert_eq!(counts.get(&unrelated), Some(&1));
        assert!(!counts.contains_key(&unseen));
    }

    #[test]
    fn failures_survive_image_eviction_until_explicit_retry_or_catalogue_removal() {
        let mut art = CommunityArt::with_loader(Arc::new(|_| panic!("unexpected fetch")));
        let failed = steam(1);
        art.insert(failed.clone(), None);
        for id in 2..=MAX_CACHE + 10 {
            art.insert(
                steam(id),
                Some(ArtImage {
                    width: 1,
                    height: 1,
                    rgba: vec![0; 4],
                }),
            );
        }
        assert!(matches!(art.request(&failed), ArtState::Unavailable));
        assert_eq!(art.cache.len(), MAX_CACHE);
        assert!(!art.has_pending());
        art.retain_catalogue([&failed, &steam(2)]);
        assert!(art.has_failures([&failed]));
        art.retain_catalogue([&steam(2)]);
        assert!(!art.has_failures([&failed]));
    }
}
