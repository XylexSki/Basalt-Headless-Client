//! Finding, downloading and reading Minecraft's client jar for textures and
//! block models.
//!
//! Basalt doesn't ship Mojang's assets. The 3D view reads them from a
//! Minecraft installation on this computer, or downloads the official client
//! jar from Mojang's servers (the same file launchers download) into the
//! data folder.

use std::{
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use anyhow::{Context, bail};
use serde_json::Value;

/// The game version whose assets we want.
pub const TARGET_VERSION: &str = crate::MC_VERSION;

/// Raw assets read from a client jar.
pub struct ResourcePack {
    /// Where they came from (shown in the UI).
    pub source: PathBuf,
    /// The jar's game version (from version.json).
    pub version: String,
    /// "stone" → blockstates/stone.json
    pub blockstates: HashMap<String, Value>,
    /// "block/stone", "item/apple" → models/…json
    pub models: HashMap<String, Value>,
    /// "apple" → items/apple.json (1.21.4+ item model definitions)
    pub items: HashMap<String, Value>,
    /// "block/stone", "item/apple", "gui/sprites/hud/heart/full" → PNG bytes
    pub textures: HashMap<String, Vec<u8>>,
    /// "include/default" → font/include/default.json
    pub fonts: HashMap<String, Value>,
}

impl ResourcePack {
    /// Read the parts of a client jar the viewer needs.
    pub fn load(path: &Path) -> anyhow::Result<ResourcePack> {
        let file =
            std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
        let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file))
            .with_context(|| format!("{} isn't a valid jar", path.display()))?;
        let mut pack = ResourcePack {
            source: path.to_owned(),
            version: String::new(),
            blockstates: HashMap::new(),
            models: HashMap::new(),
            items: HashMap::new(),
            textures: HashMap::new(),
            fonts: HashMap::new(),
        };
        const P: &str = "assets/minecraft/";
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i)?;
            if !entry.is_file() {
                continue;
            }
            let name = entry.name().to_owned();
            if name == "version.json" {
                let mut s = String::new();
                entry.read_to_string(&mut s)?;
                if let Ok(v) = serde_json::from_str::<Value>(&s) {
                    pack.version = v["id"].as_str().unwrap_or_default().to_owned();
                }
                continue;
            }
            let Some(rest) = name.strip_prefix(P) else {
                continue;
            };
            let wanted_texture = rest.starts_with("textures/block/")
                || rest.starts_with("textures/item/")
                || rest.starts_with("textures/gui/sprites/hud/")
                || rest.starts_with("textures/gui/sprites/container/")
                || rest.starts_with("textures/gui/container/")
                || rest.starts_with("textures/entity/chest/")
                || rest.starts_with("textures/entity/shulker/")
                || rest.starts_with("textures/entity/bed/")
                || rest.starts_with("textures/entity/signs/")
                || rest.starts_with("textures/entity/player/wide/")
                || rest.starts_with("textures/entity/player/slim/")
                || rest.starts_with("textures/entity/zombie/")
                || rest.starts_with("textures/entity/skeleton/")
                || rest.starts_with("textures/environment/")
                || rest.starts_with("textures/font/")
                || rest.starts_with("textures/gui/sprites/icon/");
            let kind = if let Some(n) = rest.strip_prefix("blockstates/") {
                Some((0, n))
            } else if let Some(n) = rest.strip_prefix("models/") {
                Some((1, n))
            } else if let Some(n) = rest.strip_prefix("items/") {
                Some((2, n))
            } else if let Some(n) = rest.strip_prefix("font/") {
                Some((4, n))
            } else if wanted_texture {
                rest.strip_prefix("textures/").map(|n| (3, n))
            } else {
                None
            };
            let Some((kind, key)) = kind else {
                continue;
            };
            let mut bytes = Vec::with_capacity(entry.size() as usize);
            entry.read_to_end(&mut bytes)?;
            match kind {
                0..=2 | 4 => {
                    let Some(key) = key.strip_suffix(".json") else {
                        continue;
                    };
                    let Ok(json) = serde_json::from_slice::<Value>(&bytes) else {
                        continue;
                    };
                    let map = match kind {
                        0 => &mut pack.blockstates,
                        1 => &mut pack.models,
                        4 => &mut pack.fonts,
                        _ => &mut pack.items,
                    };
                    map.insert(key.to_owned(), json);
                }
                _ => {
                    if let Some(key) = key.strip_suffix(".png") {
                        pack.textures.insert(key.to_owned(), bytes);
                    }
                }
            }
        }
        if pack.blockstates.is_empty() || pack.models.is_empty() {
            bail!(
                "{} doesn't contain Minecraft's block models (is it a client jar?)",
                path.display()
            );
        }
        Ok(pack)
    }

    /// Decode a texture to RGBA (first animation frame only).
    pub fn image(&self, name: &str) -> Option<image::RgbaImage> {
        let bytes = self.textures.get(strip_ns(name))?;
        let img = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
            .ok()?
            .into_rgba8();
        let (w, h) = img.dimensions();
        if h > w && w > 0 {
            // animated textures are frames stacked vertically
            Some(image::imageops::crop_imm(&img, 0, 0, w, w).to_image())
        } else {
            Some(img)
        }
    }
}

/// "minecraft:block/stone" → "block/stone".
pub fn strip_ns(name: &str) -> &str {
    name.strip_prefix("minecraft:").unwrap_or(name)
}

/// Where a downloaded jar is kept.
pub fn cached_jar_path(data_dir: &Path) -> PathBuf {
    data_dir
        .join("assets")
        .join(format!("minecraft-{TARGET_VERSION}-client.jar"))
}

/// Client jars that exist on this computer, best match first.
pub fn find_local_jars(data_dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let cached = cached_jar_path(data_dir);
    if cached.is_file() {
        found.push(cached);
    }
    let v = TARGET_VERSION;
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(dirs) = directories::BaseDirs::new() {
        let home = dirs.home_dir().to_owned();
        let roaming = dirs.config_dir().to_owned(); // %APPDATA% on Windows
        roots.push(roaming.join(".minecraft"));
        roots.push(home.join(".minecraft"));
        roots.push(home.join("Library/Application Support/minecraft"));
        roots.push(roaming.join("ModrinthApp/meta"));
        roots.push(home.join("curseforge/minecraft/Install"));
        // Prism / MultiMC keep clients under libraries
        for prism in [
            roaming.join("PrismLauncher"),
            home.join(".local/share/PrismLauncher"),
            roaming.join("MultiMC"),
        ] {
            let p = prism
                .join("libraries/com/mojang/minecraft")
                .join(v)
                .join(format!("minecraft-{v}-client.jar"));
            if p.is_file() {
                found.push(p);
            }
        }
    }
    // the exact version first, then any 1.21.x as a fallback
    for root in &roots {
        let p = root.join("versions").join(v).join(format!("{v}.jar"));
        if p.is_file() {
            found.push(p);
        }
    }
    for root in &roots {
        let Ok(dir) = std::fs::read_dir(root.join("versions")) else {
            continue;
        };
        let mut others: Vec<PathBuf> = dir
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                let jar = e.path().join(format!("{name}.jar"));
                (name.starts_with("1.21") && name != v && jar.is_file()).then_some(jar)
            })
            .collect();
        others.sort();
        others.reverse();
        found.extend(others);
    }
    found.dedup();
    found
}

/// Progress of a download: (bytes done, total bytes).
#[derive(Clone, Default)]
pub struct Progress {
    pub done: Arc<AtomicU64>,
    pub total: Arc<AtomicU64>,
}

impl Progress {
    pub fn fraction(&self) -> Option<f32> {
        let total = self.total.load(Ordering::Relaxed);
        (total > 0).then(|| self.done.load(Ordering::Relaxed) as f32 / total as f32)
    }
}

const MANIFEST_URL: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";

/// Download the official client jar for [`TARGET_VERSION`] from Mojang and
/// check its SHA-1. Returns where it was saved.
pub async fn download_official_jar(data_dir: &Path, progress: Progress) -> anyhow::Result<PathBuf> {
    let http = crate::auth::microsoft::http_client(None)?;
    let manifest: Value = http
        .get(MANIFEST_URL)
        .send()
        .await
        .context("contacting Mojang")?
        .error_for_status()?
        .json()
        .await
        .context("reading Mojang's version list")?;
    let version_url = manifest["versions"]
        .as_array()
        .and_then(|vs| vs.iter().find(|v| v["id"] == TARGET_VERSION))
        .and_then(|v| v["url"].as_str())
        .with_context(|| format!("Mojang's version list has no {TARGET_VERSION}"))?
        .to_owned();
    let version: Value = http
        .get(&version_url)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let client = &version["downloads"]["client"];
    let url = client["url"]
        .as_str()
        .context("no client download in the version info")?;
    let sha1 = client["sha1"].as_str().unwrap_or_default().to_lowercase();
    let size = client["size"].as_u64().unwrap_or(0);
    progress.total.store(size, Ordering::Relaxed);

    let mut res = http
        .get(url)
        .send()
        .await
        .context("downloading the client")?
        .error_for_status()?;
    let mut bytes = Vec::with_capacity(size as usize);
    while let Some(chunk) = res.chunk().await.context("downloading the client")? {
        bytes.extend_from_slice(&chunk);
        progress.done.store(bytes.len() as u64, Ordering::Relaxed);
    }
    let got = sha1_smol::Sha1::from(&bytes).digest().to_string();
    if !sha1.is_empty() && got != sha1 {
        bail!("the download was corrupted (checksum mismatch), try again");
    }
    let dest = cached_jar_path(data_dir);
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = dest.with_extension("part");
    std::fs::write(&tmp, &bytes).with_context(|| format!("saving {}", tmp.display()))?;
    std::fs::rename(&tmp, &dest)?;
    Ok(dest)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A client jar for tests that need real assets: BASALT_TEST_JAR, or the
    /// newest one found on this computer. Tests skip when there is none.
    pub fn test_jar() -> Option<PathBuf> {
        if let Ok(p) = std::env::var("BASALT_TEST_JAR") {
            let p = PathBuf::from(p);
            return p.is_file().then_some(p);
        }
        find_local_jars(&std::env::temp_dir()).into_iter().next()
    }

    #[test]
    fn loads_a_client_jar() {
        let Some(jar) = test_jar() else {
            eprintln!("no client jar; skipping");
            return;
        };
        let pack = ResourcePack::load(&jar).unwrap();
        assert!(pack.blockstates.contains_key("stone"));
        assert!(pack.models.contains_key("block/cube_all"));
        assert!(pack.items.contains_key("diamond_sword"));
        let img = pack.image("minecraft:block/stone").unwrap();
        assert_eq!(img.dimensions(), (16, 16));
        // animated textures come back as one frame
        let water = pack.image("block/water_still").unwrap();
        assert_eq!(water.width(), water.height());
        assert!(pack.version.starts_with("1.21"), "{}", pack.version);
    }
}
