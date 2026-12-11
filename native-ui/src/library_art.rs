use eframe::egui::{ColorImage, Context, TextureHandle, TextureOptions};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

#[derive(Default)]
pub struct LibraryArt {
    headers: HashMap<String, Option<TextureHandle>>,
}

impl LibraryArt {
    pub fn get(&mut self, ctx: &Context, appid: &str) -> Option<&TextureHandle> {
        self.headers
            .entry(appid.to_owned())
            .or_insert_with(|| {
                let home = PathBuf::from(std::env::var_os("HOME")?);

                for steam in [
                    ".local/share/Steam",
                    ".steam/steam",
                    ".var/app/com.valvesoftware.Steam/data/Steam",
                ] {
                    let cache = home.join(steam).join("appcache/librarycache").join(appid);

                    let Ok(entries) = fs::read_dir(cache) else {
                        continue;
                    };
                    for entry in entries.flatten() {
                        let path = entry.path().join("library_header.jpg");

                        if !path.is_file() {
                            continue;
                        }
                        let Ok(header_image) = image::open(path) else {
                            continue;
                        };

                        let thumbnail = header_image.thumbnail(480, 224).to_rgba8();
                        let pixels = ColorImage::from_rgba_unmultiplied(
                            [thumbnail.width() as usize, thumbnail.height() as usize],
                            &thumbnail,
                        );

                        return Some(ctx.load_texture(
                            format!("steam-header-{appid}"),
                            pixels,
                            TextureOptions::LINEAR,
                        ));
                    }
                }

                None
            })
            .as_ref()
    }
}
