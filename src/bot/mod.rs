//! Bot lifecycle: connecting, reconnecting, event handling and state.
//!
//! Every bot runs on its own OS thread with a single-threaded Tokio runtime
//! and a `LocalSet`, because Azalea's ECS loop is spawned with
//! `spawn_local`. The rest of the app talks to bots through [`Bot`], which is
//! cheap to share and safe to use from any thread.

pub mod actions;
pub mod commands;
mod join_info;
pub mod lang;
mod lang_deprecated;
pub mod snapshot;
pub mod state;
pub mod stealth;
pub mod vanilla;

use std::{
    collections::VecDeque,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, anyhow};
use azalea::{
    Client, DefaultPlugins,
    app::{App, PluginGroup},
    auto_reconnect::AutoReconnectPlugin,
    auto_respawn::AutoRespawnPlugin,
    bot::DefaultBotPlugins,
    chat::ChatPacket,
    ecs::entity::Entity,
    events::{Event, LocalPlayerEvents},
    join::{ConnectOpts, StartJoinServerEvent},
    protocol::{address::ResolvedAddr, packets::game::ClientboundGamePacket},
    respawn::PerformRespawnEvent,
    start_ecs_runner,
    swarm::DefaultSwarmPlugins,
};
use parking_lot::{Mutex, RwLock};
use tokio::sync::{broadcast, mpsc};
use uuid::Uuid;

use crate::{
    cancel::Cancel,
    chat::{self, StyledText},
    config::{ConfigStore, LaunchOptions, ProxyMode},
};
pub use state::*;

/// Give up on a connection attempt that hasn't logged in after this long.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(60);
/// How often the UI snapshot is refreshed when the bot's view is being read
/// (its 3D view, console or inventory is open, or a script/macro is polling
/// it).
const SNAPSHOT_INTERVAL: Duration = Duration::from_millis(100);
/// If nothing has read a bot's view for this long, snapshots slow down to save
/// CPU (important when running many bots nobody is watching). Any read brings
/// it straight back to [`SNAPSHOT_INTERVAL`].
const SNAPSHOT_IDLE_AFTER: u64 = 3_000;

/// A process-wide monotonic clock used to tell how recently a bot's view was
/// read, without storing an `Instant` in an atomic.
static CLOCK: LazyLock<Instant> = LazyLock::new(Instant::now);

fn now_ms() -> u64 {
    CLOCK.elapsed().as_millis() as u64
}

#[derive(Clone, Debug)]
pub struct BotSettings {
    pub server: String,
    pub proxy: Option<Uuid>,
    pub auto_reconnect: bool,
    pub reconnect_delay_secs: u64,
    pub auto_respawn: bool,
    pub spawn_macro: Option<Uuid>,
    pub spawn_script: Option<String>,
}

#[derive(Debug)]
enum Control {
    /// Connect now (or reconnect if already connected).
    Connect,
    /// Disconnect and stay disconnected.
    Disconnect,
    /// Disconnect and end the bot.
    Stop,
}

enum SessionEnd {
    Stop,
    UserDisconnect,
    Reconnect,
    /// The connection was lost or couldn't be made.
    Lost(String),
    /// The server closed the connection, with this reason.
    Kicked(String),
}

/// Long running helper tasks owned by a bot (follow, killaura, ...).
#[derive(Default)]
pub struct BotTasks {
    pub follow: Option<tokio::task::AbortHandle>,
    pub killaura: Option<tokio::task::AbortHandle>,
    pub walk: Option<tokio::task::AbortHandle>,
}

impl BotTasks {
    pub fn stop_movement_tasks(&mut self) {
        if let Some(h) = self.follow.take() {
            h.abort();
        }
        if let Some(h) = self.walk.take() {
            h.abort();
        }
    }
}

pub struct Bot {
    pub id: BotId,
    pub account_id: Uuid,
    pub settings: RwLock<BotSettings>,
    pub store: ConfigStore,
    username: RwLock<String>,
    status: RwLock<BotStatus>,
    view: RwLock<WorldView>,
    console: Mutex<VecDeque<ConsoleLine>>,
    console_rev: AtomicU64,
    /// Milliseconds (on [`CLOCK`]) when the view was last read from outside the
    /// snapshot loop. Lets the loop slow its snapshots down while no one is
    /// looking at this bot.
    view_access: AtomicU64,
    client: RwLock<Option<Client>>,
    events: broadcast::Sender<BotEvent>,
    ctl: mpsc::UnboundedSender<Control>,
    container_kind: RwLock<(i32, String)>,
    /// A GUI whose OpenScreen packet arrived but whose contents haven't yet
    /// (id, kind, title, when). The GuiOpen event is only sent once the
    /// contents are there, so macros/scripts never act on an empty GUI.
    pending_gui: Mutex<Option<(i32, String, String, Instant)>>,
    action_bar: RwLock<Option<(String, Instant)>>,
    session_started: RwLock<Option<Instant>>,
    pub tasks: Mutex<BotTasks>,
    /// Cancellation for commands typed in the console.
    console_cancel: Mutex<Cancel>,
    pub reconnects: AtomicU32,
    removed: AtomicBool,
    /// Bumped every time a new session starts, so per-session work (spawn
    /// macros) runs once per connection.
    pub session_id: AtomicU64,
    /// Light and changed sections for the 3D view.
    pub view_data: Arc<Mutex<crate::view::world::ViewData>>,
    /// Click and chat pacing.
    pub pacer: stealth::Pacer,
    /// The custom screens open on this bot (stats, confirmations...).
    pub screens: Mutex<crate::screens::ScreenStack>,
    /// Translation keys of the reason the server just kicked with.
    kick_keys: Mutex<Vec<String>>,
}

impl Bot {
    pub fn username(&self) -> String {
        self.username.read().clone()
    }

    pub fn status(&self) -> BotStatus {
        self.status.read().clone()
    }

    fn set_status(&self, status: BotStatus) {
        *self.status.write() = status;
    }

    pub fn is_online(&self) -> bool {
        self.status.read().is_online()
    }

    /// The Azalea client, if connected.
    pub fn client(&self) -> Option<Client> {
        self.client.read().clone()
    }

    pub fn require_client(&self) -> anyhow::Result<Client> {
        self.client()
            .ok_or_else(|| anyhow!("{} is not connected", self.username()))
    }

    /// A copy of the latest state snapshot.
    pub fn view(&self) -> WorldView {
        self.mark_view_access();
        self.view.read().clone()
    }

    /// Read the latest snapshot without copying it.
    pub fn with_view<R>(&self, f: impl FnOnce(&WorldView) -> R) -> R {
        self.mark_view_access();
        f(&self.view.read())
    }

    /// Note that something just read the view, so the snapshot loop keeps
    /// refreshing at full speed.
    fn mark_view_access(&self) {
        self.view_access.store(now_ms(), Ordering::Relaxed);
    }

    /// Whether the view has been read recently enough to warrant fast
    /// snapshots.
    fn view_recently_read(&self) -> bool {
        now_ms().saturating_sub(self.view_access.load(Ordering::Relaxed)) < SNAPSHOT_IDLE_AFTER
    }

    /// A snapshot taken right now (instead of up to 100ms old), for code that
    /// acts on the inventory or an open GUI right after changing it. Nearby
    /// entities are copied from the last regular snapshot.
    pub fn live_view(&self) -> WorldView {
        let Some(client) = self.client() else {
            return self.view();
        };
        if !self.view.read().in_world {
            return self.view();
        }
        let previous = self.view();
        let result = actions::guard(|| {
            let window_id = current_window_id(&client).unwrap_or(0);
            let kind = self.container_kind_for(window_id);
            snapshot::take(&client, &kind, false, &previous)
        });
        match result {
            Ok(view) if view.in_world => {
                *self.view.write() = view.clone();
                view
            }
            _ => previous,
        }
    }

    /// Like [`Self::with_view`], but with a fresh snapshot.
    pub fn with_live_view<R>(&self, f: impl FnOnce(&WorldView) -> R) -> R {
        f(&self.live_view())
    }

    /// Cancel console commands that are still running (long `.goto`,
    /// `.waitchat`, ...). Returns the new token for future commands.
    pub fn cancel_console_commands(&self) {
        let mut c = self.console_cancel.lock();
        c.cancel();
        *c = Cancel::new();
    }

    pub fn session_started(&self) -> Option<Instant> {
        *self.session_started.read()
    }

    pub fn action_bar(&self) -> Option<String> {
        self.action_bar
            .read()
            .as_ref()
            .filter(|(_, at)| at.elapsed() < Duration::from_secs(4))
            .map(|(t, _)| t.clone())
    }

    pub fn subscribe(&self) -> broadcast::Receiver<BotEvent> {
        self.events.subscribe()
    }

    pub fn emit(&self, event: BotEvent) {
        let _ = self.events.send(event);
    }

    // ----- console -------------------------------------------------------

    pub fn log(&self, kind: LineKind, text: impl Into<StyledText>) {
        let text = text.into();
        let limit = self.store.read().settings.console_limit.max(100);
        let mut console = self.console.lock();
        console.push_back(ConsoleLine {
            time: crate::util::clock_now(),
            kind,
            text,
        });
        while console.len() > limit {
            console.pop_front();
        }
        drop(console);
        self.console_rev.fetch_add(1, Ordering::Release);
    }

    pub fn info(&self, msg: impl AsRef<str>) {
        self.log(LineKind::Info, msg.as_ref());
    }
    pub fn success(&self, msg: impl AsRef<str>) {
        self.log(LineKind::Success, msg.as_ref());
    }
    pub fn warn(&self, msg: impl AsRef<str>) {
        self.log(LineKind::Warning, msg.as_ref());
    }
    pub fn error(&self, msg: impl AsRef<str>) {
        self.log(LineKind::Error, msg.as_ref());
    }

    /// Increments whenever a console line is added.
    pub fn console_rev(&self) -> u64 {
        self.console_rev.load(Ordering::Acquire)
    }

    pub fn with_console<R>(&self, f: impl FnOnce(&VecDeque<ConsoleLine>) -> R) -> R {
        f(&self.console.lock())
    }

    pub fn clear_console(&self) {
        self.console.lock().clear();
        self.console_rev.fetch_add(1, Ordering::Release);
    }

    /// Lines added after `since` lines were seen (by count). Used by the CLI.
    pub fn console_tail(&self, max: usize) -> Vec<ConsoleLine> {
        let c = self.console.lock();
        c.iter().rev().take(max).rev().cloned().collect()
    }

    // ----- control -------------------------------------------------------

    pub fn connect(&self) {
        let _ = self.ctl.send(Control::Connect);
    }

    pub fn disconnect(&self) {
        let _ = self.ctl.send(Control::Disconnect);
    }

    pub fn stop(&self) {
        let _ = self.ctl.send(Control::Stop);
    }

    pub fn is_removed(&self) -> bool {
        self.removed.load(Ordering::Acquire)
    }

    /// Run a console line (chat, /command or .command) in the background,
    /// echoing it to the console.
    pub fn submit_line(self: &Arc<Self>, line: &str) {
        let line = line.to_owned();
        if line.trim().is_empty() {
            return;
        }
        self.log(LineKind::Input, line.as_str());
        let mut ctx = commands::ExecContext::console();
        ctx.cancel = self.console_cancel.lock().clone();
        if let Some(result) = commands::try_chat_now(self, &line, &ctx) {
            if let Err(e) = result {
                self.error(format!("{e:#}"));
            }
            return;
        }
        let bot = self.clone();
        crate::runtime::spawn(async move {
            if let Err(e) = commands::execute(&bot, &line, &ctx).await {
                if ctx.cancel.is_cancelled() {
                    bot.warn(format!("Cancelled: {line}"));
                } else {
                    bot.error(format!("{e:#}"));
                }
            }
        });
    }

    fn container_kind_for(&self, window_id: i32) -> String {
        let ck = self.container_kind.read();
        if ck.0 == window_id {
            ck.1.clone()
        } else {
            String::new()
        }
    }
}

// ---------------------------------------------------------------------------
// Manager
// ---------------------------------------------------------------------------

/// The manager created at startup, so scripts can reach other bots.
static MANAGER: std::sync::OnceLock<std::sync::Weak<BotManager>> = std::sync::OnceLock::new();

/// Every running bot (empty before the manager exists).
pub fn all_bots() -> Vec<Arc<Bot>> {
    MANAGER
        .get()
        .and_then(|w| w.upgrade())
        .map(|m| m.bots())
        .unwrap_or_default()
}

pub struct BotManager {
    bots: RwLock<Vec<Arc<Bot>>>,
    next_id: AtomicU64,
    store: ConfigStore,
    round_robin: AtomicU64,
}

impl BotManager {
    pub fn new(store: ConfigStore) -> Arc<Self> {
        let manager = Arc::new(Self {
            bots: RwLock::new(Vec::new()),
            next_id: AtomicU64::new(1),
            store,
            round_robin: AtomicU64::new(0),
        });
        let _ = MANAGER.set(Arc::downgrade(&manager));
        manager
    }

    pub fn bots(&self) -> Vec<Arc<Bot>> {
        self.bots.read().clone()
    }

    pub fn get(&self, id: BotId) -> Option<Arc<Bot>> {
        self.bots.read().iter().find(|b| b.id == id).cloned()
    }

    pub fn find_by_name(&self, name: &str) -> Option<Arc<Bot>> {
        self.bots
            .read()
            .iter()
            .find(|b| b.username().eq_ignore_ascii_case(name))
            .cloned()
    }

    pub fn online_count(&self) -> usize {
        self.bots.read().iter().filter(|b| b.is_online()).count()
    }

    /// Whether this account already has a running bot.
    pub fn has_active_bot_for(&self, account_id: Uuid) -> bool {
        self.bots
            .read()
            .iter()
            .any(|b| b.account_id == account_id && !matches!(b.status(), BotStatus::Stopped))
    }

    /// Create a bot and start connecting.
    pub fn spawn(
        self: &Arc<Self>,
        account_id: Uuid,
        settings: BotSettings,
    ) -> anyhow::Result<Arc<Bot>> {
        let username = self
            .store
            .read()
            .account(account_id)
            .map(|a| a.username.clone())
            .context("unknown account")?;
        let (ctl_tx, ctl_rx) = mpsc::unbounded_channel();
        let (events, _) = broadcast::channel(512);
        let bot = Arc::new(Bot {
            id: self.next_id.fetch_add(1, Ordering::Relaxed),
            account_id,
            settings: RwLock::new(settings),
            store: self.store.clone(),
            username: RwLock::new(username),
            status: RwLock::new(BotStatus::Starting),
            view: RwLock::new(WorldView::default()),
            console: Mutex::new(VecDeque::new()),
            console_rev: AtomicU64::new(0),
            view_access: AtomicU64::new(0),
            client: RwLock::new(None),
            events,
            ctl: ctl_tx,
            container_kind: RwLock::new((0, String::new())),
            pending_gui: Mutex::new(None),
            action_bar: RwLock::new(None),
            session_started: RwLock::new(None),
            tasks: Mutex::new(BotTasks::default()),
            console_cancel: Mutex::new(Cancel::new()),
            reconnects: AtomicU32::new(0),
            removed: AtomicBool::new(false),
            session_id: AtomicU64::new(0),
            view_data: Arc::new(Mutex::new(crate::view::world::ViewData::new())),
            pacer: Default::default(),
            screens: Default::default(),
            kick_keys: Default::default(),
        });
        // When the user chose to always keep the lighting cache, start storing
        // it right away; otherwise it stays off until a 3D view is opened.
        if self.store.read().settings.viewer.keep_light_cache {
            bot.view_data.lock().light_radius = 8;
        }
        self.bots.write().push(bot.clone());

        let thread_bot = bot.clone();
        std::thread::Builder::new()
            .name(format!("bot-{}", bot.id))
            .stack_size(16 * 1024 * 1024)
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        thread_bot.error(format!("couldn't start the bot runtime: {e}"));
                        thread_bot.set_status(BotStatus::Failed {
                            error: e.to_string(),
                        });
                        return;
                    }
                };
                let local = tokio::task::LocalSet::new();
                local.block_on(&rt, bot_main(thread_bot, ctl_rx));
            })
            .context("couldn't start the bot thread")?;

        crate::macros::start_watcher(bot.clone());
        Ok(bot)
    }

    /// Stop a bot and remove it from the list.
    pub fn remove(&self, id: BotId) {
        let mut bots = self.bots.write();
        if let Some(idx) = bots.iter().position(|b| b.id == id) {
            let bot = bots.remove(idx);
            bot.removed.store(true, Ordering::Release);
            bot.stop();
            crate::script::stop_scripts_for(bot.id);
        }
    }

    pub fn remove_all(&self) {
        let ids: Vec<BotId> = self.bots.read().iter().map(|b| b.id).collect();
        for id in ids {
            self.remove(id);
        }
    }

    /// Pick the proxy for a newly launched bot.
    pub fn pick_proxy(&self, account_id: Uuid, opts: &LaunchOptions) -> Option<Uuid> {
        let cfg = self.store.read();
        match opts.proxy_mode {
            ProxyMode::None => None,
            ProxyMode::AccountDefault => cfg.account(account_id).and_then(|a| a.proxy),
            ProxyMode::Fixed => opts.fixed_proxy.filter(|id| cfg.proxy(*id).is_some()),
            ProxyMode::RoundRobin => {
                if cfg.proxies.is_empty() {
                    None
                } else {
                    let i = self.round_robin.fetch_add(1, Ordering::Relaxed) as usize;
                    Some(cfg.proxies[i % cfg.proxies.len()].id)
                }
            }
        }
    }

    /// Launch bots for several accounts, waiting `join_delay_ms` between them
    /// (servers often kick bots that join too quickly).
    pub fn launch_many(self: &Arc<Self>, accounts: Vec<Uuid>, opts: LaunchOptions) {
        let manager = self.clone();
        crate::runtime::spawn(async move {
            let jitter = manager.store.read().settings.stealth.timing_jitter;
            for (i, account_id) in accounts.into_iter().enumerate() {
                if i > 0 && opts.join_delay_ms > 0 {
                    let delay = Duration::from_millis(opts.join_delay_ms);
                    // a little later than asked, never earlier (servers
                    // throttle joins closer than their limit)
                    let delay = if jitter {
                        stealth::vary(delay, 0, 25)
                    } else {
                        delay
                    };
                    tokio::time::sleep(delay).await;
                }
                let settings = BotSettings {
                    server: opts.server.trim().to_owned(),
                    proxy: manager.pick_proxy(account_id, &opts),
                    auto_reconnect: opts.auto_reconnect,
                    reconnect_delay_secs: opts.reconnect_delay_secs.max(1),
                    auto_respawn: opts.auto_respawn,
                    spawn_macro: opts.spawn_macro,
                    spawn_script: opts.spawn_script.clone(),
                };
                if let Err(e) = manager.spawn(account_id, settings) {
                    tracing::error!("couldn't start bot: {e:#}");
                }
            }
        });
    }
}

/// A bot that isn't connected to anything, for tests.
#[cfg(test)]
pub fn detached_bot(store: ConfigStore) -> Arc<Bot> {
    let (ctl, _rx) = mpsc::unbounded_channel();
    let (events, _) = broadcast::channel(16);
    Arc::new(Bot {
        id: 9999,
        account_id: Uuid::nil(),
        settings: RwLock::new(BotSettings {
            server: "localhost".into(),
            proxy: None,
            auto_reconnect: false,
            reconnect_delay_secs: 5,
            auto_respawn: true,
            spawn_macro: None,
            spawn_script: None,
        }),
        store,
        username: RwLock::new("Tester".into()),
        status: RwLock::new(BotStatus::Disconnected {
            reason: "test".into(),
        }),
        view: RwLock::new(WorldView::default()),
        console: Mutex::new(VecDeque::new()),
        console_rev: AtomicU64::new(0),
            view_access: AtomicU64::new(0),
        client: RwLock::new(None),
        events,
        ctl,
        container_kind: RwLock::new((0, String::new())),
        pending_gui: Mutex::new(None),
        action_bar: RwLock::new(None),
        session_started: RwLock::new(None),
        tasks: Mutex::new(BotTasks::default()),
        console_cancel: Mutex::new(Cancel::new()),
        reconnects: AtomicU32::new(0),
        removed: AtomicBool::new(false),
        session_id: AtomicU64::new(0),
        view_data: Arc::new(Mutex::new(crate::view::world::ViewData::new())),
        pacer: Default::default(),
        screens: Default::default(),
        kick_keys: Default::default(),
    })
}

/// A detached bot with its own empty config in a temporary folder, for tests.
#[cfg(test)]
pub fn test_bot(name: &str) -> (ConfigStore, Arc<Bot>) {
    let dir = std::env::temp_dir().join(format!("basalt-test-{name}-{}", Uuid::new_v4()));
    let store = ConfigStore::load(crate::config::AppPaths::from_dir(dir)).unwrap();
    (store.clone(), detached_bot(store))
}

// ---------------------------------------------------------------------------
// Bot thread
// ---------------------------------------------------------------------------

async fn bot_main(bot: Arc<Bot>, mut ctl: mpsc::UnboundedReceiver<Control>) {
    let mut want_connected = true;
    // connections that ended soon after starting, in a row
    let mut quick_failures: u32 = 0;
    loop {
        if bot.is_removed() {
            break;
        }
        if !want_connected {
            match ctl.recv().await {
                Some(Control::Connect) => {
                    want_connected = true;
                    continue;
                }
                Some(Control::Disconnect) => continue,
                Some(Control::Stop) | None => break,
            }
        }

        let end = run_session(&bot, &mut ctl).await;
        // one alert per lost connection, whichever way it was lost
        match &end {
            SessionEnd::Kicked(reason) => {
                // a maintenance kick is reported as maintenance (once, when
                // the state changes), not as a kick on every attempt
                let keys = std::mem::take(&mut *bot.kick_keys.lock());
                let maintenance = crate::maintenance::on_kick(&bot, reason, &keys)
                    && bot.store.read().settings.alerts.on_maintenance;
                if !maintenance {
                    crate::alerts::raise(&bot, crate::alerts::AlertKind::Kick, reason.as_str());
                }
            }
            SessionEnd::Lost(reason) => {
                crate::alerts::raise(&bot, crate::alerts::AlertKind::Disconnect, reason.as_str());
            }
            SessionEnd::Stop | SessionEnd::UserDisconnect | SessionEnd::Reconnect => {}
        }
        // screens belong to the session: open questions are answered "no"
        crate::screens::close_all(&bot);
        let lasted = bot.session_started.read().map(|t| t.elapsed());
        *bot.client.write() = None;
        *bot.session_started.write() = None;
        bot.tasks.lock().stop_movement_tasks();
        {
            let mut view = bot.view.write();
            view.in_world = false;
            view.container = None;
            view.entities.clear();
        }
        match end {
            SessionEnd::Stop => break,
            SessionEnd::UserDisconnect => {
                bot.set_status(BotStatus::Disconnected {
                    reason: "Disconnected by user".into(),
                });
                want_connected = false;
            }
            SessionEnd::Reconnect => {
                bot.info("Reconnecting…");
            }
            SessionEnd::Lost(reason) | SessionEnd::Kicked(reason) => {
                let (auto, base) = {
                    let s = bot.settings.read();
                    (s.auto_reconnect, s.reconnect_delay_secs.max(1))
                };
                if lasted.is_some_and(|d| d > Duration::from_secs(120)) {
                    quick_failures = 0;
                } else {
                    quick_failures = quick_failures.saturating_add(1);
                }
                // back off when connections keep failing, wait longer when the
                // server says we reconnect too fast, and vary the delay a bit
                let mut secs =
                    base as f64 * 2f64.powi(quick_failures.saturating_sub(1).min(3) as i32);
                if stealth::is_throttle_message(&reason) {
                    secs = secs.max(15.0);
                }
                let secs = secs.min(300.0).max(base as f64);
                let delay = stealth::jitter(&bot, Duration::from_secs_f64(secs), 10, 25);
                if !auto {
                    // keep a "Failed" status (shown in red) instead of replacing it
                    if !matches!(bot.status(), BotStatus::Failed { .. }) {
                        bot.set_status(BotStatus::Disconnected { reason });
                    }
                    want_connected = false;
                    continue;
                }
                let at = Instant::now() + delay;
                bot.set_status(BotStatus::Reconnecting {
                    at,
                    reason: reason.clone(),
                });
                bot.info(format!("Reconnecting in {}s…", delay.as_secs_f64().round()));
                // wait for the delay, but react to user commands
                tokio::select! {
                    _ = tokio::time::sleep_until(at.into()) => {}
                    msg = ctl.recv() => match msg {
                        Some(Control::Connect) => {}
                        Some(Control::Disconnect) => {
                            bot.set_status(BotStatus::Disconnected { reason: reason.clone() });
                            want_connected = false;
                        }
                        Some(Control::Stop) | None => {
                            bot.set_status(BotStatus::Stopped);
                            return;
                        }
                    }
                }
                if want_connected {
                    bot.reconnects.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }
    bot.set_status(BotStatus::Stopped);
    bot.info("Bot stopped.");
}

/// Prepare everything that has to happen before connecting. Runs on the
/// shared runtime so DNS resolvers and HTTP pools live on a long-lived
/// runtime instead of this bot's thread.
async fn prepare_connection(
    bot: Arc<Bot>,
) -> anyhow::Result<(
    crate::auth::PlayIdentity,
    ResolvedAddr,
    Option<azalea::protocol::connect::Proxy>,
    bool,
    Option<String>,
)> {
    let settings = bot.settings.read().clone();
    let (proxy_entry, auth_through_proxy, session_through_proxy) = {
        let cfg = bot.store.read();
        (
            settings.proxy.and_then(|id| cfg.proxy(id).cloned()),
            cfg.settings.auth_through_proxy,
            cfg.settings.session_through_proxy,
        )
    };
    if settings.proxy.is_some() && proxy_entry.is_none() {
        anyhow::bail!("the selected proxy was deleted");
    }

    let auth_proxy_url = match (&proxy_entry, auth_through_proxy) {
        (Some(p), true) => Some(crate::proxy::reqwest_proxy_url(p).await?),
        _ => None,
    };

    bot.set_status(BotStatus::Authenticating);
    let identity =
        crate::auth::prepare_account(&bot.store, bot.account_id, auth_proxy_url.as_deref()).await?;

    bot.set_status(BotStatus::Connecting);
    let resolved = crate::ping::resolve_server(&settings.server).await?;

    let proxy = match &proxy_entry {
        Some(p) => Some(
            crate::proxy::azalea_proxy(p)
                .await
                .context("setting up the proxy")?,
        ),
        None => None,
    };
    // resource packs are downloaded through the same proxy as the game
    let http_proxy = match &proxy_entry {
        Some(p) => Some(crate::proxy::reqwest_proxy_url(p).await?),
        None => None,
    };

    // Players join from the server list, which pings the server first; some
    // anti-bot plugins refuse joins that weren't preceded by a ping.
    if bot.store.read().settings.stealth.ping_before_join {
        let ping = tokio::time::timeout(
            Duration::from_secs(8),
            crate::ping::ping(&settings.server, proxy_entry.as_ref()),
        )
        .await;
        if let Ok(Err(e)) = &ping {
            tracing::debug!("server list ping before joining failed: {e:#}");
        }
        // the time it takes to click "Join Server"
        tokio::time::sleep(stealth::jitter(&bot, Duration::from_millis(1100), 45, 60)).await;
    }
    Ok((identity, resolved, proxy, session_through_proxy, http_proxy))
}

async fn run_session(bot: &Arc<Bot>, ctl: &mut mpsc::UnboundedReceiver<Control>) -> SessionEnd {
    bot.session_id.fetch_add(1, Ordering::AcqRel);
    let settings = bot.settings.read().clone();
    let proxy_label = settings
        .proxy
        .and_then(|id| bot.store.read().proxy(id).map(|p| p.display_name()))
        .map(|p| format!(" via {p}"))
        .unwrap_or_default();
    bot.info(format!("Connecting to {}{}…", settings.server, proxy_label));

    // --- auth, DNS and proxy setup (cancellable) ---
    let prep = crate::runtime::spawn(prepare_connection(bot.clone()));
    let abort = prep.abort_handle();
    let prepared = tokio::select! {
        r = prep => match r {
            Ok(r) => r,
            Err(e) => Err(anyhow!("internal error: {e}")),
        },
        msg = ctl.recv() => {
            abort.abort();
            return match msg {
                Some(Control::Connect) => SessionEnd::Reconnect,
                Some(Control::Disconnect) => SessionEnd::UserDisconnect,
                Some(Control::Stop) | None => SessionEnd::Stop,
            };
        }
    };
    let (identity, resolved, proxy, session_through_proxy, http_proxy) = match prepared {
        Ok(p) => p,
        Err(e) => {
            let msg = format!("{e:#}");
            bot.error(&msg);
            bot.set_status(BotStatus::Failed { error: msg.clone() });
            return SessionEnd::Lost(msg);
        }
    };
    *bot.username.write() = identity.username.clone();

    // --- start Azalea ---
    let mut app = App::new();
    let stealth_config = stealth::StealthConfig {
        settings: bot.store.read().settings.stealth.clone(),
        view_distance: bot.store.read().settings.view_distance,
        username: identity.username.clone(),
        uuid: identity.uuid,
        http_proxy,
        pack_dir: bot
            .store
            .paths
            .data_dir
            .join("server-resource-packs")
            .join(identity.uuid.simple().to_string()),
        server_is_local: stealth::is_local_ip(resolved.socket.ip()),
    };
    let client_information = stealth_config.client_information();
    app.insert_resource(stealth_config);
    let mut bot_plugins = DefaultBotPlugins
        .build()
        .disable::<AutoReconnectPlugin>()
        // replaced by StealthPlugin, which downloads packs like vanilla
        .disable::<azalea::accept_resource_packs::AcceptResourcePacksPlugin>();
    if !settings.auto_respawn {
        bot_plugins = bot_plugins.disable::<AutoRespawnPlugin>();
    }
    // the brand and client settings are sent by our own plugin (see join_info)
    let client_plugins = DefaultPlugins
        .build()
        .disable::<azalea::brand::BrandPlugin>()
        .disable::<azalea::client_information::ClientInformationPlugin>();
    app.add_plugins((
        client_plugins,
        join_info::JoinInfoPlugin,
        stealth::StealthPlugin,
        vanilla::VanillaPlugin,
        bot_plugins,
        DefaultSwarmPlugins,
    ));
    let (ecs_lock, start_running_systems, mut appexit_rx) = start_ecs_runner(app.main_mut());
    start_running_systems();

    let (event_tx, mut events) = mpsc::unbounded_channel::<Event>();
    let (cb_tx, mut cb_rx) = mpsc::unbounded_channel::<Entity>();
    ecs_lock.write().write_message(StartJoinServerEvent {
        account: identity.account,
        connect_opts: ConnectOpts {
            address: resolved,
            server_proxy: proxy.clone(),
            sessionserver_proxy: if session_through_proxy { proxy } else { None },
        },
        start_join_callback_tx: Some(cb_tx),
    });
    let entity = match tokio::time::timeout(Duration::from_secs(30), cb_rx.recv()).await {
        Ok(Some(e)) => e,
        _ => {
            ecs_lock
                .write()
                .write_message(azalea::app::AppExit::Success);
            let msg = "Azalea didn't start the connection".to_owned();
            bot.set_status(BotStatus::Failed { error: msg.clone() });
            return SessionEnd::Lost(msg);
        }
    };
    ecs_lock
        .write()
        .entity_mut(entity)
        .insert((LocalPlayerEvents(event_tx), client_information));
    let client = Client::new(entity, ecs_lock);
    *bot.client.write() = Some(client.clone());

    let end = session_loop(bot, &client, ctl, &mut events, &mut appexit_rx, &settings).await;

    // Shut down this session's ECS loop.
    client.disconnect();
    client.exit();
    while events.try_recv().is_ok() {}
    end
}

async fn session_loop(
    bot: &Arc<Bot>,
    client: &Client,
    ctl: &mut mpsc::UnboundedReceiver<Control>,
    events: &mut mpsc::UnboundedReceiver<Event>,
    appexit: &mut tokio::sync::oneshot::Receiver<azalea::app::AppExit>,
    settings: &BotSettings,
) -> SessionEnd {
    let started = Instant::now();
    let mut logged_in = false;
    let mut spawned_once = false;
    let mut last_death: Option<Instant> = None;
    let mut snapshot_timer = tokio::time::interval(SNAPSHOT_INTERVAL);
    snapshot_timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut snapshot_count: u64 = 0;
    // Only re-read and re-apply stealth settings when the config actually
    // changed, instead of cloning them from the shared store every tick.
    let mut applied_settings_gen = u64::MAX;
    let session_id = bot.session_id.load(Ordering::Acquire);

    loop {
        tokio::select! {
            ev = events.recv() => {
                let Some(ev) = ev else {
                    return SessionEnd::Lost("connection closed".into());
                };
                match ev {
                    // the client settings were set up before connecting (and
                    // are sent by join_info); setting them again here would
                    // send a second, un-vanilla copy
                    Event::Init => {}
                    Event::Login if !logged_in => {
                        logged_in = true;
                        *bot.session_started.write() = Some(Instant::now());
                        bot.set_status(BotStatus::Joining);
                        bot.success(format!("Logged in as {}", bot.username()));
                        bot.emit(BotEvent::Connected);
                        // connected again: the next disconnect is news
                        crate::alerts::back_online(bot.account_id);
                    }
                    Event::Spawn => {
                        bot.set_status(BotStatus::Online);
                        bot.emit(BotEvent::Spawn);
                        if !spawned_once {
                            spawned_once = true;
                            bot.success("Spawned in the world");
                            run_spawn_actions(bot, settings, session_id);
                        }
                    }
                    Event::Chat(packet) => handle_chat(bot, &packet),
                    // Azalea can report one death twice (kill packet and 0 health)
                    Event::Death(packet) if last_death.is_none_or(|t: Instant| t.elapsed() > Duration::from_secs(2)) => {
                        last_death = Some(Instant::now());
                        bot.warn("You died!");
                        bot.emit(BotEvent::Death);
                        let message = packet.map(|p| chat::plain(&p.message)).unwrap_or_default();
                        crate::alerts::raise(bot, crate::alerts::AlertKind::Death, message);
                    }
                    Event::AddPlayer(info) if logged_in && started.elapsed() > Duration::from_secs(3) => {
                        bot.emit(BotEvent::PlayerJoin(info.profile.name.clone()));
                    }
                    Event::RemovePlayer(info) => {
                        bot.emit(BotEvent::PlayerLeave(info.profile.name.clone()));
                    }
                    Event::Packet(packet) => handle_packet(bot, &packet),
                    Event::Disconnect(reason) => {
                        // with a reason the server closed it (a kick);
                        // without, the connection just ended
                        let kicked = reason.is_some();
                        *bot.kick_keys.lock() =
                            reason.as_ref().map(chat::translation_keys).unwrap_or_default();
                        let reason = reason
                            .map(|r| chat::plain(&r))
                            .filter(|r| !r.trim().is_empty())
                            .unwrap_or_else(|| "Connection closed".into());
                        bot.log(LineKind::Error, StyledText::plain(format!("Disconnected: {reason}"), 0xFF6B6B));
                        bot.emit(BotEvent::Disconnected(reason.clone()));
                        bot.set_status(BotStatus::Disconnected { reason: reason.clone() });
                        return if kicked {
                            SessionEnd::Kicked(reason)
                        } else {
                            SessionEnd::Lost(reason)
                        };
                    }
                    Event::ConnectionFailed(err) => {
                        let proxy = settings.proxy.and_then(|id| bot.store.read().proxy(id).cloned());
                        let msg = format!(
                            "Connection failed: {}",
                            crate::proxy::explain_connection_error(&err.to_string(), proxy.as_ref())
                        );
                        bot.error(&msg);
                        bot.emit(BotEvent::Disconnected(msg.clone()));
                        bot.set_status(BotStatus::Failed { error: msg.clone() });
                        return SessionEnd::Lost(msg);
                    }
                    _ => {}
                }
            }
            msg = ctl.recv() => match msg {
                Some(Control::Connect) => return SessionEnd::Reconnect,
                Some(Control::Disconnect) => {
                    bot.info("Disconnecting…");
                    return SessionEnd::UserDisconnect;
                }
                Some(Control::Stop) | None => return SessionEnd::Stop,
            },
            // The game loop stopped on its own: Azalea hit an internal error
            // (usually data from the server it couldn't handle).
            _ = &mut *appexit => {
                let msg = "The client stopped because of an internal error while handling data from the server (details on the Logs page)".to_owned();
                bot.error(&msg);
                bot.emit(BotEvent::Disconnected(msg.clone()));
                bot.set_status(BotStatus::Failed { error: msg.clone() });
                return SessionEnd::Lost(msg);
            }
            _ = snapshot_timer.tick() => {
                if !logged_in && started.elapsed() > LOGIN_TIMEOUT {
                    let msg = format!("Timed out after {}s without logging in", LOGIN_TIMEOUT.as_secs());
                    bot.error(&msg);
                    bot.set_status(BotStatus::Failed { error: msg.clone() });
                    return SessionEnd::Lost(msg);
                }
                flush_stale_gui(bot);
                // settings edited while connected take effect right away, but
                // only re-read them when something actually changed
                let settings_gen = bot.store.generation();
                if settings_gen != applied_settings_gen {
                    applied_settings_gen = settings_gen;
                    let settings = bot.store.read().settings.stealth.clone();
                    stealth::update_settings(client, &settings);
                }
                if logged_in {
                    snapshot_count += 1;
                    // When nobody is reading this bot's view, snapshot every
                    // fourth tick (~400ms) instead of every tick to save CPU.
                    // Any read of the view switches straight back to full speed.
                    let active = bot.view_recently_read();
                    let do_snapshot = active || snapshot_count.is_multiple_of(4);
                    if do_snapshot {
                        let with_entities = if active { snapshot_count % 4 == 1 } else { true };
                        let window_id = bot.view.read().container.as_ref().map(|c| c.window_id).unwrap_or(0);
                        let kind = bot.container_kind_for(current_window_id(client).unwrap_or(window_id));
                        let previous = bot.view.read().clone();
                        let view = snapshot::take(client, &kind, with_entities, &previous);
                        *bot.view.write() = view;
                    }
                }
            }
        }
    }
}

fn current_window_id(client: &Client) -> Option<i32> {
    let ecs = client.ecs.read();
    ecs.get::<azalea::entity::inventory::Inventory>(client.entity)
        .map(|i| i.id)
}

fn run_spawn_actions(bot: &Arc<Bot>, settings: &BotSettings, session_id: u64) {
    if let Some(macro_id) = settings.spawn_macro {
        let bot = bot.clone();
        crate::runtime::spawn(async move {
            // give the server a moment (many servers need time before chat works)
            tokio::time::sleep(Duration::from_millis(500)).await;
            if bot.session_id.load(Ordering::Acquire) == session_id {
                crate::macros::run_macro_id(&bot, macro_id, Vec::new());
            }
        });
    }
    if let Some(script) = settings.spawn_script.clone()
        && !script.trim().is_empty()
    {
        let bot = bot.clone();
        crate::runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            if bot.session_id.load(Ordering::Acquire) == session_id
                && let Err(e) = crate::script::start_named(&bot, &script)
            {
                bot.error(format!("Couldn't start script {script}: {e:#}"));
            }
        });
    }
}

fn handle_chat(bot: &Arc<Bot>, packet: &ChatPacket) {
    let message = packet.message();
    if let ChatPacket::System(sys) = packet
        && sys.overlay
    {
        let text = chat::plain(&message);
        *bot.action_bar.write() = Some((text.clone(), Instant::now()));
        crate::maintenance::on_action_bar(bot, &text);
        bot.emit(BotEvent::ActionBar(text));
        return;
    }
    let styled = chat::from_formatted(&message);
    let text = styled.to_plain();
    let (sender, content) = packet.split_sender_and_content();
    let kind = if packet.is_whisper() {
        ChatKind::Whisper
    } else if matches!(packet, ChatPacket::System(_)) {
        ChatKind::System
    } else {
        ChatKind::Player
    };
    bot.log(LineKind::Chat, styled);
    let from_player = sender.is_some() || kind == ChatKind::Player;
    if !from_player {
        crate::maintenance::on_message(bot, &text, &chat::translation_keys(&message), false);
    }
    crate::donut::on_chat(bot, &text, from_player);
    bot.emit(BotEvent::Chat {
        text,
        sender,
        content: chat::strip_legacy(&content),
        kind,
    });
}

/// Servers only send light for chunks at the edge of the view; like the
/// game, work it out again for blocks that changed (Azalea has already put
/// them in the world).
fn relight_changed_blocks(bot: &Arc<Bot>, packet: &ClientboundGamePacket) {
    let changed: Vec<azalea::BlockPos> = match packet {
        ClientboundGamePacket::BlockUpdate(p) => vec![p.pos],
        ClientboundGamePacket::SectionBlocksUpdate(p) => {
            let s = p.section_pos;
            p.states
                .iter()
                .map(|b| {
                    azalea::BlockPos::new(
                        s.x * 16 + b.pos.x as i32,
                        s.y * 16 + b.pos.y as i32,
                        s.z * 16 + b.pos.z as i32,
                    )
                })
                .collect()
        }
        _ => return,
    };
    let Some(client) = bot.client() else {
        return;
    };
    if bot.view_data.lock().light_radius <= 0 {
        return;
    }
    let _ = actions::guard(|| {
        // the world lock first and on its own, then the view's
        let blocks = crate::view::light::Blocks::around(&client.world(), &changed);
        crate::view::light::relight(&mut bot.view_data.lock(), &blocks, &changed);
    });
}

/// Whether a dimension type has sky light (from the registry the server
/// sent; the Nether has none).
fn dimension_has_sky(bot: &Arc<Bot>, dimension_type: u32) -> bool {
    let Some(client) = bot.client() else {
        return true;
    };
    actions::guard(|| {
        client.with_registry_holder(|r| {
            let (name, data) = r.dimension_type.map.get_index(dimension_type as usize)?;
            match data._extra.get("has_skylight") {
                Some(simdnbt::owned::NbtTag::Byte(b)) => Some(*b != 0),
                Some(simdnbt::owned::NbtTag::Int(b)) => Some(*b != 0),
                _ => Some(!name.to_string().ends_with("the_nether")),
            }
        })
    })
    .ok()
    .flatten()
    .unwrap_or(true)
}

fn handle_packet(bot: &Arc<Bot>, packet: &ClientboundGamePacket) {
    bot.view_data.lock().on_packet(packet);
    let changed = crate::scoreboard::on_packet(bot.account_id, packet);
    crate::donut::on_packet(bot, packet, changed);
    relight_changed_blocks(bot, packet);
    let spawn = match packet {
        ClientboundGamePacket::Login(p) => Some(&p.common),
        ClientboundGamePacket::Respawn(p) => Some(&p.common),
        _ => None,
    };
    if let Some(common) = spawn {
        use azalea::registry::DataRegistry;
        let has_sky = dimension_has_sky(bot, common.dimension_type.protocol_id());
        bot.view_data.lock().has_sky = has_sky;
    }
    match packet {
        ClientboundGamePacket::OpenScreen(p) => {
            let kind = p.menu_type.to_str().to_owned();
            *bot.container_kind.write() = (p.container_id, kind.clone());
            let title = chat::plain(&p.title);
            *bot.pending_gui.lock() = Some((p.container_id, kind, title, Instant::now()));
        }
        ClientboundGamePacket::ContainerSetContent(p) => {
            let ready = bot
                .pending_gui
                .lock()
                .take_if(|(id, ..)| *id == p.container_id);
            if let Some((id, kind, title, _)) = ready {
                announce_gui(bot, id, kind, title);
            }
        }
        ClientboundGamePacket::ContainerClose(_) => {
            bot.pending_gui.lock().take();
            bot.emit(BotEvent::GuiClose);
        }
        ClientboundGamePacket::SetTitleText(p) => {
            let text = chat::plain(&p.text);
            if !text.trim().is_empty() {
                bot.log(
                    LineKind::Info,
                    StyledText::plain(format!("[Title] {text}"), 0xE5C07B),
                );
            }
            crate::maintenance::on_message(bot, &text, &chat::translation_keys(&p.text), false);
            bot.emit(BotEvent::Title(text));
        }
        ClientboundGamePacket::SetSubtitleText(p) => {
            let text = chat::plain(&p.text);
            if !text.trim().is_empty() {
                bot.log(
                    LineKind::Info,
                    StyledText::plain(format!("[Subtitle] {text}"), 0xE5C07B),
                );
            }
            crate::maintenance::on_message(bot, &text, &chat::translation_keys(&p.text), false);
            bot.emit(BotEvent::Subtitle(text));
        }
        ClientboundGamePacket::SetActionBarText(p) => {
            let text = chat::plain(&p.text);
            *bot.action_bar.write() = Some((text.clone(), Instant::now()));
            crate::maintenance::on_action_bar(bot, &text);
            bot.emit(BotEvent::ActionBar(text));
        }
        _ => {}
    }
}

fn announce_gui(bot: &Arc<Bot>, id: i32, kind: String, title: String) {
    bot.log(
        LineKind::Info,
        StyledText::plain(
            format!("GUI opened: {title} ({kind}, window {id})"),
            0x9CDCFE,
        ),
    );
    bot.emit(BotEvent::GuiOpen { id, kind, title });
}

/// If a server never sends the contents of a GUI it opened, announce it
/// anyway after a second.
fn flush_stale_gui(bot: &Arc<Bot>) {
    let stale = bot
        .pending_gui
        .lock()
        .take_if(|(.., at)| at.elapsed() > Duration::from_secs(1));
    if let Some((id, kind, title, _)) = stale {
        announce_gui(bot, id, kind, title);
    }
}

/// Ask the server to respawn us (when auto-respawn is off).
pub fn respawn(client: &Client) {
    client.ecs.write().write_message(PerformRespawnEvent {
        entity: client.entity,
    });
}
