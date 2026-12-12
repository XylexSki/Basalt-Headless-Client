//! Noticing when a server holds an account out of the game for maintenance.
//!
//! Servers don't announce this in a machine-readable way; what an account
//! sees is text. Evidence comes from places the bot already reads:
//!
//! - server messages in chat, titles and kick reasons (not what players
//!   say), and the translation keys of those messages: a keyword such as
//!   `maintenance`, `leave` or `limbo` means the account is in maintenance
//! - the action bar: a keyword such as `queue` means it is **not** (it's
//!   waiting to get in), whatever was seen before
//!
//! The newest evidence decides the state. A poller looks at every account
//! every [`POLL_INTERVAL`] and raises one alert when an account's state
//! changes (into maintenance, or out of it again); polls in between find
//! nothing new and say nothing. A sighting that isn't repeated is forgotten
//! after a while, so the next maintenance is reported again.
//!
//! Matching is by whole words after tidying the text (color codes, case,
//! punctuation, small-caps and full-width letters, s p a c e d letters), so
//! `§c§lMAINTENANCE!` and `ᴍᴀɪɴᴛᴇɴᴀɴᴄᴇ` match but "left the game" or
//! "leaves" don't match `leave`. A message that also has a "not in
//! maintenance" word ("/leave to leave the queue") counts for nothing.

use std::{
    collections::HashMap,
    sync::{Arc, LazyLock},
    time::{Duration, Instant},
};

use parking_lot::Mutex;
use uuid::Uuid;

use crate::{
    alerts::{self, Alert, AlertKind},
    bot::Bot,
    cancel::Cancel,
    config::{ConfigStore, MaintenanceSettings},
};

/// How often every account's state is checked.
pub const POLL_INTERVAL: Duration = Duration::from_secs(10);

// ---------------------------------------------------------------------------
// Reading text
// ---------------------------------------------------------------------------

/// Small-caps and full-width letters servers decorate text with, as ASCII.
fn plain_letter(c: char) -> char {
    match c {
        'ᴀ' => 'a',
        'ʙ' => 'b',
        'ᴄ' => 'c',
        'ᴅ' => 'd',
        'ᴇ' => 'e',
        'ꜰ' => 'f',
        'ɢ' => 'g',
        'ʜ' => 'h',
        'ɪ' => 'i',
        'ᴊ' => 'j',
        'ᴋ' => 'k',
        'ʟ' => 'l',
        'ᴍ' => 'm',
        'ɴ' => 'n',
        'ᴏ' => 'o',
        'ᴘ' => 'p',
        'ǫ' => 'q',
        'ʀ' => 'r',
        'ꜱ' => 's',
        'ᴛ' => 't',
        'ᴜ' => 'u',
        'ᴠ' => 'v',
        'ᴡ' => 'w',
        'ʏ' => 'y',
        'ᴢ' => 'z',
        // full-width forms
        '\u{FF21}'..='\u{FF3A}' => (b'a' + (c as u32 - 0xFF21) as u8) as char,
        '\u{FF41}'..='\u{FF5A}' => (b'a' + (c as u32 - 0xFF41) as u8) as char,
        c => c,
    }
}

/// The words of a text: lowercase, without formatting codes or punctuation.
/// Letters spaced out for decoration ("M A I N T E N A N C E") are one word.
pub fn words(text: &str) -> Vec<String> {
    let text = crate::chat::strip_legacy(text);
    let mut tokens: Vec<String> = Vec::new();
    let mut current = String::new();
    for c in text.chars().map(plain_letter) {
        if c.is_alphanumeric() {
            current.extend(c.to_lowercase());
        } else if !current.is_empty() {
            tokens.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    // join runs of four or more single letters
    let mut out: Vec<String> = Vec::with_capacity(tokens.len());
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut Vec<String>| {
        if run.chars().count() >= 4 {
            out.push(std::mem::take(run));
        } else {
            out.extend(run.drain(..).map(String::from));
        }
    };
    for t in tokens {
        let mut chars = t.chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) if c.is_alphabetic() => run.push(c),
            _ => {
                flush(&mut run, &mut out);
                out.push(t);
            }
        }
    }
    flush(&mut run, &mut out);
    out
}

/// Keywords, each as the words to find next to each other.
#[derive(Debug, Default)]
struct Keywords(Vec<(String, Vec<String>)>);

impl Keywords {
    fn new(list: &[String]) -> Self {
        Self(
            list.iter()
                .map(|k| (k.trim().to_lowercase(), words(k)))
                .filter(|(_, w)| !w.is_empty())
                .collect(),
        )
    }

    /// The first keyword found in these words.
    fn find(&self, text: &[String]) -> Option<&str> {
        self.0
            .iter()
            .find(|(_, phrase)| text.windows(phrase.len()).any(|w| w == phrase.as_slice()))
            .map(|(name, _)| name.as_str())
    }
}

/// The settings, ready for matching.
#[derive(Debug, Default)]
pub struct Rules {
    enabled: bool,
    maintenance: Keywords,
    clear: Keywords,
    forget_after: Option<Duration>,
}

impl Rules {
    pub fn new(settings: &MaintenanceSettings) -> Self {
        Self {
            enabled: settings.enabled,
            maintenance: Keywords::new(&settings.keywords),
            clear: Keywords::new(&settings.clear_keywords),
            forget_after: (settings.forget_after_minutes > 0)
                .then(|| Duration::from_secs(settings.forget_after_minutes as u64 * 60)),
        }
    }
}

/// What a piece of text says about maintenance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Evidence {
    /// It has a maintenance keyword (which one).
    Maintenance(String),
    /// It has a "not in maintenance" keyword (which one).
    Clear(String),
    Nothing,
}

/// A server message, title or kick reason, with the translation keys it was
/// built from. What players say is never evidence.
pub fn read_message(rules: &Rules, text: &str, keys: &[String], from_player: bool) -> Evidence {
    if from_player {
        return Evidence::Nothing;
    }
    let mut all = words(text);
    for key in keys {
        // a separator so a phrase can't span the text and a key
        all.push(String::new());
        all.extend(words(key));
    }
    if rules.clear.find(&all).is_some() {
        // e.g. "/leave to leave the queue": not about maintenance
        return Evidence::Nothing;
    }
    match rules.maintenance.find(&all) {
        Some(k) => Evidence::Maintenance(k.to_owned()),
        None => Evidence::Nothing,
    }
}

/// The action bar: a queue there means the account is waiting to get in.
pub fn read_action_bar(rules: &Rules, text: &str) -> Evidence {
    let all = words(text);
    if let Some(k) = rules.clear.find(&all) {
        return Evidence::Clear(k.to_owned());
    }
    match rules.maintenance.find(&all) {
        Some(k) => Evidence::Maintenance(k.to_owned()),
        None => Evidence::Nothing,
    }
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Nothing was seen either way.
    Unknown,
    Normal,
    Maintenance,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            State::Unknown => "unknown",
            State::Normal => "normal",
            State::Maintenance => "maintenance",
        }
    }
}

/// A change of state found by a poll.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// Into maintenance, with the text that showed it.
    Entered(String),
    /// Out of it again, with the text that showed it.
    Left(String),
}

/// One account's evidence and what was last reported about it.
#[derive(Debug, Default)]
pub struct Detector {
    maintenance: Option<(Instant, String)>,
    clear: Option<(Instant, String)>,
    /// A maintenance alert was raised and no "over" alert since.
    reported: bool,
}

impl Detector {
    pub fn observe(&mut self, evidence: &Evidence, text: &str, now: Instant) {
        let text: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
        match evidence {
            Evidence::Maintenance(_) => self.maintenance = Some((now, text)),
            Evidence::Clear(_) => self.clear = Some((now, text)),
            Evidence::Nothing => {}
        }
    }

    /// What the evidence says now: the newer sighting wins.
    pub fn state(&self) -> State {
        match (&self.maintenance, &self.clear) {
            (None, None) => State::Unknown,
            (Some(_), None) => State::Maintenance,
            (None, Some(_)) => State::Normal,
            (Some((m, _)), Some((c, _))) => {
                if m > c {
                    State::Maintenance
                } else {
                    State::Normal
                }
            }
        }
    }

    /// Compare the state with what was last reported. Returns a change once;
    /// polling again without new evidence returns nothing.
    pub fn poll(&mut self, now: Instant, forget_after: Option<Duration>) -> Option<Change> {
        // a sighting that was never repeated is forgotten quietly, so the
        // next maintenance is reported again
        if let (Some((seen, _)), Some(limit)) = (&self.maintenance, forget_after)
            && self.state() == State::Maintenance
            && now.saturating_duration_since(*seen) > limit
        {
            self.maintenance = None;
            self.reported = false;
        }
        match (self.state(), self.reported) {
            (State::Maintenance, false) => {
                self.reported = true;
                let text = self.maintenance.as_ref().map(|m| m.1.clone());
                Some(Change::Entered(text.unwrap_or_default()))
            }
            (State::Normal, true) => {
                self.reported = false;
                let text = self.clear.as_ref().map(|c| c.1.clone());
                Some(Change::Left(text.unwrap_or_default()))
            }
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Accounts
// ---------------------------------------------------------------------------

struct Tracked {
    detector: Detector,
    username: String,
    server: String,
    player_uuid: Option<Uuid>,
}

static ACCOUNTS: LazyLock<Mutex<HashMap<Uuid, Tracked>>> = LazyLock::new(Default::default);

/// The rules for the current settings (rebuilt only when the config changes).
fn rules(store: &ConfigStore) -> Arc<Rules> {
    type Cached = Option<((usize, u64), Arc<Rules>)>;
    static CACHE: LazyLock<Mutex<Cached>> = LazyLock::new(Default::default);
    let key = store.cache_key();
    if let Some((cached, rules)) = &*CACHE.lock()
        && *cached == key
    {
        return rules.clone();
    }
    let rules = Arc::new(Rules::new(&store.read().settings.maintenance));
    *CACHE.lock() = Some((key, rules.clone()));
    rules
}

fn record(bot: &Bot, evidence: Evidence, text: &str) {
    if evidence == Evidence::Nothing {
        return;
    }
    let player_uuid = bot
        .store
        .read()
        .account(bot.account_id)
        .and_then(|a| a.uuid);
    let mut accounts = ACCOUNTS.lock();
    let tracked = accounts.entry(bot.account_id).or_insert_with(|| Tracked {
        detector: Detector::default(),
        username: String::new(),
        server: String::new(),
        player_uuid: None,
    });
    tracked.username = bot.username();
    tracked.server = bot.settings.read().server.clone();
    tracked.player_uuid = player_uuid;
    tracked.detector.observe(&evidence, text, Instant::now());
}

/// A chat message, title or subtitle the bot received.
pub fn on_message(bot: &Bot, text: &str, keys: &[String], from_player: bool) {
    let rules = rules(&bot.store);
    if !rules.enabled || from_player {
        return;
    }
    record(bot, read_message(&rules, text, keys, false), text);
}

/// The action bar changed.
pub fn on_action_bar(bot: &Bot, text: &str) {
    let rules = rules(&bot.store);
    if !rules.enabled {
        return;
    }
    record(bot, read_action_bar(&rules, text), text);
}

/// The server closed the connection with this reason. Returns whether the
/// reason is a maintenance message (then the maintenance alert covers it).
pub fn on_kick(bot: &Bot, reason: &str, keys: &[String]) -> bool {
    let rules = rules(&bot.store);
    if !rules.enabled {
        return false;
    }
    let evidence = read_message(&rules, reason, keys, false);
    let found = matches!(evidence, Evidence::Maintenance(_));
    record(bot, evidence, reason);
    found
}

/// What is known about an account.
pub fn state_of(account: Uuid) -> State {
    ACCOUNTS
        .lock()
        .get(&account)
        .map(|t| t.detector.state())
        .unwrap_or(State::Unknown)
}

/// Check every account once and return an alert for each state change.
fn poll_accounts(rules: &Rules, now: Instant) -> Vec<Alert> {
    let mut alerts = Vec::new();
    for (account, t) in ACCOUNTS.lock().iter_mut() {
        let (kind, detail) = match t.detector.poll(now, rules.forget_after) {
            Some(Change::Entered(text)) => (AlertKind::Maintenance, text),
            Some(Change::Left(text)) => (AlertKind::MaintenanceOver, text),
            None => continue,
        };
        alerts.push(Alert {
            kind,
            account: *account,
            username: t.username.clone(),
            player_uuid: t.player_uuid,
            server: t.server.clone(),
            detail,
        });
    }
    alerts
}

fn tick(store: &ConfigStore) {
    let rules = rules(store);
    if !rules.enabled {
        return;
    }
    let alerts = poll_accounts(&rules, Instant::now());
    if alerts.is_empty() {
        return;
    }
    let bots = crate::bot::all_bots();
    for alert in alerts {
        if let Some(bot) = bots.iter().find(|b| b.account_id == alert.account) {
            match alert.kind {
                AlertKind::Maintenance => bot.warn(format!(
                    "The server looks to be in maintenance ({})",
                    alert.detail
                )),
                _ => bot.info("The server is out of maintenance (waiting in the queue)"),
            }
        }
        alerts::raise_alert(store, alert);
    }
}

// ---------------------------------------------------------------------------
// The poller
// ---------------------------------------------------------------------------

/// A task that runs something at a fixed interval until it's stopped (or
/// dropped). Stopping wakes it at once; it never outlives its `Poller`.
pub struct Poller {
    cancel: Cancel,
    handle: tokio::task::JoinHandle<()>,
}

impl Poller {
    pub fn spawn(interval: Duration, mut tick: impl FnMut() + Send + 'static) -> Self {
        let cancel = Cancel::new();
        let stop = cancel.clone();
        let handle = crate::runtime::spawn(async move {
            while stop.sleep(interval).await {
                tick();
            }
        });
        Self { cancel, handle }
    }

    pub fn stop(&self) {
        self.cancel.cancel();
    }

    pub fn is_running(&self) -> bool {
        !self.cancel.is_cancelled() && !self.handle.is_finished()
    }
}

impl Drop for Poller {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

static POLLER: Mutex<Option<Poller>> = Mutex::new(None);

/// Start checking every [`POLL_INTERVAL`]. Does nothing if it's already
/// running (there is only ever one timer). Returns whether it started now.
pub fn start(store: ConfigStore) -> bool {
    start_with(store, POLL_INTERVAL)
}

fn start_with(store: ConfigStore, interval: Duration) -> bool {
    let mut slot = POLLER.lock();
    if slot.as_ref().is_some_and(Poller::is_running) {
        return false;
    }
    *slot = Some(Poller::spawn(interval, move || tick(&store)));
    true
}

/// Stop checking (when the app closes).
pub fn stop() {
    if let Some(poller) = POLLER.lock().take() {
        poller.stop();
    }
}

pub fn is_running() -> bool {
    POLLER.lock().as_ref().is_some_and(Poller::is_running)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules() -> Rules {
        Rules::new(&MaintenanceSettings::default())
    }

    fn message(text: &str) -> Evidence {
        read_message(&rules(), text, &[], false)
    }

    #[test]
    fn text_is_tidied_before_matching() {
        assert_eq!(words("§c§lMAINTENANCE!"), ["maintenance"]);
        assert_eq!(words("ᴍᴀɪɴᴛᴇɴᴀɴᴄᴇ ᴍᴏᴅᴇ"), ["maintenance", "mode"]);
        assert_eq!(words("Ｌｉｍｂｏ"), ["limbo"]);
        assert_eq!(words("M A I N T E N A N C E  soon"), ["maintenance", "soon"]);
        // a few single letters stay what they are
        assert_eq!(words("plan a b c"), ["plan", "a", "b", "c"]);
        assert_eq!(words("donut.limbo.leave_hint"), ["donut", "limbo", "leave", "hint"]);
        assert!(words("  ---  ").is_empty());
    }

    #[test]
    fn maintenance_messages_are_recognised() {
        for text in [
            "The server is currently under maintenance.",
            "§c§lMAINTENANCE §7» We'll be back soon",
            "ᴍᴀɪɴᴛᴇɴᴀɴᴄᴇ",
            "You have been sent to Limbo",
            "[Limbo] You are AFK",
            "Type /leave to go back",
            "L E A V E",
        ] {
            assert!(
                matches!(message(text), Evidence::Maintenance(_)),
                "should be maintenance: {text}"
            );
        }
        assert_eq!(
            message("Server Maintenance"),
            Evidence::Maintenance("maintenance".into())
        );
    }

    #[test]
    fn unrelated_messages_are_not_maintenance() {
        for text in [
            "Steve left the game",
            "Leaves are falling",
            "Maintained by the staff team",
            "limbonic is not a word",
            "Welcome back!",
            "",
            // also about the queue: not a maintenance message
            "Use /leave to leave the queue",
            "Queue paused for maintenance",
        ] {
            assert_eq!(message(text), Evidence::Nothing, "{text}");
        }
        // what a player says is never evidence
        assert_eq!(
            read_message(&rules(), "is the server in maintenance?", &[], true),
            Evidence::Nothing
        );
    }

    #[test]
    fn translation_keys_count() {
        let keys = vec!["server.limbo.joined".to_owned()];
        assert_eq!(
            read_message(&rules(), "Hold on…", &keys, false),
            Evidence::Maintenance("limbo".into())
        );
        let keys = vec!["multiplayer.player.left".to_owned()];
        assert_eq!(read_message(&rules(), "Steve left the game", &keys, false), Evidence::Nothing);
        // a phrase keyword has to be together, in the text or in one key
        let r = Rules::new(&MaintenanceSettings {
            keywords: vec!["Down for Maintenance".into()],
            ..Default::default()
        });
        assert!(matches!(
            read_message(&r, "We are DOWN for maintenance!", &[], false),
            Evidence::Maintenance(_)
        ));
        assert_eq!(read_message(&r, "maintenance is done, down we go", &[], false), Evidence::Nothing);
        assert_eq!(
            read_message(&r, "down for", &["maintenance".to_owned()], false),
            Evidence::Nothing
        );
    }

    #[test]
    fn a_queue_on_the_action_bar_means_not_in_maintenance() {
        let r = rules();
        for text in ["Position in queue: 5", "§eQueue » 12/300", "ǫᴜᴇᴜᴇ: 3", "Maintenance queue: 2"] {
            assert_eq!(read_action_bar(&r, text), Evidence::Clear("queue".into()), "{text}");
        }
        assert!(matches!(read_action_bar(&r, "Server maintenance"), Evidence::Maintenance(_)));
        assert_eq!(read_action_bar(&r, "❤ 20  ⚔ 3"), Evidence::Nothing);
        assert_eq!(read_action_bar(&r, "Queued up"), Evidence::Nothing);
    }

    fn at(base: Instant, secs: u64) -> Instant {
        base + Duration::from_secs(secs)
    }

    #[test]
    fn a_change_is_reported_once() {
        let r = rules();
        let t0 = Instant::now();
        let mut d = Detector::default();
        assert_eq!(d.state(), State::Unknown);
        assert_eq!(d.poll(t0, None), None);

        // maintenance is seen: reported by the next poll, and only by that one
        d.observe(&message("Server is in  maintenance"), "Server is in  maintenance", at(t0, 1));
        assert_eq!(d.state(), State::Maintenance);
        assert_eq!(d.poll(at(t0, 10), None), Some(Change::Entered("Server is in maintenance".into())));
        for i in 2..10 {
            assert_eq!(d.poll(at(t0, i * 10), None), None, "poll {i}");
        }
        // seeing it again changes nothing
        d.observe(&message("maintenance"), "maintenance", at(t0, 95));
        assert_eq!(d.poll(at(t0, 100), None), None);

        // a queue on the action bar: out of maintenance, reported once
        let bar = "Position in queue: 4";
        d.observe(&read_action_bar(&r, bar), bar, at(t0, 105));
        assert_eq!(d.state(), State::Normal);
        assert_eq!(d.poll(at(t0, 110), None), Some(Change::Left(bar.into())));
        assert_eq!(d.poll(at(t0, 120), None), None);
        d.observe(&read_action_bar(&r, bar), bar, at(t0, 125));
        assert_eq!(d.poll(at(t0, 130), None), None);

        // and into it again
        d.observe(&message("Limbo"), "Limbo", at(t0, 135));
        assert_eq!(d.poll(at(t0, 140), None), Some(Change::Entered("Limbo".into())));
    }

    #[test]
    fn a_queue_first_is_not_news() {
        let r = rules();
        let t0 = Instant::now();
        let mut d = Detector::default();
        d.observe(&read_action_bar(&r, "In queue"), "In queue", t0);
        assert_eq!(d.state(), State::Normal);
        assert_eq!(d.poll(at(t0, 10), None), None, "it was never in maintenance");
        // unrelated text changes nothing
        d.observe(&message("hello"), "hello", at(t0, 11));
        assert_eq!(d.state(), State::Normal);
    }

    #[test]
    fn an_old_sighting_is_forgotten_quietly() {
        let t0 = Instant::now();
        let forget = Some(Duration::from_secs(600));
        let mut d = Detector::default();
        d.observe(&message("maintenance"), "maintenance", t0);
        assert!(matches!(d.poll(at(t0, 10), forget), Some(Change::Entered(_))));
        assert_eq!(d.poll(at(t0, 590), forget), None);
        // past the limit with nothing new: no "over" alert, state unknown
        assert_eq!(d.poll(at(t0, 700), forget), None);
        assert_eq!(d.state(), State::Unknown);
        // the next maintenance is reported again
        d.observe(&message("maintenance"), "maintenance", at(t0, 800));
        assert!(matches!(d.poll(at(t0, 810), forget), Some(Change::Entered(_))));
        // a sighting that keeps being repeated is kept
        d.observe(&message("maintenance"), "maintenance", at(t0, 1300));
        assert_eq!(d.poll(at(t0, 1500), forget), None);
        assert_eq!(d.state(), State::Maintenance);
    }

    #[test]
    fn polling_accounts_raises_one_alert_per_change() {
        let r = rules();
        let account = Uuid::new_v4();
        let now = Instant::now();
        let mut detector = Detector::default();
        detector.observe(&message("Maintenance"), "Maintenance", now);
        ACCOUNTS.lock().insert(
            account,
            Tracked {
                detector,
                username: "Steve".into(),
                server: "play.example.net".into(),
                player_uuid: None,
            },
        );
        let mine = |alerts: Vec<Alert>| -> Vec<Alert> {
            alerts.into_iter().filter(|a| a.account == account).collect()
        };
        let first = mine(poll_accounts(&r, now));
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].kind, AlertKind::Maintenance);
        assert_eq!((first[0].username.as_str(), first[0].detail.as_str()), ("Steve", "Maintenance"));
        assert_eq!(state_of(account), State::Maintenance);
        // the polls after it are silent
        for i in 1..5 {
            assert!(mine(poll_accounts(&r, at(now, i * 10))).is_empty());
        }
        ACCOUNTS.lock().remove(&account);
        assert_eq!(state_of(account), State::Unknown);
    }

    #[test]
    fn the_poller_ticks_and_stops() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let count = Arc::new(AtomicUsize::new(0));
        let c = count.clone();
        let poller = Poller::spawn(Duration::from_millis(20), move || {
            c.fetch_add(1, Ordering::SeqCst);
        });
        assert!(poller.is_running());
        std::thread::sleep(Duration::from_millis(200));
        assert!(count.load(Ordering::SeqCst) >= 2, "it ticks");
        poller.stop();
        std::thread::sleep(Duration::from_millis(100));
        assert!(!poller.is_running());
        let after_stop = count.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(count.load(Ordering::SeqCst), after_stop, "no ticks after stop");

        // dropping one stops it too
        let count = Arc::new(AtomicUsize::new(0));
        let c = count.clone();
        drop(Poller::spawn(Duration::from_millis(20), move || {
            c.fetch_add(1, Ordering::SeqCst);
        }));
        std::thread::sleep(Duration::from_millis(120));
        assert_eq!(count.load(Ordering::SeqCst), 0, "a dropped poller never ticks");
    }

    #[test]
    fn there_is_only_one_timer() {
        let dir = std::env::temp_dir().join(format!("basalt-test-maint-{}", Uuid::new_v4()));
        let store = ConfigStore::load(crate::config::AppPaths::from_dir(dir)).unwrap();
        // (its ticks do nothing, so they can't take another test's change)
        store.update(|c| c.settings.maintenance.enabled = false);
        stop();
        assert!(!is_running());
        assert!(start_with(store.clone(), Duration::from_millis(30)));
        assert!(is_running());
        // starting again doesn't add a second one
        assert!(!start_with(store.clone(), Duration::from_millis(30)));
        assert!(!start(store.clone()));
        stop();
        assert!(!is_running());
        // and it can be started again after a stop
        assert!(start_with(store, Duration::from_millis(30)));
        stop();
        assert!(!is_running());
    }
}
