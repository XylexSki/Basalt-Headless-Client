//! Player skins for the player list's faces. A skin is downloaded once from
//! the game's texture server (like the game does) and kept in the data
//! folder's `skins` cache.

use std::{collections::HashMap, path::PathBuf, sync::Arc};

use eframe::egui::{self, ColorImage, TextureHandle, TextureId, TextureOptions};
use parking_lot::Mutex;

enum Entry {
    Loading,
    Failed,
    Loaded(Arc<image::RgbaImage>),
}

#[derive(Default)]
struct Cache {
    skins: HashMap<String, Entry>,
    textures: HashMap<String, TextureHandle>,
}

static CACHE: Mutex<Option<Cache>> = Mutex::new(None);

/// `https://textures.minecraft.net/texture/<hash>` → `<hash>`
fn file_name(url: &str) -> Option<String> {
    let hash = url.rsplit('/').next()?;
    (!hash.is_empty() && hash.chars().all(|c| c.is_ascii_hexdigit())).then(|| format!("{hash}.png"))
}

fn decode(bytes: &[u8]) -> Option<image::RgbaImage> {
    let img = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .ok()?
        .into_rgba8();
    // 64×64 or the old 64×32
    (img.width() == 64 && (img.height() == 64 || img.height() == 32)).then_some(img)
}

fn start_download(url: String, dir: PathBuf) {
    crate::runtime::spawn(async move {
        let file = file_name(&url).map(|f| dir.join(f));
        let result = async {
            if let Some(path) = &file
                && let Ok(bytes) = std::fs::read(path)
                && let Some(img) = decode(&bytes)
            {
                return Some(img);
            }
            let http = crate::auth::microsoft::http_client(None).ok()?;
            let bytes = http
                .get(&url)
                .send()
                .await
                .ok()?
                .error_for_status()
                .ok()?
                .bytes()
                .await
                .ok()?;
            let img = decode(&bytes)?;
            if let Some(path) = &file {
                let _ = std::fs::create_dir_all(&dir);
                let _ = std::fs::write(path, &bytes);
            }
            Some(img)
        }
        .await;
        let mut cache = CACHE.lock();
        let cache = cache.get_or_insert_with(Cache::default);
        cache.skins.insert(
            url,
            match result {
                Some(img) => Entry::Loaded(Arc::new(img)),
                None => Entry::Failed,
            },
        );
    });
}

/// Only the game's texture servers (like the game's own allow list), so a
/// server can't make Basalt fetch other addresses.
fn allowed(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split('/').next().unwrap_or_default();
    host == "textures.minecraft.net"
        || host.ends_with(".minecraft.net")
        || host.ends_with(".mojang.com")
}

/// A player's skin texture and its size, once it's downloaded. `None` while
/// it loads or if there's none (draw the default skin then).
pub fn skin(
    ctx: &egui::Context,
    data_dir: &std::path::Path,
    url: &str,
) -> Option<(TextureId, [usize; 2])> {
    if !allowed(url) {
        return None;
    }
    let mut guard = CACHE.lock();
    let cache = guard.get_or_insert_with(Cache::default);
    if let Some(t) = cache.textures.get(url) {
        return Some((t.id(), t.size()));
    }
    match cache.skins.get(url) {
        None => {
            cache.skins.insert(url.to_owned(), Entry::Loading);
            drop(guard);
            start_download(url.to_owned(), data_dir.join("skins"));
            None
        }
        Some(Entry::Loaded(img)) => {
            let tex = ctx.load_texture(
                format!("skin/{url}"),
                ColorImage::from_rgba_unmultiplied(
                    [img.width() as usize, img.height() as usize],
                    img.as_raw(),
                ),
                TextureOptions::NEAREST,
            );
            let out = (tex.id(), tex.size());
            cache.textures.insert(url.to_owned(), tex);
            Some(out)
        }
        Some(Entry::Loading | Entry::Failed) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_file_names() {
        assert_eq!(
            file_name("https://textures.minecraft.net/texture/1a4af718455d4aab528e7a61f86fa25e6a369d1768dcb13f7df319a713eb810b")
                .as_deref(),
            Some("1a4af718455d4aab528e7a61f86fa25e6a369d1768dcb13f7df319a713eb810b.png")
        );
        assert_eq!(file_name("https://evil.example/../../x"), None);
        assert!(allowed("https://textures.minecraft.net/texture/abc"));
        assert!(!allowed("https://example.com/texture/abc"));
        assert!(!allowed("https://textures.minecraft.net.evil.com/abc"));
    }
}
