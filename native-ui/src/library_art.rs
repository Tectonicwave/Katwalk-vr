//! Local Steam cache only. Decode visible covers off the input/render thread.
use eframe::egui::{ColorImage, Context, TextureHandle, TextureOptions};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::mpsc,
};

type Key = (String, bool);
struct Loader {
    requests: mpsc::Sender<Key>,
    results: mpsc::Receiver<(Key, Option<ColorImage>)>,
}

#[derive(Default)]
pub struct LibraryArt {
    textures: HashMap<Key, Option<TextureHandle>>,
    loader: Option<Loader>,
    visible: std::collections::HashSet<Key>,
}

impl Loader {
    fn start(ctx: Context) -> Option<Self> {
        let (requests, rx) = mpsc::channel::<Key>();
        let (tx, results) = mpsc::sync_channel(2);
        std::thread::Builder::new()
            .name("steam-art".into())
            .spawn(move || {
                for key in rx {
                    let image = load(&key.0, key.1);
                    if tx.send((key, image)).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            })
            .ok()?;
        Some(Self { requests, results })
    }
}

impl LibraryArt {
    // Retain GPU storage only for covers shown in the last frame.
    pub fn finish_frame(&mut self) {
        self.textures.retain(|key, _| self.visible.contains(key));
        self.visible.clear();
    }

    pub fn get(&mut self, ctx: &Context, appid: &str, portrait: bool) -> Option<&TextureHandle> {
        if self.loader.is_none() {
            self.loader = Loader::start(ctx.clone());
        }
        let loader = self.loader.as_ref()?;
        while let Ok((key, image)) = loader.results.try_recv() {
            if !self.textures.contains_key(&key) {
                continue;
            }
            let texture = image.map(|img| {
                ctx.load_texture(
                    format!("steam-{}-{}", key.0, key.1),
                    img,
                    TextureOptions::LINEAR,
                )
            });
            self.textures.insert(key, texture);
        }
        let key = (appid.to_owned(), portrait);
        self.visible.insert(key.clone());
        self.textures
            .entry(key.clone())
            .or_insert_with(|| {
                let _ = loader.requests.send(key);
                None
            })
            .as_ref()
    }
}

fn load(appid: &str, portrait: bool) -> Option<ColorImage> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    for steam in [
        ".local/share/Steam",
        ".steam/steam",
        ".var/app/com.valvesoftware.Steam/data/Steam",
    ] {
        let cache = home.join(steam).join("appcache/librarycache").join(appid);
        if let Some(img) = read_cover(&cache, portrait) {
            return Some(img);
        }
    }
    None
}

fn read_cover(cache: &Path, portrait: bool) -> Option<ColorImage> {
    let mut dirs = vec![cache.to_path_buf()];
    dirs.extend(
        fs::read_dir(cache)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir()),
    );
    let names = if portrait {
        [
            "library_capsule.jpg",
            "library_600x900.jpg",
            "library_header.jpg",
            "header.jpg",
        ]
    } else {
        [
            "library_header.jpg",
            "header.jpg",
            "library_capsule.jpg",
            "library_600x900.jpg",
        ]
    };
    for name in names {
        for dir in &dirs {
            let path = dir.join(name);
            if !path.is_file() {
                continue;
            }
            if let Ok(image) = image::open(path) {
                let img = image.thumbnail(480, 660).to_rgba8();
                return Some(ColorImage::from_rgba_unmultiplied(
                    [img.width() as usize, img.height() as usize],
                    &img,
                ));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn both_steam_cache_layouts_and_aspect_preferences() {
        let path = std::env::temp_dir().join(format!("katwalk-cover-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        fs::create_dir(path.join("hash")).unwrap();
        image::RgbImage::new(46, 21)
            .save(path.join("header.jpg"))
            .unwrap();
        assert!(read_cover(&path, true).is_some());
        image::RgbImage::new(20, 30)
            .save(path.join("hash/library_capsule.jpg"))
            .unwrap();
        let cover = read_cover(&path, true).unwrap();
        let banner = read_cover(&path, false).unwrap();
        assert!(cover.width() < cover.height() && banner.width() > banner.height());
        fs::remove_dir_all(path).unwrap();
    }
}
