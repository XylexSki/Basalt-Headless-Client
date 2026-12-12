//! Basalt: a headless Minecraft Java Edition client for macros, scripts,
//! automation and botting, with a desktop UI.

pub mod alerts;
pub mod auth;
pub mod bot;
pub mod cancel;
pub mod chat;
pub mod cli;
pub mod config;
pub mod donut;
pub mod examples;
pub mod logging;
pub mod macros;
pub mod maintenance;
pub mod ping;
pub mod proxy;
pub mod runtime;
pub mod scoreboard;
pub mod screens;
pub mod script;
pub mod secret;
pub mod ui;
pub mod util;
pub mod view;

pub const APP_NAME: &str = "Basalt";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
/// The Minecraft version Basalt speaks.
pub const MC_VERSION: &str = azalea::protocol::packets::VERSION_NAME;
pub const PROTOCOL_VERSION: i32 = azalea::protocol::packets::PROTOCOL_VERSION;
/// The resource pack format of this game version (from the client jar's
/// version.json), sent when downloading server resource packs.
pub const RESOURCE_PACK_FORMAT: u32 = 75;

use std::sync::Arc;

use config::{AppPaths, ConfigStore};

/// Load the config, install example scripts/macros and create the bot manager.
pub fn bootstrap(
    data_dir: Option<std::path::PathBuf>,
) -> anyhow::Result<(ConfigStore, Arc<bot::BotManager>)> {
    runtime::init();
    let paths = AppPaths::resolve(data_dir);
    let first_run = !paths.config_file.exists();
    let store = ConfigStore::load(paths)?;
    examples::install_defaults(&store, first_run);
    if first_run {
        store.save_now()?;
    }
    let bots = bot::BotManager::new(store.clone());
    // one timer for the whole app, checking every account for maintenance
    maintenance::start(store.clone());
    tracing::info!(
        "Basalt {APP_VERSION} for Minecraft {MC_VERSION} (protocol {PROTOCOL_VERSION}), data in {}",
        store.paths.data_dir.display()
    );
    Ok((store, bots))
}

/// Value of a `--flag value` command line option.
pub fn arg_value(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
        .or_else(|| {
            let prefix = format!("{flag}=");
            args.iter()
                .find_map(|a| a.strip_prefix(&prefix).map(str::to_owned))
        })
}
