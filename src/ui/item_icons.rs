//! egui textures for item icons and GUI sprites, created on first use from
//! the loaded Minecraft assets.

use std::collections::HashMap;

use eframe::egui::{self, ColorImage, TextureHandle, TextureId, TextureOptions};
use parking_lot::Mutex;

#[derive(Default)]
struct Cache {
    generation: u64,
    icons: HashMap<String, Option<TextureHandle>>,
    sprites: HashMap<String, Option<(TextureHandle, [usize; 2])>>,
}

static CACHE: Mutex<Option<Cache>> = Mutex::new(None);

fn to_color_image(img: &image::RgbaImage) -> ColorImage {
    ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw())
}

fn with_cache<R>(f: impl FnOnce(&mut Cache, &crate::view::LoadedAssets) -> R) -> Option<R> {
    let assets = crate::view::assets().ready()?;
    let mut guard = CACHE.lock();
    let cache = guard.get_or_insert_with(Cache::default);
    if cache.generation != assets.generation {
        *cache = Cache {
            generation: assets.generation,
            ..Default::default()
        };
    }
    Some(f(cache, &assets))
}

/// The icon for an item id, if textures are loaded.
pub fn icon(ctx: &egui::Context, id: &str) -> Option<TextureId> {
    let id = id.strip_prefix("minecraft:").unwrap_or(id);
    with_cache(|cache, assets| {
        cache
            .icons
            .entry(id.to_owned())
            .or_insert_with(|| {
                assets.icons.get(id).map(|img| {
                    ctx.load_texture(
                        format!("item/{id}"),
                        to_color_image(img),
                        TextureOptions::NEAREST,
                    )
                })
            })
            .as_ref()
            .map(|t| t.id())
    })
    .flatten()
}

/// A GUI sprite ("gui/sprites/hud/heart/full") and its pixel size.
pub fn sprite(ctx: &egui::Context, name: &str) -> Option<(TextureId, [usize; 2])> {
    with_cache(|cache, assets| {
        cache
            .sprites
            .entry(name.to_owned())
            .or_insert_with(|| {
                assets.sprites.get(name).map(|img| {
                    (
                        ctx.load_texture(
                            format!("sprite/{name}"),
                            to_color_image(img),
                            TextureOptions::NEAREST,
                        ),
                        [img.width() as usize, img.height() as usize],
                    )
                })
            })
            .as_ref()
            .map(|(t, size)| (t.id(), *size))
    })
    .flatten()
}
