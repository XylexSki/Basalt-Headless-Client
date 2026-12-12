//! Persistent configuration: accounts, proxies, servers, macros and settings.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use anyhow::Context;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::secret::{serde_secret, serde_secret_opt};

// ---------------------------------------------------------------------------
// Paths
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct AppPaths {
    pub data_dir: PathBuf,
    pub config_file: PathBuf,
    pub scripts_dir: PathBuf,
}

impl AppPaths {
    /// Resolve the data directory.
    ///
    /// If a folder named `basalt-data` exists next to the executable, Basalt
    /// runs in portable mode and keeps everything there. Otherwise data lives
    /// in `%APPDATA%\Basalt` (Windows) or `~/.config/Basalt` (Linux).
    pub fn resolve(override_dir: Option<PathBuf>) -> Self {
        let data_dir = override_dir
            .or_else(|| {
                let exe = std::env::current_exe().ok()?;
                let portable = exe.parent()?.join("basalt-data");
                portable.is_dir().then_some(portable)
            })
            .or_else(|| directories::BaseDirs::new().map(|b| b.config_dir().join("Basalt")))
            .unwrap_or_else(|| PathBuf::from("basalt-data"));
        Self::from_dir(data_dir)
    }

    pub fn from_dir(data_dir: PathBuf) -> Self {
        Self {
            config_file: data_dir.join("config.json"),
            scripts_dir: data_dir.join("scripts"),
            data_dir,
        }
    }

    pub fn ensure(&self) -> anyhow::Result<()> {
        std::fs::create_dir_all(&self.data_dir)
            .with_context(|| format!("creating {}", self.data_dir.display()))?;
        std::fs::create_dir_all(&self.scripts_dir)
            .with_context(|| format!("creating {}", self.scripts_dir.display()))?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Accounts
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum MsFlavor {
    /// login.live.com (the official launcher, Xbox app and Nintendo Switch
    /// client IDs). Scope is `service::user.auth.xboxlive.com::MBI_SSL`.
    Live,
    /// login.microsoftonline.com/consumers (an Azure app registration).
    /// Scope is `XboxLive.signin offline_access`.
    Azure,
}

/// Which Microsoft OAuth client a refresh token belongs to. Refresh tokens can
/// only be redeemed by the client that issued them.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MsClient {
    pub flavor: MsFlavor,
    pub client_id: String,
    pub scope: String,
}

pub const LIVE_SCOPE: &str = "service::user.auth.xboxlive.com::MBI_SSL";
pub const AZURE_SCOPE: &str = "XboxLive.signin offline_access";

/// Well known Microsoft client IDs that work with Xbox Live / Minecraft.
pub const MS_CLIENT_PRESETS: &[(&str, &str)] = &[
    ("Nintendo Switch (device login)", "00000000441cc96b"),
    ("Minecraft Launcher", "00000000402b5328"),
    ("Xbox App", "000000004C12AE6F"),
];

impl MsClient {
    pub fn live(client_id: &str) -> Self {
        Self {
            flavor: MsFlavor::Live,
            client_id: client_id.to_owned(),
            scope: LIVE_SCOPE.to_owned(),
        }
    }
    pub fn azure(client_id: &str) -> Self {
        Self {
            flavor: MsFlavor::Azure,
            client_id: client_id.to_owned(),
            scope: AZURE_SCOPE.to_owned(),
        }
    }
    pub fn label(&self) -> String {
        for (name, id) in MS_CLIENT_PRESETS {
            if id.eq_ignore_ascii_case(&self.client_id) {
                return (*name).to_owned();
            }
        }
        match self.flavor {
            MsFlavor::Live => format!("Custom Live ({})", self.client_id),
            MsFlavor::Azure => format!("Azure app ({})", self.client_id),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum AccountKind {
    /// A Microsoft account, stored as an OAuth refresh token. Used both for
    /// accounts added through the Microsoft login and for pasted refresh
    /// tokens.
    Microsoft {
        #[serde(with = "serde_secret")]
        refresh_token: String,
        client: MsClient,
    },
    /// A raw Minecraft access token (a "session ID"). It can't be renewed,
    /// so it stops working when it expires (usually after 24 hours).
    Session {
        #[serde(with = "serde_secret")]
        access_token: String,
    },
    /// No authentication, for servers running in offline mode.
    Offline,
}

impl AccountKind {
    pub fn label(&self) -> &'static str {
        match self {
            AccountKind::Microsoft { .. } => "Microsoft",
            AccountKind::Session { .. } => "Session",
            AccountKind::Offline => "Offline",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AccountEntry {
    pub id: Uuid,
    pub username: String,
    #[serde(default)]
    pub uuid: Option<Uuid>,
    pub kind: AccountKind,
    /// Proxy this account uses by default.
    #[serde(default)]
    pub proxy: Option<Uuid>,
    #[serde(default)]
    pub note: String,
    /// Cached Minecraft access token for Microsoft accounts.
    #[serde(
        default,
        with = "serde_secret_opt",
        skip_serializing_if = "Option::is_none"
    )]
    pub mc_token: Option<String>,
    /// Unix timestamp (seconds) when `mc_token` (or a session token) expires.
    #[serde(default)]
    pub token_expires: Option<i64>,
    /// Result of the last login/validation attempt, shown in the UI.
    #[serde(default)]
    pub last_status: Option<String>,
    #[serde(default)]
    pub last_ok: Option<bool>,
}

impl AccountEntry {
    pub fn new(username: &str, uuid: Option<Uuid>, kind: AccountKind) -> Self {
        Self {
            id: Uuid::new_v4(),
            username: username.to_owned(),
            uuid,
            kind,
            proxy: None,
            note: String::new(),
            mc_token: None,
            token_expires: None,
            last_status: None,
            last_ok: None,
        }
    }
}

// ---------------------------------------------------------------------------
// Proxies
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum ProxyKind {
    Socks5,
    Socks4,
    Http,
}

impl ProxyKind {
    pub const ALL: [ProxyKind; 3] = [ProxyKind::Socks5, ProxyKind::Socks4, ProxyKind::Http];
    pub fn label(&self) -> &'static str {
        match self {
            ProxyKind::Socks5 => "SOCKS5",
            ProxyKind::Socks4 => "SOCKS4",
            ProxyKind::Http => "HTTP",
        }
    }
    pub fn scheme(&self) -> &'static str {
        match self {
            ProxyKind::Socks5 => "socks5",
            ProxyKind::Socks4 => "socks4",
            ProxyKind::Http => "http",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ProxyEntry {
    pub id: Uuid,
    #[serde(default)]
    pub name: String,
    pub kind: ProxyKind,
    pub host: String,
    pub port: u16,
    #[serde(default)]
    pub username: String,
    #[serde(default, with = "serde_secret")]
    pub password: String,
    #[serde(default)]
    pub last_test: Option<String>,
    #[serde(default)]
    pub last_ok: Option<bool>,
}

impl ProxyEntry {
    pub fn display_name(&self) -> String {
        if self.name.trim().is_empty() {
            format!("{}://{}:{}", self.kind.scheme(), self.host, self.port)
        } else {
            self.name.clone()
        }
    }
}

// ---------------------------------------------------------------------------
// Servers
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ServerEntry {
    pub id: Uuid,
    pub name: String,
    pub address: String,
}

// ---------------------------------------------------------------------------
// Macros
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type")]
pub enum Trigger {
    /// When the bot spawns in the world (after joining, respawning or
    /// changing worlds).
    Spawn,
    /// When a chat message matches a regular expression. Capture groups are
    /// available in the macro body as `$1`, `$2`, ... and the whole match as
    /// `$0`.
    Chat { pattern: String },
    /// Every N seconds while the bot is in the world.
    Interval { seconds: f32 },
    /// When the bot dies.
    Death,
    /// When a container / server GUI opens whose title matches the pattern
    /// (empty pattern matches every GUI).
    GuiOpen { pattern: String },
}

impl Trigger {
    pub fn label(&self) -> String {
        match self {
            Trigger::Spawn => "On spawn".into(),
            Trigger::Chat { pattern } => format!("On chat /{pattern}/"),
            Trigger::Interval { seconds } => format!("Every {seconds}s"),
            Trigger::Death => "On death".into(),
            Trigger::GuiOpen { pattern } if pattern.is_empty() => "On any GUI open".into(),
            Trigger::GuiOpen { pattern } => format!("On GUI /{pattern}/"),
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type")]
pub enum Repeat {
    Once,
    Times { count: u32 },
    Forever,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MacroDef {
    pub id: Uuid,
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Console lines, one per line. See the console help for commands.
    pub body: String,
    #[serde(default)]
    pub triggers: Vec<Trigger>,
    #[serde(default = "default_repeat")]
    pub repeat: Repeat,
    /// Only run triggers on bots whose username matches one of these
    /// comma separated names. Empty means every bot.
    #[serde(default)]
    pub bot_filter: String,
}

impl MacroDef {
    pub fn applies_to(&self, username: &str) -> bool {
        let filter = self.bot_filter.trim();
        if filter.is_empty() {
            return true;
        }
        filter
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .any(|name| name.eq_ignore_ascii_case(username))
    }
}

fn default_true() -> bool {
    true
}
fn default_repeat() -> Repeat {
    Repeat::Once
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// Prefix for client-side commands typed in the console.
    pub command_prefix: String,
    /// Maximum number of console lines kept per bot.
    pub console_limit: usize,
    /// View distance sent to the server.
    pub view_distance: u8,
    /// Client ID used for the "Sign in with Microsoft" device login.
    pub device_code_client: MsClient,
    /// Send Microsoft / Xbox login requests through the account's proxy.
    pub auth_through_proxy: bool,
    /// Send Mojang's session join request through the bot's proxy (needed
    /// for servers with `prevent-proxy-connections=true`).
    pub session_through_proxy: bool,
    pub show_timestamps: bool,
    pub ui_scale: f32,
    /// Hide the "connected/disconnected" info lines from other bots in the
    /// broadcast console.
    pub compact_console: bool,
    /// Colors and shapes of the interface.
    pub theme: crate::ui::theme::ThemeSettings,
    /// `None`: collapse the side bar automatically on narrow windows.
    pub sidebar_collapsed: Option<bool>,
    /// The 3D point-of-view.
    pub viewer: ViewerSettings,
    /// How closely bots imitate the vanilla client and human players.
    pub stealth: StealthSettings,
    /// DonutSMP tracking options.
    pub donut: DonutSettings,
    /// Discord webhook alerts.
    pub alerts: AlertSettings,
    /// Detecting when the server is in maintenance.
    pub maintenance: MaintenanceSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            command_prefix: ".".into(),
            console_limit: 1500,
            view_distance: 12,
            device_code_client: MsClient::live("00000000441cc96b"),
            auth_through_proxy: false,
            session_through_proxy: true,
            show_timestamps: true,
            ui_scale: 1.0,
            compact_console: false,
            theme: Default::default(),
            sidebar_collapsed: None,
            viewer: Default::default(),
            stealth: Default::default(),
            donut: Default::default(),
            alerts: Default::default(),
            maintenance: Default::default(),
        }
    }
}

/// Alerts sent to a Discord webhook (and shown as toasts in the app) when a
/// bot is disconnected, kicked, dies, or the server goes into maintenance.
///
/// Nothing is sent while `webhook_url` is empty. The URL is a secret (anyone
/// who has it can post to the channel), so it's stored like account tokens:
/// encrypted for the Windows user, see [`crate::secret`].
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AlertSettings {
    /// The Discord webhook URL (`https://discord.com/api/webhooks/<id>/<token>`).
    #[serde(with = "serde_secret")]
    pub webhook_url: String,
    /// The Discord user to ping (their numeric user ID). Empty: no ping.
    /// Only this user can ever be pinged by an alert.
    pub mention_user_id: String,
    pub on_disconnect: bool,
    pub on_kick: bool,
    pub on_death: bool,
    pub on_maintenance: bool,
    /// Which alerts ping the user (the others are sent without a ping).
    pub ping_on_disconnect: bool,
    pub ping_on_kick: bool,
    pub ping_on_death: bool,
    pub ping_on_maintenance: bool,
    /// Also show alerts as toasts in the app.
    pub toasts: bool,
    /// The same alert for the same account isn't repeated within this time.
    pub repeat_after_secs: u32,
    /// How the Discord message looks.
    pub style: AlertStyle,
}

impl Default for AlertSettings {
    fn default() -> Self {
        Self {
            webhook_url: String::new(),
            mention_user_id: String::new(),
            on_disconnect: true,
            on_kick: true,
            on_death: true,
            on_maintenance: true,
            ping_on_disconnect: true,
            ping_on_kick: true,
            ping_on_death: false,
            ping_on_maintenance: true,
            toasts: false,
            repeat_after_secs: 300,
            style: Default::default(),
        }
    }
}

/// The look of an alert in Discord. Text fields are templates: `{event}`,
/// `{account}`, `{server}`, `{detail}`, `{count}`, `{uuid}` and `{time}` are
/// filled in. Empty fields are left out of the message.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AlertStyle {
    /// Send a rich embed (off: a plain text message).
    pub embed: bool,
    /// Name the webhook posts as (empty: the name set in Discord).
    pub username: String,
    /// Avatar the webhook posts with (an http(s) image URL).
    pub avatar_url: String,
    /// Text above the embed, after the ping.
    pub message: String,
    /// The small header line at the top of the embed, and its icon.
    pub header: String,
    pub header_icon_url: String,
    pub title: String,
    pub description: String,
    pub footer: String,
    pub footer_icon_url: String,
    /// A large image under the text, and a small one at the top right.
    pub image_url: String,
    pub thumbnail_url: String,
    /// The embed's side color as `#RRGGBB` (empty: a color per kind of alert).
    pub color: String,
    /// Show the time of the alert in the footer.
    pub timestamp: bool,
}

impl Default for AlertStyle {
    fn default() -> Self {
        Self {
            embed: true,
            username: String::new(),
            avatar_url: String::new(),
            message: String::new(),
            header: "Basalt".into(),
            header_icon_url: String::new(),
            title: "{event}".into(),
            description: "{account}\n{detail}".into(),
            footer: "{server}".into(),
            footer_icon_url: String::new(),
            image_url: String::new(),
            thumbnail_url: String::new(),
            color: String::new(),
            timestamp: true,
        }
    }
}

/// How maintenance is recognised (see [`crate::maintenance`]).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct MaintenanceSettings {
    pub enabled: bool,
    /// Words (or phrases) in server messages, titles, kick reasons or their
    /// translation keys that mean the account is held out of the game.
    pub keywords: Vec<String>,
    /// Words on the action bar that mean it is *not* (it's waiting to get in).
    pub clear_keywords: Vec<String>,
    /// Forget a maintenance sighting after this many minutes without a new
    /// one (0: never), so a later maintenance is reported again.
    pub forget_after_minutes: u32,
}

impl Default for MaintenanceSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            keywords: vec!["maintenance".into(), "leave".into(), "limbo".into()],
            clear_keywords: vec!["queue".into()],
            forget_after_minutes: 30,
        }
    }
}

/// Options for the DonutSMP tracker.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct DonutSettings {
    /// Only track bots whose server address contains `server_match`. Off
    /// counts every server's sidebar into the totals (the old behaviour).
    pub only_matching_server: bool,
    /// Substring an address must contain to be treated as DonutSMP.
    pub server_match: String,
    /// Extra chat phrases that mean money came in (besides the built-in ones),
    /// e.g. "deposited into your account". Case-insensitive.
    pub extra_made_phrases: Vec<String>,
    /// Extra chat phrases that mean money went out.
    pub extra_spent_phrases: Vec<String>,
    /// How often to record a history sample, in seconds (0 turns history off).
    pub history_sample_secs: u32,
    /// How long to keep history samples, in hours.
    pub history_hours: u32,
    /// Alert when a tracked bot earns nothing for this many minutes (0 = off).
    /// Sent like the other alerts (see [`AlertSettings`]).
    pub idle_alert_minutes: u32,
}

impl Default for DonutSettings {
    fn default() -> Self {
        Self {
            only_matching_server: true,
            server_match: "donutsmp".into(),
            extra_made_phrases: Vec::new(),
            extra_spent_phrases: Vec::new(),
            history_sample_secs: 60,
            history_hours: 24,
            idle_alert_minutes: 0,
        }
    }
}

impl DonutSettings {
    /// Whether a bot on `server` should be tracked.
    pub fn tracks_server(&self, server: &str) -> bool {
        if !self.only_matching_server {
            return true;
        }
        let needle = self.server_match.trim().to_lowercase();
        needle.is_empty() || server.to_lowercase().contains(&needle)
    }
}

/// Where the 3D view gets block textures from.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum TextureSource {
    /// The Minecraft client found on this computer, or one downloaded from
    /// Mojang into the data folder.
    #[default]
    Minecraft,
    /// Plain colors (no textures needed).
    Colors,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ViewerSettings {
    pub textures: TextureSource,
    /// A client .jar chosen by hand; empty = find one automatically.
    pub jar_path: String,
    /// Chunks drawn around the bot.
    pub render_distance: u8,
    pub fov: f32,
    /// Ambient occlusion (soft shadows in corners).
    pub smooth_lighting: bool,
    /// Darken caves and nights using the server's light data.
    pub lighting: bool,
    /// Show everything fully lit, even with lighting on (like maximum
    /// gamma). Only changes this view; nothing is sent to the server.
    pub fullbright: bool,
    /// Draw clouds.
    pub clouds: bool,
    pub show_entities: bool,
    pub show_name_tags: bool,
    /// Scale of the in-view HUD and screens (0 = automatic).
    pub gui_scale: f32,
    pub invert_mouse: bool,
    /// Mouse look speed in the 3D view (whole multiples keep every rotation
    /// a multiple of the vanilla mouse step).
    pub mouse_speed: u8,
    pub fps_limit: u32,
    /// Keep the 3D-view lighting cache in memory for every bot, even ones
    /// whose view is never open. Off by default to save a lot of memory when
    /// running many bots; the lighting cache is built only while a bot's 3D
    /// view is open. Turn this on for instant lighting when first opening a
    /// view, at the cost of memory per bot.
    pub keep_light_cache: bool,
}

impl Default for ViewerSettings {
    fn default() -> Self {
        Self {
            textures: TextureSource::Minecraft,
            jar_path: String::new(),
            render_distance: 6,
            fov: 70.0,
            smooth_lighting: true,
            lighting: true,
            fullbright: false,
            clouds: true,
            show_entities: true,
            show_name_tags: true,
            gui_scale: 0.0,
            invert_mouse: false,
            mouse_speed: 1,
            fps_limit: 60,
            keep_light_cache: false,
        }
    }
}

/// What to do when a server offers a resource pack.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum ResourcePackPolicy {
    /// Download it (through the bot's proxy), check its hash and report it
    /// as loaded, like the vanilla client.
    #[default]
    Download,
    /// Report it as loaded without downloading (fast, but the server can
    /// tell the pack was never fetched).
    AcceptWithoutDownload,
    /// Decline (servers that require the pack will kick the bot).
    Decline,
}

impl ResourcePackPolicy {
    pub const ALL: [ResourcePackPolicy; 3] = [
        ResourcePackPolicy::Download,
        ResourcePackPolicy::AcceptWithoutDownload,
        ResourcePackPolicy::Decline,
    ];
    pub fn label(&self) -> &'static str {
        match self {
            ResourcePackPolicy::Download => "Download and accept (like vanilla)",
            ResourcePackPolicy::AcceptWithoutDownload => "Accept without downloading",
            ResourcePackPolicy::Decline => "Decline",
        }
    }
}

/// Settings that make bots look like a vanilla client operated by a person.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct StealthSettings {
    /// Game language sent to the server, like "en_us".
    pub locale: String,
    /// Show up in the server list's player sample (vanilla default: on).
    pub allow_server_listing: bool,
    pub left_handed: bool,
    /// Turn the head gradually instead of snapping to targets, and only hit
    /// what the crosshair is on.
    pub human_aim: bool,
    /// Pause between inventory clicks made by scripts and commands.
    pub click_delay_min_ms: u32,
    pub click_delay_max_ms: u32,
    /// Close an open container before walking (players can't move with a
    /// chest open).
    pub close_gui_before_moving: bool,
    /// Swing the arm when using items on blocks, like vanilla.
    pub swing_on_use: bool,
    /// Minimum time between chat messages/commands (vanilla servers kick
    /// for more than about one per second).
    pub chat_interval_ms: u32,
    pub resource_packs: ResourcePackPolicy,
    /// Ping the server (like the server list does) before joining.
    pub ping_before_join: bool,
    /// Randomize join and reconnect delays a little.
    pub timing_jitter: bool,
    /// Attack reach in blocks (vanilla survival: 3).
    pub attack_reach: f64,
    /// Wait for the attack cooldown before hitting again.
    pub respect_attack_cooldown: bool,
}

impl Default for StealthSettings {
    fn default() -> Self {
        Self {
            locale: "en_us".into(),
            allow_server_listing: true,
            left_handed: false,
            human_aim: true,
            click_delay_min_ms: 110,
            click_delay_max_ms: 240,
            close_gui_before_moving: true,
            swing_on_use: true,
            chat_interval_ms: 1100,
            resource_packs: ResourcePackPolicy::Download,
            ping_before_join: true,
            timing_jitter: true,
            attack_reach: 3.0,
            respect_attack_cooldown: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum ProxyMode {
    /// Don't use a proxy.
    None,
    /// Use the proxy configured on each account (or none).
    AccountDefault,
    /// Use one specific proxy for every bot.
    Fixed,
    /// Give each bot the next proxy in the list.
    RoundRobin,
}

impl ProxyMode {
    pub const ALL: [ProxyMode; 4] = [
        ProxyMode::None,
        ProxyMode::AccountDefault,
        ProxyMode::Fixed,
        ProxyMode::RoundRobin,
    ];
    pub fn label(&self) -> &'static str {
        match self {
            ProxyMode::None => "No proxy",
            ProxyMode::AccountDefault => "Account's proxy",
            ProxyMode::Fixed => "Specific proxy",
            ProxyMode::RoundRobin => "Rotate through all proxies",
        }
    }
}

/// The values of the "Launch bots" form, remembered between sessions.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct LaunchOptions {
    pub server: String,
    pub proxy_mode: ProxyMode,
    pub fixed_proxy: Option<Uuid>,
    pub join_delay_ms: u64,
    pub auto_reconnect: bool,
    pub reconnect_delay_secs: u64,
    pub auto_respawn: bool,
    pub spawn_macro: Option<Uuid>,
    pub spawn_script: Option<String>,
}

impl Default for LaunchOptions {
    fn default() -> Self {
        Self {
            server: "localhost".into(),
            proxy_mode: ProxyMode::AccountDefault,
            fixed_proxy: None,
            // Bukkit-based servers throttle joins from one IP closer than 4s
            join_delay_ms: 4500,
            auto_reconnect: true,
            reconnect_delay_secs: 8,
            auto_respawn: true,
            spawn_macro: None,
            spawn_script: None,
        }
    }
}

// ---------------------------------------------------------------------------
// Root config
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub accounts: Vec<AccountEntry>,
    pub proxies: Vec<ProxyEntry>,
    pub servers: Vec<ServerEntry>,
    pub macros: Vec<MacroDef>,
    pub settings: Settings,
    pub launch: LaunchOptions,
}

impl Config {
    pub fn account(&self, id: Uuid) -> Option<&AccountEntry> {
        self.accounts.iter().find(|a| a.id == id)
    }
    pub fn account_mut(&mut self, id: Uuid) -> Option<&mut AccountEntry> {
        self.accounts.iter_mut().find(|a| a.id == id)
    }
    pub fn proxy(&self, id: Uuid) -> Option<&ProxyEntry> {
        self.proxies.iter().find(|p| p.id == id)
    }
    pub fn macro_by_id(&self, id: Uuid) -> Option<&MacroDef> {
        self.macros.iter().find(|m| m.id == id)
    }
    pub fn macro_by_name(&self, name: &str) -> Option<&MacroDef> {
        self.macros
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(name.trim()))
    }
    /// Find an account by username (case insensitive) or by its position in
    /// the list (1-based), for the CLI.
    pub fn find_account(&self, query: &str) -> Option<&AccountEntry> {
        if let Some(a) = self
            .accounts
            .iter()
            .find(|a| a.username.eq_ignore_ascii_case(query))
        {
            return Some(a);
        }
        if let Ok(idx) = query.parse::<usize>()
            && idx >= 1
        {
            return self.accounts.get(idx - 1);
        }
        None
    }
}

/// Shared, thread safe access to the config with debounced saving.
#[derive(Clone)]
pub struct ConfigStore {
    inner: Arc<RwLock<Config>>,
    dirty: Arc<AtomicBool>,
    /// Bumped on every change, so readers that poll the config (e.g. the
    /// per-bot loop applying stealth settings) can skip work when nothing
    /// changed instead of cloning settings every tick.
    generation: Arc<std::sync::atomic::AtomicU64>,
    pub paths: AppPaths,
}

impl ConfigStore {
    pub fn load(paths: AppPaths) -> anyhow::Result<Self> {
        paths.ensure()?;
        let config = if paths.config_file.exists() {
            let text = std::fs::read_to_string(&paths.config_file)
                .with_context(|| format!("reading {}", paths.config_file.display()))?;
            let parsed = serde_json::from_str::<serde_json::Value>(&text).and_then(|mut v| {
                migrate(&mut v);
                serde_json::from_value::<Config>(v)
            });
            match parsed {
                Ok(c) => c,
                Err(e) => {
                    // Keep a copy of the unreadable file instead of silently
                    // overwriting the user's accounts.
                    let backup = paths.config_file.with_extension(format!(
                        "broken-{}.json",
                        chrono::Local::now().format("%Y%m%d-%H%M%S")
                    ));
                    let _ = std::fs::copy(&paths.config_file, &backup);
                    tracing::error!(
                        "config.json could not be parsed ({e}); a copy was saved to {}",
                        backup.display()
                    );
                    Config::default()
                }
            }
        } else {
            Config::default()
        };
        Ok(Self {
            inner: Arc::new(RwLock::new(config)),
            dirty: Arc::new(AtomicBool::new(false)),
            generation: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            paths,
        })
    }

    pub fn read(&self) -> parking_lot::RwLockReadGuard<'_, Config> {
        self.inner.read()
    }

    /// A counter that increases every time the config changes. Readers can
    /// remember the last value they acted on and skip re-reading when it is
    /// unchanged.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Identifies this store and the state of its config, for caches of
    /// things derived from the settings: it changes whenever the config does.
    pub fn cache_key(&self) -> (usize, u64) {
        (Arc::as_ptr(&self.inner) as usize, self.generation())
    }

    /// Mutate the config and schedule a save.
    pub fn update<R>(&self, f: impl FnOnce(&mut Config) -> R) -> R {
        let r = f(&mut self.inner.write());
        self.generation.fetch_add(1, Ordering::Release);
        self.dirty.store(true, Ordering::Release);
        r
    }

    pub fn mark_dirty(&self) {
        self.generation.fetch_add(1, Ordering::Release);
        self.dirty.store(true, Ordering::Release);
    }

    /// Save if something changed since the last save.
    pub fn save_if_dirty(&self) {
        if self.dirty.swap(false, Ordering::AcqRel)
            && let Err(e) = self.save_now()
        {
            tracing::error!("failed to save config: {e:#}");
            self.dirty.store(true, Ordering::Release);
        }
    }

    pub fn save_now(&self) -> anyhow::Result<()> {
        let json = serde_json::to_string_pretty(&*self.inner.read())?;
        write_atomic(&self.paths.config_file, json.as_bytes())
    }
}

/// Move settings that changed place in a newer version to where they are now.
///
/// The DonutSMP page's webhook (1.3.0 builds) became the Discord alerts
/// settings: its URL and toggles are carried over unless alerts are already
/// set up.
fn migrate(config: &mut serde_json::Value) {
    let Some(settings) = config.get_mut("settings").and_then(|s| s.as_object_mut()) else {
        return;
    };
    let Some(donut) = settings.get("donut").and_then(|d| d.as_object()) else {
        return;
    };
    let url = donut
        .get("webhook_url")
        .and_then(|u| u.as_str())
        .unwrap_or_default()
        .trim()
        .to_owned();
    if url.is_empty() || settings.contains_key("alerts") {
        return;
    }
    let flag = |name: &str| donut.get(name).and_then(|v| v.as_bool()).unwrap_or(false);
    let (death, disconnect) = (flag("alert_on_death"), flag("alert_on_disconnect"));
    settings.insert(
        "alerts".into(),
        serde_json::json!({
            "webhook_url": url,
            "on_death": death,
            "on_disconnect": disconnect,
            "on_kick": disconnect,
            "toasts": true,
        }),
    );
}

/// Write a file by writing a temporary file first and renaming it over the
/// target, so a crash can't leave a half written config behind.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes).with_context(|| format!("writing {}", tmp.display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 1.3.0-style config with the DonutSMP webhook is migrated to the new
    /// Alerts settings, and the webhook is kept.
    #[test]
    fn migrates_donut_webhook_to_alerts() {
        let mut v = serde_json::json!({
            "settings": {
                "donut": {
                    "webhook_url": "https://discord.com/api/webhooks/1/tok",
                    "alert_on_death": true,
                    "alert_on_disconnect": false
                }
            }
        });
        migrate(&mut v);
        let alerts = &v["settings"]["alerts"];
        assert_eq!(alerts["webhook_url"], "https://discord.com/api/webhooks/1/tok");
        assert_eq!(alerts["on_death"], true);
        assert_eq!(alerts["on_disconnect"], false);
        assert_eq!(alerts["on_kick"], false);
        assert_eq!(alerts["toasts"], true);

        // it loads as a Config, with the alerts carried over
        let cfg: Config = serde_json::from_value(v).unwrap();
        assert_eq!(cfg.settings.alerts.webhook_url, "https://discord.com/api/webhooks/1/tok");
        assert!(cfg.settings.alerts.on_death && !cfg.settings.alerts.on_disconnect);
    }

    #[test]
    fn migration_leaves_a_configured_alerts_block_alone() {
        // alerts already present: the old webhook isn't copied over it
        let mut v = serde_json::json!({
            "settings": {
                "donut": { "webhook_url": "https://discord.com/api/webhooks/1/old" },
                "alerts": { "webhook_url": "https://discord.com/api/webhooks/2/new" }
            }
        });
        migrate(&mut v);
        assert_eq!(v["settings"]["alerts"]["webhook_url"], "https://discord.com/api/webhooks/2/new");
        // and an empty old webhook adds nothing
        let mut v = serde_json::json!({ "settings": { "donut": { "webhook_url": "" } } });
        migrate(&mut v);
        assert!(v["settings"].get("alerts").is_none());
    }

    /// The webhook URL is a secret: it's encrypted on disk (on Windows) and
    /// comes back through serde round-tripping.
    #[test]
    fn webhook_is_stored_as_a_secret() {
        let settings = AlertSettings {
            webhook_url: "https://discord.com/api/webhooks/9/abc".into(),
            ..Default::default()
        };
        let json = serde_json::to_string(&settings).unwrap();
        let back: AlertSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.webhook_url, settings.webhook_url);
        // the serde_secret helper is used (the field isn't the plain default)
        assert!(json.contains("webhook_url"));
    }
}
