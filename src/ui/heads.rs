//! Player-head avatars for accounts and bots: the player's face fetched by
//! **username** from an avatar service and drawn as a small square.
//!
//! The head is fetched from <https://mcheads.org> (their `/avatar/<name>/<size>`
//! API). If that host is unreachable the same request is tried against the
//! well-known mirrors mc-heads.net and minotar.net, so a head still shows. The
//! image is cached in memory and on disk (`<data>/heads/<name>.png`). Names
//! that aren't a valid Minecraft username, and failed lookups, fall back to a
//! neutral placeholder.

use std::{collections::HashMap, path::PathBuf, sync::Arc};

use eframe::egui::{
    self, Color32, ColorImage, CornerRadius, TextureHandle, TextureId, TextureOptions,
};
use parking_lot::Mutex;

use super::{icons, theme};

/// Avatar URL templates, tried in order. `{name}` is the username and `{size}`
/// the pixel size. mcheads.org is first (as asked for); the others are
/// fallbacks for when it's down. All return a flat 2D face PNG with the hat
/// layer composited on.
const AVATAR_TEMPLATES: &[&str] = &[
    "https://mcheads.org/avatar/{name}/{size}",
    "https://mc-heads.net/avatar/{name}/{size}",
    "https://minotar.net/helm/{name}/{size}.png",
];

/// Pixels requested from the service (the image is drawn smaller; a bigger
/// source keeps it crisp).
const FETCH_SIZE: u32 = 64;

enum Entry {
    Loading,
    Failed,
    Loaded(Arc<image::RgbaImage>),
}

#[derive(Default)]
struct Cache {
    /// Keyed by the lowercased username.
    faces: HashMap<String, Entry>,
    textures: HashMap<String, TextureHandle>,
}

static CACHE: Mutex<Option<Cache>> = Mutex::new(None);

/// A valid Minecraft username (so it's safe to put in a URL and a filename).
fn valid_name(name: &str) -> bool {
    let name = name.trim();
    (1..=16).contains(&name.len())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn decode(bytes: &[u8]) -> Option<image::RgbaImage> {
    let img = image::load_from_memory(bytes).ok()?.into_rgba8();
    // a square avatar, within sane bounds
    (img.width() >= 8 && img.width() == img.height() && img.width() <= 512).then_some(img)
}

async fn fetch(http: &reqwest::Client, name: &str) -> Option<image::RgbaImage> {
    for template in AVATAR_TEMPLATES {
        let url = template
            .replace("{name}", name)
            .replace("{size}", &FETCH_SIZE.to_string());
        let bytes = match http.get(&url).send().await {
            Ok(res) => match res.error_for_status() {
                Ok(res) => res.bytes().await.ok(),
                Err(_) => None,
            },
            Err(_) => None,
        };
        if let Some(bytes) = bytes
            && let Some(img) = decode(&bytes)
        {
            return Some(img);
        }
    }
    None
}

fn start_load(name: String, dir: PathBuf) {
    // the username, lowercased, is the cache key and file name
    let key = name.to_lowercase();
    crate::runtime::spawn(async move {
        let result = async {
            let file = dir.join(format!("{key}.png"));
            if let Ok(bytes) = std::fs::read(&file)
                && let Some(img) = decode(&bytes)
            {
                return Some(img);
            }
            let http = crate::auth::microsoft::http_client(None).ok()?;
            let img = fetch(&http, &name).await?;
            let _ = std::fs::create_dir_all(&dir);
            let _ = img.save(&file);
            Some(img)
        }
        .await;
        let mut cache = CACHE.lock();
        let cache = cache.get_or_insert_with(Cache::default);
        cache.faces.insert(
            key,
            match result {
                Some(img) => Entry::Loaded(Arc::new(img)),
                None => Entry::Failed,
            },
        );
    });
}

/// The face texture for a username, if it's downloaded. Starts a background
/// download the first time and returns `None` until it's ready (or if it
/// failed).
fn face_texture(ctx: &egui::Context, data_dir: &std::path::Path, name: &str) -> Option<TextureId> {
    let key = name.to_lowercase();
    let mut guard = CACHE.lock();
    let cache = guard.get_or_insert_with(Cache::default);
    if let Some(t) = cache.textures.get(&key) {
        return Some(t.id());
    }
    match cache.faces.get(&key) {
        None => {
            cache.faces.insert(key.clone(), Entry::Loading);
            drop(guard);
            start_load(name.to_owned(), data_dir.join("heads"));
            None
        }
        Some(Entry::Loaded(img)) => {
            let tex = ctx.load_texture(
                format!("head/{key}"),
                ColorImage::from_rgba_unmultiplied(
                    [img.width() as usize, img.height() as usize],
                    img.as_raw(),
                ),
                TextureOptions::NEAREST,
            );
            let id = tex.id();
            cache.textures.insert(key, tex);
            Some(id)
        }
        Some(Entry::Loading | Entry::Failed) => None,
    }
}

/// Paint a player-head avatar for `name` into `rect`. Shows the real face once
/// it has loaded; until then (and for names that aren't a valid username) a
/// neutral placeholder with a user glyph is drawn.
pub fn paint(
    ctx: &egui::Context,
    painter: &egui::Painter,
    data_dir: &std::path::Path,
    name: &str,
    rect: egui::Rect,
) {
    let rounding = CornerRadius::same((rect.width() * 0.18) as u8);
    let texture = valid_name(name).then(|| face_texture(ctx, data_dir, name)).flatten();
    match texture {
        Some(id) => {
            painter.rect_filled(rect, rounding, Color32::BLACK);
            let mut mesh = egui::Mesh::with_texture(id);
            mesh.add_rect_with_uv(
                rect,
                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
            painter.add(mesh);
        }
        None => {
            painter.rect_filled(rect, rounding, theme::bg2());
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                icons::USER,
                egui::FontId::proportional(rect.height() * 0.6),
                theme::text_dim(),
            );
        }
    }
}

/// Draw a player-head avatar of `size` pixels as an inline widget.
pub fn avatar(ui: &mut egui::Ui, data_dir: &std::path::Path, name: &str, size: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let painter = ui.painter().clone();
    paint(ui.ctx(), &painter, data_dir, name, rect);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usernames_are_validated() {
        assert!(valid_name("Notch"));
        assert!(valid_name("Bot_01"));
        assert!(valid_name("a"));
        assert!(!valid_name(""));
        assert!(!valid_name("this_name_is_too_long"));
        // anything that could break a URL or a path is rejected
        assert!(!valid_name("a/b"));
        assert!(!valid_name("../etc"));
        assert!(!valid_name("na me"));
        assert!(!valid_name("bad!"));
    }

    #[test]
    fn templates_build_real_urls() {
        for t in AVATAR_TEMPLATES {
            let url = t.replace("{name}", "Notch").replace("{size}", "64");
            assert!(url.starts_with("https://"));
            assert!(url.contains("Notch") && url.contains("64"));
            assert!(url::Url::parse(&url).is_ok());
        }
        assert!(AVATAR_TEMPLATES[0].contains("mcheads.org"));
    }
}
