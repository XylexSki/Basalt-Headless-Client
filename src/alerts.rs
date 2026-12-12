//! Alerts: a Discord webhook message (and optionally a toast in the app) when
//! a bot is disconnected, kicked, dies, or the server goes into maintenance.
//!
//! How it fits together:
//!
//! - [`raise`] is called where the event happens (the bot's session loop, the
//!   maintenance poller, the DonutSMP tracker). It checks the settings, lets
//!   the [`Gate`] drop repeats of the same thing, queues a toast and hands the
//!   alert to the dispatcher.
//! - The dispatcher is one task. It gathers the alerts of a short moment into
//!   one message (a server restart drops every bot at once), builds the
//!   payload with [`build_payload`] and posts it, waiting when Discord says
//!   it's being sent too much.
//! - Nothing is sent while no webhook is set. A failed delivery is logged
//!   (never with the webhook URL, which is a secret) and never affects bots.
//!
//! Pings: only the user set in the settings can be pinged. Every message
//! carries `allowed_mentions` with an empty `parse` list, plus that one user
//! ID when the alert pings, so text from a server (a kick reason, a death
//! message) can't ping anyone, whatever it contains.
//!
//! Reference: Discord's developer documentation, "Execute Webhook",
//! "Allowed Mentions Object", "Embed Object" (and its limits) and "Rate
//! Limits".

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{LazyLock, OnceLock},
    time::{Duration, Instant},
};

use parking_lot::Mutex;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::{
    bot::Bot,
    config::{AlertSettings, ConfigStore},
};

/// Alerts that arrive within this time of each other go out as one message.
const BATCH_WINDOW: Duration = Duration::from_millis(1500);
/// At most this many alerts are put in one message (the rest follow).
const MAX_BATCH: usize = 40;
/// Embeds per message: Discord allows 10 and 6000 characters over all of
/// them; with the per-field limits below, 8 always fit.
const MAX_EMBEDS: usize = 8;
const MAX_TITLE: usize = 200;
const MAX_DESCRIPTION: usize = 350;
const MAX_FOOTER: usize = 80;
const MAX_HEADER: usize = 64;
const MAX_CONTENT: usize = 1500;
/// Two alerts of one kind for one account are never closer together than this.
const MIN_GAP: Duration = Duration::from_secs(2);
/// The longest Discord is waited for when it rate limits a message.
const MAX_RETRY_WAIT: Duration = Duration::from_secs(30);

// ---------------------------------------------------------------------------
// Alerts
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AlertKind {
    /// The connection was lost or couldn't be made.
    Disconnect,
    /// The server closed the connection with a reason.
    Kick,
    Death,
    /// The account is being held out of the game (see [`crate::maintenance`]).
    Maintenance,
    MaintenanceOver,
    /// A tracked account stopped earning (DonutSMP page).
    Idle,
    /// The "send a test alert" button.
    Test,
}

impl AlertKind {
    pub fn label(self) -> &'static str {
        match self {
            AlertKind::Disconnect => "Disconnected",
            AlertKind::Kick => "Kicked",
            AlertKind::Death => "Died",
            AlertKind::Maintenance => "Server maintenance",
            AlertKind::MaintenanceOver => "Maintenance over",
            AlertKind::Idle => "Not earning",
            AlertKind::Test => "Test alert",
        }
    }

    /// The embed's side color when the settings don't set one.
    fn color(self) -> u32 {
        match self {
            AlertKind::Disconnect => 0xE5484D,
            AlertKind::Kick => 0xD6409F,
            AlertKind::Death => 0x8B1A1A,
            AlertKind::Maintenance => 0xF5A524,
            AlertKind::MaintenanceOver => 0x30A46C,
            AlertKind::Idle => 0x889096,
            AlertKind::Test => 0x3E63DD,
        }
    }

    /// Something went wrong (shown as a warning toast).
    fn is_bad(self) -> bool {
        !matches!(self, AlertKind::MaintenanceOver | AlertKind::Test)
    }

    fn enabled(self, s: &AlertSettings) -> bool {
        match self {
            AlertKind::Disconnect => s.on_disconnect,
            AlertKind::Kick => s.on_kick,
            AlertKind::Death => s.on_death,
            AlertKind::Maintenance | AlertKind::MaintenanceOver => s.on_maintenance,
            AlertKind::Idle | AlertKind::Test => true,
        }
    }

    fn pings(self, s: &AlertSettings) -> bool {
        match self {
            AlertKind::Disconnect => s.ping_on_disconnect,
            AlertKind::Kick => s.ping_on_kick,
            AlertKind::Death => s.ping_on_death,
            AlertKind::Maintenance | AlertKind::MaintenanceOver => s.ping_on_maintenance,
            AlertKind::Idle => false,
            AlertKind::Test => true,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Alert {
    pub kind: AlertKind,
    /// The Basalt account (what repeats are counted per).
    pub account: Uuid,
    pub username: String,
    /// The player's Minecraft UUID, if known (for `{uuid}` in image URLs).
    pub player_uuid: Option<Uuid>,
    pub server: String,
    /// The reason, death message, ... (may be empty).
    pub detail: String,
}

impl Alert {
    /// One line for toasts and the log.
    pub fn summary(&self) -> String {
        let what = match self.kind {
            AlertKind::Disconnect => "disconnected",
            AlertKind::Kick => "was kicked",
            AlertKind::Death => "died",
            AlertKind::Maintenance => "is in server maintenance",
            AlertKind::MaintenanceOver => "is out of maintenance",
            AlertKind::Idle => "isn't earning",
            AlertKind::Test => "test alert",
        };
        let detail = self.detail.trim();
        if detail.is_empty() {
            format!("{} {what}", self.username)
        } else {
            format!("{} {what}: {}", self.username, truncate(detail, 160))
        }
    }
}

// ---------------------------------------------------------------------------
// Repeats
// ---------------------------------------------------------------------------

/// Decides which alerts are worth sending, so one event (or one outage) is
/// one alert:
///
/// - While an account is down, further failed connection attempts say
///   nothing, and each kick reason is reported once. [`Gate::back_online`]
///   (a successful login) ends that.
/// - Otherwise the same alert for the same account isn't repeated within
///   `repeat_after`, and two alerts of one kind are at least [`MIN_GAP`] apart.
#[derive(Default)]
pub struct Gate {
    last: HashMap<(Uuid, AlertKind), (String, Instant)>,
    down: HashMap<Uuid, HashSet<String>>,
}

/// Reasons that only differ in numbers ("try again in 4 seconds") are the same.
fn reason_key(detail: &str) -> String {
    let mut out = String::with_capacity(detail.len());
    let mut last_digit = false;
    for c in detail.trim().chars().flat_map(char::to_lowercase) {
        if c.is_ascii_digit() {
            if !last_digit {
                out.push('#');
            }
            last_digit = true;
        } else {
            last_digit = false;
            out.push(c);
        }
    }
    out
}

impl Gate {
    pub fn allow(&mut self, alert: &Alert, now: Instant, repeat_after: Duration) -> bool {
        let key = reason_key(&alert.detail);
        match alert.kind {
            AlertKind::Test => true,
            AlertKind::Disconnect | AlertKind::Kick => {
                let seen = self.down.entry(alert.account).or_default();
                if alert.kind == AlertKind::Disconnect && !seen.is_empty() {
                    // already reported as down: reconnect attempts that fail
                    // are the same outage
                    return false;
                }
                seen.insert(format!("{:?}:{key}", alert.kind))
            }
            kind => {
                let slot = (alert.account, kind);
                if let Some((last_key, at)) = self.last.get(&slot) {
                    let since = now.saturating_duration_since(*at);
                    if since < MIN_GAP || (*last_key == key && since < repeat_after) {
                        return false;
                    }
                }
                self.last.insert(slot, (key, now));
                true
            }
        }
    }

    /// The account logged in again: the next disconnect or kick is news.
    pub fn back_online(&mut self, account: Uuid) {
        self.down.remove(&account);
    }
}

static GATE: LazyLock<Mutex<Gate>> = LazyLock::new(Default::default);

/// Tell the alerts that an account is connected again.
pub fn back_online(account: Uuid) {
    GATE.lock().back_online(account);
}

// ---------------------------------------------------------------------------
// Toasts and delivery status (read by the UI)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Toast {
    pub text: String,
    pub bad: bool,
}

static TOASTS: LazyLock<Mutex<VecDeque<Toast>>> = LazyLock::new(Default::default);

/// Take the toasts queued since the last call (the app shows them).
pub fn drain_toasts() -> Vec<Toast> {
    TOASTS.lock().drain(..).collect()
}

fn queue_toast(alert: &Alert) {
    let mut q = TOASTS.lock();
    q.push_back(Toast {
        text: alert.summary(),
        bad: alert.kind.is_bad(),
    });
    let len = q.len();
    if len > 50 {
        q.drain(0..len - 50);
    }
}

/// How the last delivery to Discord went, for the settings page.
#[derive(Clone, Debug, Default)]
pub struct Status {
    /// When a message was last delivered (local time).
    pub last_ok: Option<String>,
    /// The last failure, if it happened after the last success.
    pub last_error: Option<String>,
}

static STATUS: LazyLock<Mutex<Status>> = LazyLock::new(Default::default);

pub fn status() -> Status {
    STATUS.lock().clone()
}

fn record(result: &Result<(), SendError>) {
    let mut s = STATUS.lock();
    match result {
        Ok(()) => {
            s.last_ok = Some(crate::util::local_time_now());
            s.last_error = None;
        }
        Err(e) => s.last_error = Some(e.to_string()),
    }
}

// ---------------------------------------------------------------------------
// Raising alerts
// ---------------------------------------------------------------------------

/// Raise an alert for a bot. Does nothing when that kind of alert is off or
/// it repeats one that was just sent.
pub fn raise(bot: &Bot, kind: AlertKind, detail: impl Into<String>) {
    let player_uuid = bot
        .store
        .read()
        .account(bot.account_id)
        .and_then(|a| a.uuid);
    raise_alert(
        &bot.store,
        Alert {
            kind,
            account: bot.account_id,
            username: bot.username(),
            player_uuid,
            server: bot.settings.read().server.clone(),
            detail: detail.into(),
        },
    );
}

/// Like [`raise`], for code that has no bot at hand.
pub fn raise_alert(store: &ConfigStore, alert: Alert) {
    let settings = store.read().settings.alerts.clone();
    if !alert.kind.enabled(&settings) {
        return;
    }
    let repeat_after = Duration::from_secs(settings.repeat_after_secs as u64);
    if !GATE.lock().allow(&alert, Instant::now(), repeat_after) {
        return;
    }
    tracing::info!("alert: {}", alert.summary());
    if settings.toasts {
        queue_toast(&alert);
    }
    if settings.webhook_url.trim().is_empty() {
        return; // no webhook: alerts stay in the app
    }
    enqueue(store.clone(), alert);
}

struct Outgoing {
    store: ConfigStore,
    alert: Alert,
}

static QUEUE: OnceLock<mpsc::Sender<Outgoing>> = OnceLock::new();

fn enqueue(store: ConfigStore, alert: Alert) {
    let tx = QUEUE.get_or_init(|| {
        let (tx, rx) = mpsc::channel(256);
        crate::runtime::spawn(dispatch(rx));
        tx
    });
    if tx.try_send(Outgoing { store, alert }).is_err() {
        tracing::warn!("too many Discord alerts are waiting to be sent; dropping one");
    }
}

/// The one task that talks to Discord: alerts are sent in order, a moment's
/// worth per message.
async fn dispatch(mut rx: mpsc::Receiver<Outgoing>) {
    while let Some(first) = rx.recv().await {
        let store = first.store.clone();
        let mut batch = vec![first.alert];
        let deadline = tokio::time::Instant::now() + BATCH_WINDOW;
        while batch.len() < MAX_BATCH {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Some(next)) => batch.push(next.alert),
                _ => break,
            }
        }
        let settings = store.read().settings.alerts.clone();
        let result = send(&settings, &batch).await;
        if let Err(e) = &result {
            tracing::warn!(
                "couldn't send {} to Discord: {e}",
                if batch.len() == 1 {
                    "an alert".to_owned()
                } else {
                    format!("{} alerts", batch.len())
                }
            );
        }
        record(&result);
    }
}

/// Send a test alert now and report how it went (the settings page's button
/// and `basalt-cli alerts --test`).
pub async fn send_test(store: &ConfigStore) -> Result<(), SendError> {
    let settings = store.read().settings.alerts.clone();
    let alert = Alert {
        kind: AlertKind::Test,
        account: Uuid::nil(),
        username: "Basalt".into(),
        player_uuid: None,
        server: "example.server".into(),
        detail: "If you can read this, alerts are set up.".into(),
    };
    let result = send(&settings, &[alert]).await;
    record(&result);
    result
}

// ---------------------------------------------------------------------------
// The webhook and the user to ping
// ---------------------------------------------------------------------------

/// Why an alert didn't reach Discord. Never contains the webhook URL.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum SendError {
    #[error("no Discord webhook is set")]
    NotConfigured,
    #[error("the webhook URL isn't valid: {0}")]
    InvalidUrl(String),
    #[error("couldn't reach Discord: {0}")]
    Network(String),
    #[error("Discord refused the message (HTTP {status}): {message}")]
    Http { status: u16, message: String },
    #[error("Discord is rate limiting this webhook; the alert wasn't sent")]
    RateLimited,
}

/// Check a Discord webhook URL and return the URL to post to. Only Discord's
/// own hosts over https are accepted, so the secret in it is never sent
/// anywhere else.
pub fn webhook_endpoint(input: &str) -> Result<url::Url, SendError> {
    let input = input.trim();
    if input.is_empty() {
        return Err(SendError::NotConfigured);
    }
    let bad = |why: &str| SendError::InvalidUrl(why.to_owned());
    let mut url = url::Url::parse(input).map_err(|_| bad("it isn't a URL"))?;
    if url.scheme() != "https" {
        return Err(bad("it must start with https://"));
    }
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    const HOSTS: [&str; 6] = [
        "discord.com",
        "ptb.discord.com",
        "canary.discord.com",
        "discordapp.com",
        "ptb.discordapp.com",
        "canary.discordapp.com",
    ];
    if !HOSTS.contains(&host.as_str()) {
        return Err(bad("it isn't a discord.com webhook URL"));
    }
    if !url.username().is_empty() || url.password().is_some() || url.port().is_some() {
        return Err(bad("it isn't a discord.com webhook URL"));
    }
    // /api/webhooks/<id>/<token> or /api/v10/webhooks/<id>/<token>
    let parts: Vec<&str> = url.path().trim_matches('/').split('/').collect();
    let rest = match parts.as_slice() {
        ["api", "webhooks", rest @ ..] => rest,
        ["api", v, "webhooks", rest @ ..]
            if v.len() > 1 && v.starts_with('v') && v[1..].bytes().all(|b| b.is_ascii_digit()) =>
        {
            rest
        }
        _ => return Err(bad("it should look like https://discord.com/api/webhooks/…")),
    };
    let [id, token] = rest else {
        return Err(bad("it should end with the webhook's ID and token"));
    };
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) || token.is_empty() {
        return Err(bad("it should end with the webhook's ID and token"));
    }
    // keep a thread_id; `wait` makes Discord report a message it didn't save
    let thread: Option<String> = url
        .query_pairs()
        .find(|(k, _)| k == "thread_id")
        .map(|(_, v)| v.into_owned())
        .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()));
    url.set_fragment(None);
    url.set_query(None);
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("wait", "true");
        if let Some(thread) = &thread {
            q.append_pair("thread_id", thread);
        }
    }
    Ok(url)
}

/// A Discord user ID from what was typed in the settings: the digits of
/// `123…`, `<@123…>` or `@123…`. `None` if it isn't an ID (then nobody is
/// pinged).
pub fn mention_id(input: &str) -> Option<String> {
    let id = input
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim_start_matches('@')
        .trim_start_matches('!')
        .trim();
    // snowflakes are 17 to 20 digits today; allow a little either side
    ((15..=22).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit()))
        .then(|| id.to_owned())
}

// ---------------------------------------------------------------------------
// The message
// ---------------------------------------------------------------------------

fn truncate(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// Text that came from a server or an account name, made harmless for a
/// Discord message: an `@` can't start a mention (`allowed_mentions` already
/// stops the ping; this also stops it looking like one), and there are no
/// control characters or legacy color codes.
fn defuse(text: &str) -> String {
    let text = crate::chat::strip_legacy(text);
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        match c {
            '@' => out.push_str("@\u{200B}"),
            '\n' => out.push('\n'),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// An http(s) URL for an image, with the placeholders filled in.
fn image_url(template: &str, values: &[(&str, String)]) -> Option<String> {
    let mut url = template.trim().to_owned();
    if url.is_empty() {
        return None;
    }
    for (name, value) in values {
        // only the plain parts of a value go into a URL
        let safe: String = value
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            .collect();
        url = url.replace(&format!("{{{name}}}"), &safe);
    }
    let parsed = url::Url::parse(&url).ok()?;
    matches!(parsed.scheme(), "http" | "https").then_some(url)
}

fn fill(template: &str, values: &[(&str, String)]) -> String {
    let mut out = template.to_owned();
    for (name, value) in values {
        out = out.replace(&format!("{{{name}}}"), value);
    }
    // tidy lines a missing value left empty
    out.lines()
        .map(str::trim_end)
        .filter(|l| !l.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// `#RRGGBB` (or `RRGGBB`, `0xRRGGBB`) as a number.
pub fn parse_color(text: &str) -> Option<u32> {
    let hex = text
        .trim()
        .trim_start_matches('#')
        .trim_start_matches("0x")
        .trim_start_matches("0X");
    (hex.len() == 6)
        .then(|| u32::from_str_radix(hex, 16).ok())
        .flatten()
}

/// Alerts that say the same thing about several accounts become one entry.
struct Group<'a> {
    kind: AlertKind,
    server: &'a str,
    detail: &'a str,
    first: &'a Alert,
    names: Vec<&'a str>,
}

fn group(alerts: &[Alert]) -> Vec<Group<'_>> {
    let mut groups: Vec<Group> = Vec::new();
    for a in alerts {
        let key = reason_key(&a.detail);
        match groups
            .iter_mut()
            .find(|g| g.kind == a.kind && g.server == a.server && reason_key(g.detail) == key)
        {
            Some(g) => {
                if !g.names.contains(&a.username.as_str()) {
                    g.names.push(&a.username);
                }
            }
            None => groups.push(Group {
                kind: a.kind,
                server: &a.server,
                detail: &a.detail,
                first: a,
                names: vec![&a.username],
            }),
        }
    }
    groups
}

/// The JSON body for Discord's "Execute Webhook" for these alerts.
///
/// `allowed_mentions` always has an empty `parse` list, and lists the
/// configured user only when one of the alerts pings: no text in the message
/// can ping anyone else.
pub fn build_payload(settings: &AlertSettings, alerts: &[Alert], timestamp: &str) -> Value {
    let style = &settings.style;
    let groups = group(alerts);
    let ping = mention_id(&settings.mention_user_id)
        .filter(|_| alerts.iter().any(|a| a.kind.pings(settings)));

    let values_for = |g: &Group| -> Vec<(&'static str, String)> {
        let names: Vec<String> = g.names.iter().map(|n| defuse(n)).collect();
        let shown = if names.len() > 12 {
            format!("{} and {} more", names[..12].join(", "), names.len() - 12)
        } else {
            names.join(", ")
        };
        vec![
            ("event", g.kind.label().to_owned()),
            ("account", shown),
            ("count", g.names.len().to_string()),
            ("server", defuse(g.server)),
            ("detail", defuse(g.detail)),
            (
                "uuid",
                g.first
                    .player_uuid
                    .map(|u| u.to_string())
                    .unwrap_or_default(),
            ),
            ("time", crate::util::local_time_now()),
        ]
    };

    let mut content = String::new();
    if let Some(id) = &ping {
        content.push_str(&format!("<@{id}>"));
    }
    let mut embeds: Vec<Value> = Vec::new();
    let mut plain_lines: Vec<String> = Vec::new();
    for (i, g) in groups.iter().enumerate() {
        let values = values_for(g);
        if i == 0 {
            let message = fill(&style.message, &values);
            if !message.is_empty() {
                if !content.is_empty() {
                    content.push(' ');
                }
                content.push_str(&message);
            }
        }
        if !style.embed {
            let title = fill(&style.title, &values);
            let description = fill(&style.description, &values).replace('\n', " · ");
            plain_lines.push(
                [title, description]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(": "),
            );
            continue;
        }
        if embeds.len() == MAX_EMBEDS {
            continue;
        }
        let mut embed = serde_json::Map::new();
        let title = truncate(&fill(&style.title, &values), MAX_TITLE);
        if !title.is_empty() {
            embed.insert("title".into(), title.into());
        }
        let mut description = truncate(&fill(&style.description, &values), MAX_DESCRIPTION);
        if embeds.len() + 1 == MAX_EMBEDS && groups.len() > MAX_EMBEDS {
            description.push_str(&format!(
                "\n…and {} more alerts",
                groups.len() - MAX_EMBEDS
            ));
        }
        if !description.is_empty() {
            embed.insert("description".into(), description.into());
        }
        embed.insert(
            "color".into(),
            parse_color(&style.color).unwrap_or(g.kind.color()).into(),
        );
        let header = truncate(&fill(&style.header, &values), MAX_HEADER);
        if !header.is_empty() {
            let mut author = serde_json::Map::new();
            author.insert("name".into(), header.into());
            if let Some(icon) = image_url(&style.header_icon_url, &values) {
                author.insert("icon_url".into(), icon.into());
            }
            embed.insert("author".into(), author.into());
        }
        let footer = truncate(&fill(&style.footer, &values), MAX_FOOTER);
        if !footer.is_empty() {
            let mut f = serde_json::Map::new();
            f.insert("text".into(), footer.into());
            if let Some(icon) = image_url(&style.footer_icon_url, &values) {
                f.insert("icon_url".into(), icon.into());
            }
            embed.insert("footer".into(), f.into());
        }
        if let Some(url) = image_url(&style.image_url, &values) {
            embed.insert("image".into(), json!({ "url": url }));
        }
        if let Some(url) = image_url(&style.thumbnail_url, &values) {
            embed.insert("thumbnail".into(), json!({ "url": url }));
        }
        if style.timestamp && !timestamp.is_empty() {
            embed.insert("timestamp".into(), timestamp.into());
        }
        embeds.push(embed.into());
    }
    if !plain_lines.is_empty() {
        if !content.is_empty() {
            content.push('\n');
        }
        content.push_str(&plain_lines.join("\n"));
    }

    let mut payload = serde_json::Map::new();
    let content = truncate(&content, MAX_CONTENT);
    if !content.is_empty() {
        payload.insert("content".into(), content.into());
    } else if embeds.is_empty() {
        // a message needs something in it
        payload.insert("content".into(), alerts_fallback(alerts).into());
    }
    if !embeds.is_empty() {
        payload.insert("embeds".into(), embeds.into());
    }
    let username = truncate(&style.username, 80);
    if !username.is_empty() {
        payload.insert("username".into(), username.into());
    }
    if let Some(avatar) = image_url(&style.avatar_url, &[]) {
        payload.insert("avatar_url".into(), avatar.into());
    }
    payload.insert(
        "allowed_mentions".into(),
        match &ping {
            Some(id) => json!({ "parse": [], "users": [id] }),
            None => json!({ "parse": [] }),
        },
    );
    payload.into()
}

fn alerts_fallback(alerts: &[Alert]) -> String {
    truncate(
        &alerts
            .iter()
            .map(|a| defuse(&a.summary()))
            .collect::<Vec<_>>()
            .join("\n"),
        MAX_CONTENT,
    )
}

// ---------------------------------------------------------------------------
// Delivery
// ---------------------------------------------------------------------------

fn http() -> Result<reqwest::Client, SendError> {
    reqwest::Client::builder()
        .user_agent(concat!("Basalt/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| SendError::Network(e.without_url().to_string()))
}

async fn send(settings: &AlertSettings, alerts: &[Alert]) -> Result<(), SendError> {
    let endpoint = webhook_endpoint(&settings.webhook_url)?;
    let timestamp = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let payload = build_payload(settings, alerts, &timestamp);
    post(&http()?, &endpoint, &payload).await
}

/// Discord's own words for an error, without anything of the webhook in them.
fn error_message(body: &str, endpoint: &url::Url) -> String {
    let message = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            let message = v.get("message")?.as_str()?.to_owned();
            Some(match v.get("code").and_then(|c| c.as_i64()) {
                Some(code) => format!("{message} (code {code})"),
                None => message,
            })
        })
        .unwrap_or_else(|| "no details".to_owned());
    redact(&truncate(&message, 200), endpoint)
}

/// Remove the webhook's ID and token from a text, should they ever be in it.
fn redact(text: &str, endpoint: &url::Url) -> String {
    let mut out = text.to_owned();
    // the last two parts of the path: the webhook's ID and its token
    for part in endpoint.path().rsplit('/').filter(|p| !p.is_empty()).take(2) {
        out = out.replace(part, "…");
    }
    out
}

/// Post a payload, waiting and trying again when Discord rate limits it or
/// has a server error. `endpoint` is only ever a checked webhook URL (or a
/// local test server).
async fn post(http: &reqwest::Client, endpoint: &url::Url, payload: &Value) -> Result<(), SendError> {
    const ATTEMPTS: usize = 3;
    let mut last = SendError::RateLimited;
    for attempt in 0..ATTEMPTS {
        let res = match http.post(endpoint.clone()).json(payload).send().await {
            Ok(res) => res,
            Err(e) => {
                // reqwest puts the URL (with the token) in its errors
                last = SendError::Network(redact(&e.without_url().to_string(), endpoint));
                if attempt + 1 < ATTEMPTS {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
                continue;
            }
        };
        let status = res.status();
        if status.is_success() {
            return Ok(());
        }
        let retry_header = res
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<f64>().ok());
        let body = res.text().await.unwrap_or_default();
        if status.as_u16() == 429 {
            last = SendError::RateLimited;
            let secs = serde_json::from_str::<Value>(&body)
                .ok()
                .and_then(|v| v.get("retry_after")?.as_f64())
                .or(retry_header)
                .unwrap_or(2.0);
            let wait = Duration::from_secs_f64(secs.clamp(0.1, 3600.0));
            if wait > MAX_RETRY_WAIT || attempt + 1 == ATTEMPTS {
                return Err(SendError::RateLimited);
            }
            tokio::time::sleep(wait).await;
            continue;
        }
        last = SendError::Http {
            status: status.as_u16(),
            message: error_message(&body, endpoint),
        };
        if status.is_server_error() && attempt + 1 < ATTEMPTS {
            tokio::time::sleep(Duration::from_secs(2)).await;
            continue;
        }
        break;
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    const USER: &str = "80351110224678912";

    fn settings() -> AlertSettings {
        AlertSettings {
            webhook_url: "https://discord.com/api/webhooks/123456789012345678/tok-EN_value".into(),
            mention_user_id: USER.into(),
            ..Default::default()
        }
    }

    fn alert(kind: AlertKind, name: &str, detail: &str) -> Alert {
        Alert {
            kind,
            account: Uuid::from_u128(name.bytes().fold(7u128, |h, b| h * 131 + b as u128)),
            username: name.into(),
            player_uuid: Some(Uuid::from_u128(7)),
            server: "play.example.net".into(),
            detail: detail.into(),
        }
    }

    #[test]
    fn webhook_urls_are_checked() {
        let ok = webhook_endpoint("  https://discord.com/api/webhooks/123/abc-DEF_1  ").unwrap();
        assert_eq!(
            ok.as_str(),
            "https://discord.com/api/webhooks/123/abc-DEF_1?wait=true"
        );
        // versioned path, other Discord hosts, and a thread
        let ok = webhook_endpoint(
            "https://canary.discord.com/api/v10/webhooks/123/abc?thread_id=456&wait=false&x=1",
        )
        .unwrap();
        assert_eq!(ok.query(), Some("wait=true&thread_id=456"));
        assert!(webhook_endpoint("https://discordapp.com/api/webhooks/1/t").is_ok());

        assert_eq!(webhook_endpoint("   "), Err(SendError::NotConfigured));
        for bad in [
            "http://discord.com/api/webhooks/123/abc",
            "https://example.com/api/webhooks/123/abc",
            "https://discord.com.evil.example/api/webhooks/123/abc",
            "https://user@discord.com/api/webhooks/123/abc",
            "https://discord.com:8443/api/webhooks/123/abc",
            "https://discord.com/api/webhooks/123",
            "https://discord.com/api/webhooks/abc/def",
            "https://discord.com/channels/1/2",
            "not a url",
        ] {
            let err = webhook_endpoint(bad).unwrap_err();
            assert!(matches!(err, SendError::InvalidUrl(_)), "{bad}: {err:?}");
            // the message never repeats the URL
            assert!(!err.to_string().contains("abc"), "{err}");
        }
    }

    #[test]
    fn user_ids_are_normalised() {
        assert_eq!(mention_id(USER).as_deref(), Some(USER));
        assert_eq!(mention_id(&format!("<@{USER}>")).as_deref(), Some(USER));
        assert_eq!(mention_id(&format!(" <@!{USER}> ")).as_deref(), Some(USER));
        assert_eq!(mention_id(&format!("@{USER}")).as_deref(), Some(USER));
        for bad in ["", "everyone", "@everyone", "<@&80351110224678912>", "12345", "8035111022467891x"] {
            assert_eq!(mention_id(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_the_configured_user_can_be_pinged() {
        let s = settings();
        // a kick reason trying to ping everyone, a role and another user
        let a = alert(
            AlertKind::Kick,
            "Steve",
            "@everyone <@&111111111111111111> <@222222222222222222> bye",
        );
        let p = build_payload(&s, std::slice::from_ref(&a), "2026-01-01T00:00:00Z");
        assert_eq!(
            p["allowed_mentions"],
            json!({ "parse": [], "users": [USER] })
        );
        // the ping is the configured user's mention, in the content
        assert_eq!(p["content"], format!("<@{USER}>"));
        // server text can't even look like a mention
        let text = p.to_string();
        assert!(!text.contains("@everyone"), "{text}");
        assert!(!text.contains("<@&111"), "{text}");
        assert!(!text.contains("<@222"), "{text}");

        // an alert that doesn't ping lists no user at all
        let death = alert(AlertKind::Death, "Steve", "fell");
        let p = build_payload(&s, &[death], "");
        assert_eq!(p["allowed_mentions"], json!({ "parse": [] }));
        assert!(p.get("content").is_none(), "{p}");

        // no (or a bad) user ID: nobody is pinged, whatever the toggles say
        for id in ["", "@everyone", "<@&80351110224678912>"] {
            let s = AlertSettings {
                mention_user_id: id.into(),
                ..settings()
            };
            let p = build_payload(&s, std::slice::from_ref(&a), "");
            assert_eq!(p["allowed_mentions"], json!({ "parse": [] }), "{id}");
            assert!(p.get("content").is_none(), "no ping in the content: {p}");
        }

        // a template that mentions someone else still can't ping them
        let mut s = settings();
        s.style.message = "<@999999999999999999> look".into();
        let p = build_payload(&s, &[a], "");
        assert_eq!(p["allowed_mentions"]["users"], json!([USER]));
        assert_eq!(p["allowed_mentions"]["parse"], json!([]));
    }

    #[test]
    fn embeds_follow_the_style() {
        let mut s = settings();
        s.style.username = "Bot watch".into();
        s.style.avatar_url = "https://example.com/a.png".into();
        s.style.header = "My farm".into();
        s.style.header_icon_url = "https://example.com/h.png".into();
        s.style.footer = "{server} · {count} account".into();
        s.style.footer_icon_url = "https://example.com/f.png".into();
        s.style.image_url = "https://example.com/big.png".into();
        s.style.thumbnail_url = "https://example.com/head/{uuid}.png".into();
        s.style.color = "#12ab34".into();
        let a = alert(AlertKind::Disconnect, "Steve", "Timed out");
        let p = build_payload(&s, &[a], "2026-01-01T00:00:00Z");
        assert_eq!(p["username"], "Bot watch");
        assert_eq!(p["avatar_url"], "https://example.com/a.png");
        let e = &p["embeds"][0];
        assert_eq!(e["title"], "Disconnected");
        assert_eq!(e["description"], "Steve\nTimed out");
        assert_eq!(e["color"], 0x12AB34);
        assert_eq!(e["author"], json!({ "name": "My farm", "icon_url": "https://example.com/h.png" }));
        assert_eq!(
            e["footer"],
            json!({ "text": "play.example.net · 1 account", "icon_url": "https://example.com/f.png" })
        );
        assert_eq!(e["image"]["url"], "https://example.com/big.png");
        assert_eq!(
            e["thumbnail"]["url"],
            "https://example.com/head/00000000-0000-0000-0000-000000000007.png"
        );
        assert_eq!(e["timestamp"], "2026-01-01T00:00:00Z");

        // images that aren't http(s) are left out, and so is an empty footer
        s.style.image_url = "file:///etc/passwd".into();
        s.style.thumbnail_url = "javascript:alert(1)".into();
        s.style.footer = String::new();
        s.style.timestamp = false;
        let p = build_payload(&s, &[alert(AlertKind::Death, "Alex", "")], "2026-01-01T00:00:00Z");
        let e = &p["embeds"][0];
        assert!(e.get("image").is_none() && e.get("thumbnail").is_none(), "{e}");
        assert!(e.get("footer").is_none() && e.get("timestamp").is_none(), "{e}");
        // an empty detail leaves no empty line
        assert_eq!(e["description"], "Alex");

        // plain text instead of an embed
        s.style.embed = false;
        let p = build_payload(&s, &[alert(AlertKind::Kick, "Alex", "Banned")], "");
        assert!(p.get("embeds").is_none());
        assert_eq!(p["content"], format!("<@{USER}>\nKicked: Alex · Banned"));
    }

    #[test]
    fn many_accounts_share_one_embed_and_limits_hold() {
        let s = settings();
        // 30 accounts dropped by the same restart
        let alerts: Vec<Alert> = (0..30)
            .map(|i| alert(AlertKind::Disconnect, &format!("Bot_{i}"), "Server closed"))
            .collect();
        let p = build_payload(&s, &alerts, "");
        let embeds = p["embeds"].as_array().unwrap();
        assert_eq!(embeds.len(), 1);
        let d = embeds[0]["description"].as_str().unwrap();
        assert!(d.contains("Bot_0, Bot_1") && d.contains("and 18 more"), "{d}");

        // many different alerts: never more embeds or text than Discord takes
        let long = "x".repeat(5000);
        let alerts: Vec<Alert> = (0..30)
            .map(|i| alert(AlertKind::Kick, &format!("Bot_{i}"), &format!("{long} {}", "y".repeat(i + 1))))
            .collect();
        let p = build_payload(&s, &alerts, "");
        let embeds = p["embeds"].as_array().unwrap();
        assert_eq!(embeds.len(), MAX_EMBEDS);
        let total: usize = embeds
            .iter()
            .map(|e| {
                ["title", "description"]
                    .iter()
                    .map(|k| e[k].as_str().unwrap_or_default().chars().count())
                    .sum::<usize>()
                    + e["footer"]["text"].as_str().unwrap_or_default().chars().count()
                    + e["author"]["name"].as_str().unwrap_or_default().chars().count()
            })
            .sum();
        assert!(total <= 6000, "{total}");
        assert!(
            embeds.last().unwrap()["description"]
                .as_str()
                .unwrap()
                .contains("more alerts")
        );
    }

    fn at(base: Instant, secs: u64) -> Instant {
        base + Duration::from_secs(secs)
    }

    #[test]
    fn repeats_are_dropped() {
        let repeat = Duration::from_secs(300);
        let t0 = Instant::now();
        let mut gate = Gate::default();

        // one outage: the disconnect is reported, failed reconnects aren't
        let lost = alert(AlertKind::Disconnect, "Steve", "Connection closed");
        assert!(gate.allow(&lost, t0, repeat));
        let failed = alert(AlertKind::Disconnect, "Steve", "Connection failed: timed out");
        assert!(!gate.allow(&failed, at(t0, 5), repeat));
        assert!(!gate.allow(&failed, at(t0, 4000), repeat));
        // a kick during the outage is news once per reason (numbers aside)
        let kick = alert(AlertKind::Kick, "Steve", "Reconnecting too fast, wait 4 seconds");
        let kick2 = alert(AlertKind::Kick, "Steve", "Reconnecting too fast, wait 12 seconds");
        assert!(gate.allow(&kick, at(t0, 10), repeat));
        assert!(!gate.allow(&kick2, at(t0, 20), repeat));
        assert!(gate.allow(&alert(AlertKind::Kick, "Steve", "You are banned"), at(t0, 30), repeat));
        // another account is its own story
        assert!(gate.allow(&alert(AlertKind::Disconnect, "Alexa", "Connection closed"), t0, repeat));
        // back online: the next disconnect is reported again
        gate.back_online(lost.account);
        assert!(gate.allow(&lost, at(t0, 60), repeat));

        // deaths: the same message isn't repeated within the window, and two
        // deaths are never reported within moments of each other
        let died = alert(AlertKind::Death, "Steve", "Steve fell from a high place");
        assert!(gate.allow(&died, t0, repeat));
        assert!(!gate.allow(&died, at(t0, 30), repeat));
        assert!(!gate.allow(&alert(AlertKind::Death, "Steve", "Steve drowned"), at(t0, 1), repeat));
        assert!(gate.allow(&alert(AlertKind::Death, "Steve", "Steve drowned"), at(t0, 40), repeat));
        assert!(gate.allow(&died, at(t0, 400), repeat));

        // a test alert always goes out
        let test = alert(AlertKind::Test, "Basalt", "");
        assert!(gate.allow(&test, t0, repeat) && gate.allow(&test, t0, repeat));
    }

    #[test]
    fn disabled_kinds_and_missing_webhook() {
        let off = AlertSettings {
            on_death: false,
            ..Default::default()
        };
        assert!(!AlertKind::Death.enabled(&off));
        assert!(AlertKind::Kick.enabled(&off));
        // nothing is configured by default: sending says so instead of failing oddly
        let err = crate::runtime::block_on(send(&AlertSettings::default(), &[])).unwrap_err();
        assert_eq!(err, SendError::NotConfigured);
    }

    // ---- delivery against a local stand-in for Discord ----

    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Serve the given responses in order (status, headers, body) and return
    /// the address and the request bodies that were received.
    fn serve(responses: Vec<(u16, &'static str, &'static str)>) -> (url::Url, std::sync::Arc<Mutex<Vec<String>>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let bodies = std::sync::Arc::new(Mutex::new(Vec::new()));
        let seen = bodies.clone();
        let n = std::sync::Arc::new(AtomicUsize::new(0));
        crate::runtime::spawn(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let (head_end, len) = loop {
                    let read = stream.read(&mut tmp).await.unwrap_or(0);
                    if read == 0 {
                        break (buf.len(), 0);
                    }
                    buf.extend_from_slice(&tmp[..read]);
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..i]).to_lowercase();
                        let len = head
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length:"))
                            .and_then(|v| v.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        break (i + 4, len);
                    }
                };
                while buf.len() < head_end + len {
                    let read = stream.read(&mut tmp).await.unwrap_or(0);
                    if read == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..read]);
                }
                seen.lock()
                    .push(String::from_utf8_lossy(&buf[head_end.min(buf.len())..]).into_owned());
                let i = n.fetch_add(1, Ordering::SeqCst).min(responses.len() - 1);
                let (status, headers, body) = responses[i];
                let reply = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(reply.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });
        let url = url::Url::parse(&format!(
            "http://{addr}/api/webhooks/123456789012345678/SECRET-token-value?wait=true"
        ))
        .unwrap();
        (url, bodies)
    }

    fn test_http() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().build().unwrap()
    }

    #[test]
    fn delivery_waits_out_a_rate_limit() {
        let (url, bodies) = serve(vec![
            (429, "Retry-After: 1\r\n", r#"{"message":"You are being rate limited.","retry_after":0.2,"global":false}"#),
            (200, "", r#"{"id":"1"}"#),
        ]);
        let payload = build_payload(&settings(), &[alert(AlertKind::Kick, "Steve", "bye")], "");
        let started = Instant::now();
        crate::runtime::block_on(post(&test_http(), &url, &payload)).unwrap();
        assert!(started.elapsed() >= Duration::from_millis(150));
        let bodies = bodies.lock();
        assert_eq!(bodies.len(), 2, "sent once, then once more after waiting");
        let sent: Value = serde_json::from_str(&bodies[1]).unwrap();
        assert_eq!(sent["allowed_mentions"]["parse"], json!([]));
    }

    #[test]
    fn delivery_errors_name_no_secrets() {
        // Discord says the webhook is gone
        let (url, bodies) = serve(vec![(404, "", r#"{"message":"Unknown Webhook","code":10015}"#)]);
        let err = crate::runtime::block_on(post(&test_http(), &url, &json!({ "content": "x" })))
            .unwrap_err();
        assert_eq!(
            err,
            SendError::Http {
                status: 404,
                message: "Unknown Webhook (code 10015)".into()
            }
        );
        assert_eq!(bodies.lock().len(), 1, "a refusal isn't retried");

        // an error text that repeats the token is cleaned
        let cleaned = redact("bad token SECRET-token-value for 123456789012345678", &url);
        assert_eq!(cleaned, "bad token … for …");

        // nothing listening: a network error, without the URL or token
        let dead = url::Url::parse("http://127.0.0.1:9/api/webhooks/123456789012345678/SECRET-token-value").unwrap();
        let http = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_millis(300))
            .build()
            .unwrap();
        // (only the first attempt's failure matters here)
        let err = crate::runtime::block_on(async {
            tokio::time::timeout(Duration::from_secs(20), post(&http, &dead, &json!({})))
                .await
                .expect("gives up")
        })
        .unwrap_err();
        let text = err.to_string();
        assert!(matches!(err, SendError::Network(_)), "{err:?}");
        assert!(!text.contains("SECRET") && !text.contains("123456789012345678"), "{text}");
    }
}
