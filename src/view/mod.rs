//! The 3D point-of-view: assets, meshing and OpenGL rendering of what a bot
//! sees. The UI side (input, HUD, screens) is in `ui::viewer`.

pub mod assets;
pub mod blocks;
pub mod chest;
pub mod clouds;
pub mod colors;
mod colors_data;
pub mod entity_models;
pub mod environment;
pub mod gl;
pub mod icons;
pub mod light;
pub mod mcfont;
pub mod mesh;
pub mod model;
pub mod scene;
pub mod sky;
pub mod world;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, OnceLock},
    time::Instant,
};

use parking_lot::Mutex;

use blocks::BlockTable;

/// Assets prepared from a client jar.
pub struct LoadedAssets {
    pub table: Arc<BlockTable>,
    /// Item id → 32×32 icon.
    pub icons: HashMap<String, image::RgbaImage>,
    /// GUI sprites and container backgrounds by texture name
    /// ("gui/sprites/hud/heart/full", "gui/container/inventory", ...).
    pub sprites: HashMap<String, image::RgbaImage>,
    /// The game's text font (its bitmap sheets).
    pub font: Option<Arc<mcfont::FontSheets>>,
    pub source: String,
    /// Bumped each time new assets load (lets caches notice).
    pub generation: u64,
}

pub enum AssetState {
    /// Nothing tried yet.
    Idle,
    /// No client jar on this computer; the user can download one.
    NotFound,
    Loading(String),
    Downloading(assets::Progress),
    Ready(Arc<LoadedAssets>),
    Failed(String),
}

pub struct AssetManager {
    state: Mutex<AssetState>,
    colors: OnceLock<Arc<BlockTable>>,
    generation: Mutex<u64>,
}

static ASSETS: LazyLock<AssetManager> = LazyLock::new(|| AssetManager {
    state: Mutex::new(AssetState::Idle),
    colors: OnceLock::new(),
    generation: Mutex::new(0),
});

pub fn assets() -> &'static AssetManager {
    &ASSETS
}

impl AssetManager {
    pub fn with_state<R>(&self, f: impl FnOnce(&AssetState) -> R) -> R {
        f(&self.state.lock())
    }

    pub fn ready(&self) -> Option<Arc<LoadedAssets>> {
        match &*self.state.lock() {
            AssetState::Ready(a) => Some(a.clone()),
            _ => None,
        }
    }

    pub fn is_busy(&self) -> bool {
        matches!(
            &*self.state.lock(),
            AssetState::Loading(_) | AssetState::Downloading(_)
        )
    }

    /// The plain-color block table (built once, on first use).
    pub fn colors_table(&self) -> Arc<BlockTable> {
        self.colors
            .get_or_init(|| Arc::new(BlockTable::colors_only()))
            .clone()
    }

    /// The block table to draw with: textured when loaded, otherwise colors.
    pub fn table(&self, want_textures: bool) -> Arc<BlockTable> {
        if want_textures && let Some(a) = self.ready() {
            return a.table.clone();
        }
        self.colors_table()
    }

    /// Load textures from `jar_path`, or from a client found on this
    /// computer. Does nothing unless idle: after a failure (or when nothing
    /// was found) it only tries again after [`AssetManager::reset`].
    pub fn start(&'static self, jar_path: &str, data_dir: &Path) {
        {
            let state = self.state.lock();
            if !matches!(&*state, AssetState::Idle) {
                return;
            }
        }
        let path = if jar_path.trim().is_empty() {
            assets::find_local_jars(data_dir).into_iter().next()
        } else {
            Some(PathBuf::from(jar_path.trim()))
        };
        let Some(path) = path else {
            *self.state.lock() = AssetState::NotFound;
            return;
        };
        self.load_in_background(path);
    }

    /// Forget loaded assets (to load from another jar).
    pub fn reset(&self) {
        let mut state = self.state.lock();
        if !matches!(&*state, AssetState::Loading(_) | AssetState::Downloading(_)) {
            *state = AssetState::Idle;
        }
    }

    fn load_in_background(&'static self, path: PathBuf) {
        *self.state.lock() = AssetState::Loading(format!("Reading {}", path.display()));
        let spawned = std::thread::Builder::new()
            .name("viewer-assets".into())
            .spawn(move || {
                let started = Instant::now();
                let result = (|| -> anyhow::Result<LoadedAssets> {
                    let pack = assets::ResourcePack::load(&path)?;
                    *self.state.lock() = AssetState::Loading("Preparing block models".into());
                    let table = Arc::new(BlockTable::from_pack(&pack));
                    *self.state.lock() = AssetState::Loading("Drawing item icons".into());
                    let icons = icons::render_item_icons(&pack, &table);
                    let sprites = icons::gui_sprites(&pack);
                    let font = mcfont::FontSheets::load(&pack).map(Arc::new);
                    let generation = {
                        let mut g = self.generation.lock();
                        *g += 1;
                        *g
                    };
                    Ok(LoadedAssets {
                        source: table.source.clone(),
                        table,
                        icons,
                        sprites,
                        font,
                        generation,
                    })
                })();
                let mut state = self.state.lock();
                match result {
                    Ok(a) => {
                        tracing::info!(
                            "3D view textures loaded from {} in {:.1}s ({} textures, {} icons)",
                            a.source,
                            started.elapsed().as_secs_f32(),
                            a.table.textures.layers.len(),
                            a.icons.len()
                        );
                        *state = AssetState::Ready(Arc::new(a));
                    }
                    Err(e) => {
                        tracing::warn!("couldn't load textures: {e:#}");
                        *state = AssetState::Failed(format!("{e:#}"));
                    }
                }
            });
        if let Err(e) = spawned {
            *self.state.lock() = AssetState::Failed(format!("couldn't start a thread: {e}"));
        }
    }

    /// Download the official client from Mojang, then load it.
    pub fn download(&'static self, data_dir: PathBuf) {
        if self.is_busy() {
            return;
        }
        let progress = assets::Progress::default();
        *self.state.lock() = AssetState::Downloading(progress.clone());
        crate::runtime::spawn(async move {
            match assets::download_official_jar(&data_dir, progress).await {
                Ok(path) => self.load_in_background(path),
                Err(e) => {
                    *self.state.lock() = AssetState::Failed(format!("download failed: {e:#}"));
                }
            }
        });
    }
}
