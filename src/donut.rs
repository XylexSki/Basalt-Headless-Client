//! DonutSMP tools: reads every bot's sidebar scoreboard and keeps totals per
//! account (the scoreboard values, money made and spent, items sold, time
//! online). The totals are saved in `donutsmp.json` and keep counting across
//! restarts until the account's stats are reset.

use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::LazyLock,
    time::{Duration, Instant},
};

use azalea::protocol::packets::game::ClientboundGamePacket;
use parking_lot::Mutex;
use regex::Regex;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{bot::Bot, config::DonutSettings, scoreboard};

const FILE: &str = "donutsmp.json";

// ---------------------------------------------------------------------------
// Values
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Number,
    Money,
    /// Seconds.
    Time,
}

/// One number from a sidebar line, like `Money $1.3B`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stat {
    pub label: String,
    pub value: f64,
    pub kind: Kind,
    /// How much one step of the shown number is worth (1.3B -> 0.1B).
    #[serde(default)]
    pub step: f64,
}

static NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(\$)?\s*(-?\d[\d,]*(?:\.\d+)?|-?\.\d+)\s*([kmbtq])?(?:\b|$)").unwrap()
});
// lowercase units after a whole number ("2d 5h", "59m"); "1.25M" is money
static DURATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[^\d.,])(\d+)\s*(d|h|m|s)\b").unwrap());
static MONEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\$\s*(\d[\d,]*(?:\.\d+)?|\.\d+)\s*([kmbtq])?(?:\b|$)").unwrap()
});
static ITEMS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)(\d[\d,]*)\s*(?:x\b|items?\b)").unwrap());
static SOLD_COUNT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\bsold\s+(\d[\d,]*)\b").unwrap());

fn multiplier(suffix: Option<&str>) -> f64 {
    match suffix.map(|s| s.to_ascii_lowercase()) {
        Some(s) if s == "k" => 1e3,
        Some(s) if s == "m" => 1e6,
        Some(s) if s == "b" => 1e9,
        Some(s) if s == "t" => 1e12,
        Some(s) if s == "q" => 1e15,
        _ => 1.0,
    }
}

/// `1,234.5` with an optional K/M/B/T suffix; also returns the step.
fn number(digits: &str, suffix: Option<&str>) -> Option<(f64, f64)> {
    let clean = digits.replace(',', "");
    let v: f64 = clean.parse().ok()?;
    let decimals = clean.split_once('.').map_or(0, |(_, d)| d.len()) as i32;
    let m = multiplier(suffix);
    Some((v * m, 10f64.powi(-decimals) * m))
}

fn trim_label(s: &str) -> String {
    s.trim_matches(|c: char| !c.is_alphanumeric())
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn has_letters(s: &str) -> bool {
    s.chars().any(|c| c.is_alphabetic())
}

/// Read the number on a sidebar line. The label is the text around it
/// (empty for lines that only have an icon, like DonutSMP's `$ 8K`; see
/// [`parse_sidebar`]). Lines without a number give nothing.
pub fn parse_line(line: &str) -> Option<Stat> {
    let line = line.trim();
    // "Playtime 2d 5h 10m", "⌚ 6h 19m"
    let durations: Vec<_> = DURATION.captures_iter(line).collect();
    if let Some(first) = durations.first() {
        let start = first.get(1)?.start();
        let label = trim_label(&line[..start]);
        let mut secs = 0.0;
        for c in &durations {
            let n: f64 = c[1].parse().ok()?;
            secs += n * match &c[2] {
                "d" => 86400.0,
                "h" => 3600.0,
                "m" => 60.0,
                _ => 1.0,
            };
        }
        return Some(Stat {
            label: if has_letters(&label) {
                label
            } else {
                String::new()
            },
            value: secs,
            kind: Kind::Time,
            step: 1.0,
        });
    }
    let m = NUMBER.captures(line)?;
    let whole = m.get(0)?;
    let (value, step) = number(&m[2], m.get(3).map(|s| s.as_str()))?;
    let before = &line[..whole.start()];
    let mut label = trim_label(before);
    if !has_letters(&label) {
        label = trim_label(&line[whole.end()..]);
    }
    if !has_letters(&label) {
        label = String::new();
    }
    let lower = label.to_lowercase();
    let money = m.get(1).is_some()
        || before.contains('$')
        || ["money", "balance", "bal", "coins"]
            .iter()
            .any(|k| lower == *k);
    Some(Stat {
        label,
        value,
        kind: if money { Kind::Money } else { Kind::Number },
        step,
    })
}

/// Read every number on a sidebar. Lines that only have an icon get a name
/// from the icon or, failing that, from where they are on DonutSMP's
/// sidebar ($ money, shards, kills, deaths, playtime).
pub fn parse_sidebar(lines: &[String]) -> Vec<Stat> {
    parse_sidebar_lines(lines).into_iter().flatten().collect()
}

/// The name [`parse_sidebar`] gives each line (`None`: no number on it).
pub fn sidebar_labels(lines: &[String]) -> Vec<Option<String>> {
    parse_sidebar_lines(lines)
        .into_iter()
        .map(|s| s.map(|s| s.label))
        .collect()
}

fn parse_sidebar_lines(lines: &[String]) -> Vec<Option<Stat>> {
    let parsed = name_stats(lines.iter().filter_map(|l| parse_line(l).map(|s| (l, s))));
    let mut parsed = parsed.into_iter();
    lines
        .iter()
        .map(|l| parse_line(l).and_then(|_| parsed.next()))
        .collect()
}

fn name_stats<'a>(stats: impl Iterator<Item = (&'a String, Stat)>) -> Vec<Stat> {
    let mut out: Vec<Stat> = Vec::new();
    let mut unnamed = ["Shards", "Kills", "Deaths"].into_iter();
    let mut times: Vec<usize> = Vec::new();
    for (line, mut stat) in stats {
        if stat.label.is_empty() {
            let icon = |chars: &[char]| line.chars().any(|c| chars.contains(&c));
            stat.label = match stat.kind {
                Kind::Money => "Money".to_owned(),
                Kind::Time => {
                    times.push(out.len());
                    if icon(&['⌛', '⏳']) {
                        "Keyall"
                    } else {
                        "Playtime"
                    }
                    .to_owned()
                }
                Kind::Number if icon(&['★', '⭐', '✦', '✧']) => "Shards".to_owned(),
                Kind::Number if icon(&['🗡', '⚔', '🔪']) => "Kills".to_owned(),
                Kind::Number if icon(&['☠', '💀']) => "Deaths".to_owned(),
                Kind::Number => unnamed
                    .find(|n| !out.iter().any(|s| s.label == *n))
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("Value {}", out.len() + 1)),
            };
        }
        out.push(stat);
    }
    // two unnamed times: the countdown (Keyall) is the smaller one
    if times.len() > 1 {
        let longest = *times
            .iter()
            .max_by(|a, b| out[**a].value.total_cmp(&out[**b].value))
            .unwrap_or(&times[0]);
        for i in times {
            out[i].label = if i == longest { "Playtime" } else { "Keyall" }.to_owned();
        }
    }
    // the same label twice: number the rest
    let mut seen: HashMap<String, usize> = HashMap::new();
    for s in &mut out {
        let n = seen.entry(s.label.to_lowercase()).or_insert(0);
        *n += 1;
        if *n > 1 {
            s.label = format!("{} {n}", s.label);
        }
    }
    out
}

/// A `$ 7K` amount in some text (DonutSMP's tab list footer).
pub fn money_in(text: &str) -> Option<Stat> {
    let m = MONEY.captures(text)?;
    let (value, step) = number(&m[1], m.get(2).map(|s| s.as_str()))?;
    Some(Stat {
        label: "Money".to_owned(),
        value,
        kind: Kind::Money,
        step,
    })
}

/// A sale or purchase read from a chat line: (amount, signed: + made,
/// - spent) and how many items were sold. Uses the built-in phrases only.
pub fn parse_trade(line: &str) -> Option<(f64, u64)> {
    parse_trade_cfg(line, &DonutSettings::default())
}

/// Like [`parse_trade`], but also honours the user's extra made/spent phrases
/// from the settings (checked after the built-in ones).
pub fn parse_trade_cfg(line: &str, settings: &DonutSettings) -> Option<(f64, u64)> {
    let lower = line.to_lowercase();
    let find = |keys: &[&str]| keys.iter().filter_map(|k| lower.find(k)).min();
    let find_extra = |keys: &[String]| {
        keys.iter()
            .filter_map(|k| {
                let k = k.trim().to_lowercase();
                if k.is_empty() { None } else { lower.find(&k) }
            })
            .min()
    };
    // checked in this order: "Steve paid you" is money in, "You paid" out
    let groups: [(&[&str], bool); 4] = [
        (
            &["paid you", "bought your", "purchased your", "sent you"],
            true,
        ),
        (
            &[
                "you bought",
                "you purchased",
                "you paid",
                "you spent",
                "you sent",
            ],
            false,
        ),
        (&["sold", "received", "earned"], true),
        (&["bought", "purchased", "spent"], false),
    ];
    let (at, made) = groups
        .iter()
        .find_map(|(keys, made)| find(keys).map(|at| (at, *made)))
        .or_else(|| find_extra(&settings.extra_made_phrases).map(|at| (at, true)))
        .or_else(|| find_extra(&settings.extra_spent_phrases).map(|at| (at, false)))?;
    // a player's chat message ("Steve: I paid you $5") isn't a trade
    if lower[..at].contains(':') {
        return None;
    }
    let m = MONEY.captures(line)?;
    let (amount, _) = number(&m[1], m.get(2).map(|s| s.as_str()))?;
    if amount <= 0.0 {
        return None;
    }
    let mut items = 0;
    if made && lower.contains("sold") {
        let count = ITEMS
            .captures(line)
            .or_else(|| SOLD_COUNT.captures(line))
            .and_then(|c| c[1].replace(',', "").parse::<u64>().ok());
        items = count.unwrap_or(0);
    }
    Some((if made { amount } else { -amount }, items))
}

// ---------------------------------------------------------------------------
// Totals per account
// ---------------------------------------------------------------------------

/// One point in an account's history, for graphs and time-window figures.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Sample {
    /// Unix seconds.
    pub t: i64,
    pub profit: f64,
    pub money: f64,
    pub online_secs: f64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AccountStats {
    pub username: String,
    /// The sidebar's numbers as last seen.
    #[serde(default)]
    pub values: Vec<Stat>,
    #[serde(default)]
    pub title: String,
    /// The money line as last seen.
    #[serde(default)]
    pub money: Option<f64>,
    #[serde(default)]
    pub made: f64,
    #[serde(default)]
    pub spent: f64,
    #[serde(default)]
    pub items_sold: u64,
    #[serde(default)]
    pub online_secs: f64,
    /// When counting started (unix seconds).
    #[serde(default)]
    pub since: i64,
    /// Last update (unix seconds).
    #[serde(default)]
    pub updated: i64,
    /// Balance changes the chat messages didn't explain (a hint that the
    /// trade phrases need updating): how many, and their net total.
    #[serde(default)]
    pub unexplained_count: u64,
    #[serde(default)]
    pub unexplained_total: f64,
    /// History samples (oldest first), for graphs and per-window figures.
    #[serde(default)]
    pub history: VecDeque<Sample>,
    /// Chat trades since the money line last changed (so they aren't
    /// counted twice).
    #[serde(skip)]
    pending: f64,
    /// Idle-alert bookkeeping (not saved).
    #[serde(skip)]
    progress_made: f64,
    #[serde(skip)]
    progress_at: Option<Instant>,
    #[serde(skip)]
    idle_alerted: bool,
}

impl AccountStats {
    pub fn profit(&self) -> f64 {
        self.made - self.spent
    }

    fn hours(&self) -> f64 {
        self.online_secs / 3600.0
    }

    /// Per hour online (0 until it's been online a minute).
    pub fn per_hour(&self, value: f64) -> f64 {
        if self.online_secs < 60.0 {
            0.0
        } else {
            value / self.hours()
        }
    }

    /// The profit earned within the last `secs` seconds, from the history
    /// samples (`None` if there isn't a sample old enough to compare to).
    pub fn profit_in_last(&self, secs: i64) -> Option<f64> {
        self.delta_in_last(secs, |s| s.profit)
    }

    /// The money the balance rose/fell within the last `secs` seconds.
    pub fn money_in_last(&self, secs: i64) -> Option<f64> {
        self.delta_in_last(secs, |s| s.money)
    }

    fn delta_in_last(&self, secs: i64, field: impl Fn(&Sample) -> f64) -> Option<f64> {
        let now = now_unix();
        let cutoff = now - secs;
        // the newest sample at or before the cutoff is the baseline
        let base = self
            .history
            .iter()
            .rev()
            .find(|s| s.t <= cutoff)
            .or_else(|| self.history.front())?;
        let current = field(self.history.back()?);
        // only meaningful once there is some span before "now"
        (self.history.back()?.t - base.t > 0).then(|| current - field(base))
    }
}

#[derive(Default, Serialize, Deserialize)]
struct SavedFile {
    accounts: BTreeMap<Uuid, AccountStats>,
}

#[derive(Default)]
struct Tracker {
    path: Option<PathBuf>,
    accounts: BTreeMap<Uuid, AccountStats>,
    last_tick: HashMap<Uuid, Instant>,
    /// Accounts that just joined: their first money reading is the new
    /// starting point (changes while offline, or a different server's
    /// scoreboard, aren't the bot's doing).
    fresh: HashSet<Uuid>,
    dirty: bool,
    last_save: Option<Instant>,
}

static TRACKER: LazyLock<Mutex<Tracker>> = LazyLock::new(Default::default);

fn now_unix() -> i64 {
    chrono::Utc::now().timestamp()
}

impl Tracker {
    fn load(&mut self, data_dir: &Path) {
        if self.path.is_some() {
            return;
        }
        let path = data_dir.join(FILE);
        if let Ok(text) = std::fs::read_to_string(&path)
            && let Ok(saved) = serde_json::from_str::<SavedFile>(&text)
        {
            self.accounts = saved.accounts;
        }
        self.path = Some(path);
    }

    fn save(&mut self, force: bool) {
        if !self.dirty {
            return;
        }
        if !force
            && self
                .last_save
                .is_some_and(|t| t.elapsed() < Duration::from_secs(10))
        {
            return;
        }
        let Some(path) = &self.path else { return };
        let saved = SavedFile {
            accounts: self.accounts.clone(),
        };
        if let Ok(json) = serde_json::to_vec_pretty(&saved)
            && crate::config::write_atomic(path, &json).is_ok()
        {
            self.dirty = false;
            self.last_save = Some(Instant::now());
        }
    }

    fn account(&mut self, id: Uuid, username: &str) -> &mut AccountStats {
        let a = self.accounts.entry(id).or_insert_with(|| AccountStats {
            since: now_unix(),
            ..Default::default()
        });
        if !username.is_empty() {
            a.username = username.to_owned();
        }
        a
    }

    /// Count time online since the last tick, record a history sample when
    /// one is due, and return an idle-alert message if the account has earned
    /// nothing for too long. Called on keep-alives (~every 15 s), so gaps up
    /// to 90 s still count as online.
    fn tick(&mut self, id: Uuid, username: &str, settings: &DonutSettings) -> Option<String> {
        let now = Instant::now();
        let last = self.last_tick.insert(id, now);
        let a = self.account(id, username);
        if let Some(last) = last {
            let dt = now.duration_since(last).as_secs_f64();
            if dt < 90.0 {
                a.online_secs += dt;
            }
        }
        a.updated = now_unix();

        if settings.history_sample_secs > 0 {
            let t = now_unix();
            let due = a
                .history
                .back()
                .is_none_or(|s| t - s.t >= settings.history_sample_secs as i64);
            if due {
                a.history.push_back(Sample {
                    t,
                    profit: a.profit(),
                    money: a.money.unwrap_or(0.0),
                    online_secs: a.online_secs,
                });
                let cutoff = t - settings.history_hours.max(1) as i64 * 3600;
                while a.history.len() > 2 && a.history.front().is_some_and(|s| s.t < cutoff) {
                    a.history.pop_front();
                }
                while a.history.len() > 5000 {
                    a.history.pop_front();
                }
            }
        }

        // idle detection: alert once if "made" hasn't risen for a while
        let mut alert = None;
        if a.progress_at.is_none() {
            a.progress_at = Some(now);
            a.progress_made = a.made;
        } else if a.made > a.progress_made {
            a.progress_made = a.made;
            a.progress_at = Some(now);
            a.idle_alerted = false;
        } else if settings.idle_alert_minutes > 0 && !a.idle_alerted {
            let idle_for = a.progress_at.map(|t| now.duration_since(t)).unwrap_or_default();
            if idle_for.as_secs() >= settings.idle_alert_minutes as u64 * 60 {
                a.idle_alerted = true;
                alert = Some(format!(
                    "Nothing earned for {} minutes",
                    settings.idle_alert_minutes
                ));
            }
        }
        self.dirty = true;
        alert
    }

    /// The scoreboard or the tab list footer changed: read the numbers
    /// again, and count what the money did.
    fn sidebar_changed(&mut self, id: Uuid, username: &str) -> Option<(f64, f64)> {
        let sidebar = scoreboard::sidebar(id);
        let title = sidebar
            .as_ref()
            .map(|s| s.title.to_plain())
            .unwrap_or_default();
        let lines = sidebar.map(|s| s.plain_lines()).unwrap_or_default();
        let footer = scoreboard::footer(id);
        self.update_values(id, username, title, &lines, &footer)
    }

    /// Returns `(new_balance, delta)` when the money line changed.
    fn update_values(
        &mut self,
        id: Uuid,
        username: &str,
        title: String,
        lines: &[String],
        footer: &str,
    ) -> Option<(f64, f64)> {
        let mut values = parse_sidebar(lines);
        // no money on the sidebar: DonutSMP also shows it under the tab list
        if !values.iter().any(|v| v.kind == Kind::Money)
            && let Some(m) = money_in(footer)
        {
            values.insert(0, m);
        }
        if values.is_empty() {
            return None;
        }
        let money = values.iter().find(|v| v.kind == Kind::Money).cloned();
        let fresh = money.is_some() && self.fresh.remove(&id);
        let a = self.account(id, username);
        let mut changed = None;
        // a 0 is usually the scoreboard still loading
        if let Some(m) = money.filter(|m| m.value != 0.0 || a.money.is_none()) {
            if fresh {
                a.pending = 0.0;
            } else if let Some(old) = a.money {
                let delta = m.value - old;
                if delta != 0.0 {
                    // what chat didn't explain (beyond what the rounding of
                    // the shown number hides) still counts — and is flagged,
                    // so drifting trade phrases become visible
                    let rest = delta - a.pending;
                    a.pending = 0.0;
                    if rest > m.step * 0.5 {
                        a.made += rest;
                        a.unexplained_count += 1;
                        a.unexplained_total += rest;
                    } else if rest < -m.step * 0.5 {
                        a.spent += -rest;
                        a.unexplained_count += 1;
                        a.unexplained_total += rest;
                    }
                    changed = Some((m.value, delta));
                }
            }
            a.money = Some(m.value);
        }
        if !title.trim().is_empty() {
            a.title = title;
        }
        a.values = values;
        self.dirty = true;
        changed
    }
}

// ---------------------------------------------------------------------------
// Hooks from the bot
// ---------------------------------------------------------------------------

/// Count time online only on keep-alives (~every 15 s) instead of every time
/// packet, so the tracker does far less work per bot.
pub fn on_packet(bot: &Bot, packet: &ClientboundGamePacket, changed: scoreboard::Changed) {
    let timing = matches!(packet, ClientboundGamePacket::KeepAlive(_));
    let login = matches!(packet, ClientboundGamePacket::Login(_));
    if !changed.sidebar && !changed.footer && !timing {
        return;
    }
    // Only track bots that are actually on DonutSMP, so another server's
    // sidebar numbers never bleed into the totals.
    let settings = {
        let cfg = bot.store.read();
        if !cfg.settings.donut.tracks_server(&bot.settings.read().server) {
            return;
        }
        cfg.settings.donut.clone()
    };
    let id = bot.account_id;
    let username = bot.username();
    let mut money_event = None;
    let mut idle_alert = None;
    {
        let mut t = TRACKER.lock();
        t.load(&bot.store.paths.data_dir);
        if login {
            // a new connection starts with an empty scoreboard
            t.last_tick.remove(&id);
            t.fresh.insert(id);
            return;
        }
        if changed.sidebar || changed.footer {
            money_event = t.sidebar_changed(id, &username);
        }
        if timing {
            idle_alert = t.tick(id, &username, &settings);
        }
        t.save(false);
    }
    if let Some((balance, delta)) = money_event {
        bot.emit(crate::bot::BotEvent::MoneyChanged { balance, delta });
    }
    if let Some(msg) = idle_alert {
        crate::alerts::raise(bot, crate::alerts::AlertKind::Idle, msg);
    }
}

/// Server messages about sales and purchases.
pub fn on_chat(bot: &Bot, text: &str, from_player: bool) {
    if from_player {
        return;
    }
    let settings = {
        let cfg = bot.store.read();
        if !cfg.settings.donut.tracks_server(&bot.settings.read().server) {
            return;
        }
        cfg.settings.donut.clone()
    };
    let Some((amount, items)) = parse_trade_cfg(text, &settings) else {
        return;
    };
    let mut t = TRACKER.lock();
    t.load(&bot.store.paths.data_dir);
    let a = t.account(bot.account_id, &bot.username());
    if amount > 0.0 {
        a.made += amount;
    } else {
        a.spent += -amount;
    }
    a.items_sold += items;
    a.pending += amount;
    t.dirty = true;
}

// ---------------------------------------------------------------------------
// For the page
// ---------------------------------------------------------------------------

/// A copy of every account's totals.
pub fn snapshot(data_dir: &Path) -> BTreeMap<Uuid, AccountStats> {
    let mut t = TRACKER.lock();
    t.load(data_dir);
    t.accounts.clone()
}

/// A copy of one account's totals.
pub fn stats_for(data_dir: &Path, account: Uuid) -> Option<AccountStats> {
    let mut t = TRACKER.lock();
    t.load(data_dir);
    t.accounts.get(&account).cloned()
}

fn csv_cell(s: &str) -> String {
    if s.contains([',', '"', '\n']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_owned()
    }
}

/// Every account's totals as CSV text.
pub fn to_csv(data_dir: &Path) -> String {
    let mut out = String::from(
        "account,username,money,made,spent,profit,profit_per_hour,items_sold,online_secs,unexplained_count,unexplained_total\n",
    );
    for (id, a) in snapshot(data_dir) {
        out.push_str(&format!(
            "{},{},{:.2},{:.2},{:.2},{:.2},{:.2},{},{},{},{:.2}\n",
            id,
            csv_cell(&a.username),
            a.money.unwrap_or(0.0),
            a.made,
            a.spent,
            a.profit(),
            a.per_hour(a.profit()),
            a.items_sold,
            a.online_secs as i64,
            a.unexplained_count,
            a.unexplained_total,
        ));
    }
    out
}

/// The live sidebar of an account's bot (title and lines).
pub fn sidebar(account: Uuid) -> Option<(String, Vec<String>)> {
    scoreboard::sidebar(account).map(|s| (s.title.to_plain(), s.plain_lines()))
}

/// Forget an account's totals and start counting again from now.
pub fn reset(data_dir: &Path, account: Uuid) {
    let mut t = TRACKER.lock();
    t.load(data_dir);
    let username = t
        .accounts
        .get(&account)
        .map(|a| a.username.clone())
        .unwrap_or_default();
    t.accounts.insert(
        account,
        AccountStats {
            username,
            since: now_unix(),
            ..Default::default()
        },
    );
    t.last_tick.remove(&account);
    t.dirty = true;
    // the live scoreboard (if the bot is online) fills the values in again
    t.sidebar_changed(account, "");
    t.save(true);
}

pub fn reset_all(data_dir: &Path) {
    let ids: Vec<Uuid> = {
        let mut t = TRACKER.lock();
        t.load(data_dir);
        t.accounts.keys().copied().collect()
    };
    for id in ids {
        reset(data_dir, id);
    }
}

/// Forget an account completely (it no longer shows on the page).
pub fn forget(data_dir: &Path, account: Uuid) {
    let mut t = TRACKER.lock();
    t.load(data_dir);
    t.accounts.remove(&account);
    t.dirty = true;
    t.save(true);
}

/// Save now (when the app closes).
pub fn flush() {
    TRACKER.lock().save(true);
}

/// `$7.39M`, `-$1.3B`
pub fn money(v: f64) -> String {
    let sign = if v < 0.0 { "-" } else { "" };
    format!("{sign}${}", short(v.abs()))
}

/// `1.3B`, `7.39M`, `950`
pub fn short(v: f64) -> String {
    let (n, s) = if v >= 1e15 {
        (v / 1e15, "Q")
    } else if v >= 1e12 {
        (v / 1e12, "T")
    } else if v >= 1e9 {
        (v / 1e9, "B")
    } else if v >= 1e6 {
        (v / 1e6, "M")
    } else if v >= 1e3 {
        (v / 1e3, "K")
    } else {
        return trim_zeros(format!("{v:.2}"));
    };
    format!("{}{s}", trim_zeros(format!("{n:.2}")))
}

fn trim_zeros(s: String) -> String {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        s
    }
}

/// `24,863`
pub fn thousands(v: u64) -> String {
    let s = v.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `2d 5h`, `3h 10m`, `45s`
pub fn duration(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    let (d, h, m) = (s / 86400, s / 3600 % 24, s / 60 % 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else if m > 0 {
        format!("{m}m")
    } else {
        format!("{s}s")
    }
}

/// A stat's value the way it's shown.
pub fn show(kind: Kind, value: f64) -> String {
    match kind {
        Kind::Money => money(value),
        Kind::Time => duration(value),
        Kind::Number if value.fract() == 0.0 && value.abs() < 1e6 => {
            let s = thousands(value.abs() as u64);
            if value < 0.0 { format!("-{s}") } else { s }
        }
        Kind::Number => short(value),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_scoping() {
        let mut d = DonutSettings::default();
        assert!(d.tracks_server("play.donutsmp.net"));
        assert!(d.tracks_server("DonutSMP.net"));
        assert!(!d.tracks_server("hypixel.net"));
        d.only_matching_server = false;
        assert!(d.tracks_server("hypixel.net"));
        d.only_matching_server = true;
        d.server_match = "  ".into(); // blank match = anything
        assert!(d.tracks_server("hypixel.net"));
    }

    #[test]
    fn extra_trade_phrases() {
        // not recognised by the built-ins
        assert!(parse_trade("deposited $5K into your account").is_none());
        let d = DonutSettings {
            extra_made_phrases: vec!["deposited".into()],
            extra_spent_phrases: vec!["withdrawn".into()],
            ..Default::default()
        };
        let (amount, _) = parse_trade_cfg("deposited $5K into your account", &d).unwrap();
        assert!((amount - 5000.0).abs() < 1.0);
        let (amount, _) = parse_trade_cfg("withdrawn $2K from your account", &d).unwrap();
        assert!((amount + 2000.0).abs() < 1.0);
    }

    #[test]
    fn unexplained_changes_counted() {
        let mut t = Tracker::default();
        let id = Uuid::new_v4();
        // first sighting establishes the baseline
        t.update_values(id, "Steve", String::new(), &["Money $1,000".into()], "");
        // a jump the chat never explained
        let changed = t.update_values(id, "Steve", String::new(), &["Money $1,500".into()], "");
        assert!(changed.is_some());
        let a = &t.accounts[&id];
        assert_eq!(a.unexplained_count, 1);
        assert!(a.unexplained_total > 0.0);
        assert!((a.made - 500.0).abs() < 1.0);
    }

    #[test]
    fn profit_window_from_history() {
        let mut a = AccountStats::default();
        let now = now_unix();
        a.history.push_back(Sample { t: now - 7200, profit: 100.0, money: 0.0, online_secs: 0.0 });
        a.history.push_back(Sample { t: now - 1800, profit: 300.0, money: 0.0, online_secs: 0.0 });
        a.history.push_back(Sample { t: now, profit: 500.0, money: 0.0, online_secs: 0.0 });
        // last hour: baseline is the sample at or before (now-3600) -> the -7200 one (100)
        assert_eq!(a.profit_in_last(3600), Some(400.0));
        // over the whole span
        assert_eq!(a.profit_in_last(100000), Some(400.0));
    }

    #[test]
    fn sidebar_lines() {
        let s = parse_line("$ Money $1.3B").unwrap();
        assert_eq!((s.label.as_str(), s.kind), ("Money", Kind::Money));
        assert!((s.value - 1.3e9).abs() < 1.0);
        assert!((s.step - 1e8).abs() < 1.0);
        let s = parse_line("⭐ Shards: 1,234").unwrap();
        assert_eq!((s.label.as_str(), s.value), ("Shards", 1234.0));
        let s = parse_line("Kills 12").unwrap();
        assert_eq!(s.value, 12.0);
        let s = parse_line("Playtime 2d 5h").unwrap();
        assert_eq!(
            (s.kind, s.value),
            (Kind::Time, 2.0 * 86400.0 + 5.0 * 3600.0)
        );
        let s = parse_line("Balance 7.39M").unwrap();
        assert_eq!(s.kind, Kind::Money);
        assert!((s.value - 7.39e6).abs() < 1e-3);
        // DonutSMP's own sidebar
        let s = parse_line("$ Money 1.25M").unwrap();
        assert_eq!((s.label.as_str(), s.kind), ("Money", Kind::Money));
        assert!((s.value - 1.25e6).abs() < 1e-3);
        assert_eq!(parse_line("★ Shards 340").unwrap().value, 340.0);
        assert_eq!(parse_line("🗡 Kills 7").unwrap().label, "Kills");
        assert_eq!(parse_line("⌚ Playtime 3d 4h").unwrap().kind, Kind::Time);
        assert!(parse_line("🪓 Team Lions").is_none());
        assert!(parse_line("NA East (23ms)").is_none());
        assert_eq!(
            parse_line("⌛ Keyall 59m 3s").unwrap().value,
            59.0 * 60.0 + 3.0
        );
        assert!(parse_line("donutsmp.net").is_none());
        assert!(parse_line("   ").is_none());
        // just an icon and a number: named later by parse_sidebar
        assert_eq!(parse_line("15").unwrap().label, "");
    }

    #[test]
    fn trades() {
        assert_eq!(
            parse_trade("You sold 1,234 items for $5.5K"),
            Some((5500.0, 1234))
        );
        assert_eq!(
            parse_trade("You sold 64x Spruce Log for $1.2K"),
            Some((1200.0, 64))
        );
        assert_eq!(
            parse_trade("You bought 64x Bone Meal for $2,000"),
            Some((-2000.0, 0))
        );
        assert_eq!(parse_trade("Steve paid you $5M"), Some((5e6, 0)));
        assert_eq!(parse_trade("You paid Steve $1,000"), Some((-1000.0, 0)));
        assert_eq!(
            parse_trade("Steve bought your Spruce Log for $300"),
            Some((300.0, 0))
        );
        assert_eq!(parse_trade("[Rank] Steve: i sold it for $5B"), None);
        assert_eq!(parse_trade("Welcome back!"), None);
        assert_eq!(parse_trade("You sold your soul"), None);
    }

    #[test]
    fn formatting() {
        assert_eq!(money(-7_390_000.0), "-$7.39M");
        assert_eq!(money(1.3e9), "$1.3B");
        assert_eq!(thousands(24863), "24,863");
        assert_eq!(short(72.0), "72");
        assert_eq!(duration(3.0 * 3600.0 + 600.0), "3h 10m");
    }

    #[test]
    fn money_changes_not_explained_by_chat_count() {
        let mut t = Tracker::default();
        let id = Uuid::new_v4();
        let a = t.account(id, "Bot");
        a.money = Some(1.0e6);
        // chat says +50K, the shown balance went up 60K: 10K more was made
        a.made += 50_000.0;
        a.pending += 50_000.0;
        t.update_values(
            id,
            "Bot",
            String::new(),
            &["Money $1,060,000".to_owned()],
            "",
        );
        let a = &t.accounts[&id];
        assert_eq!(a.made, 60_000.0);
        assert_eq!(a.money, Some(1_060_000.0));
        assert_eq!(a.values[0].label, "Money");
    }

    #[test]
    fn donutsmp_sidebar_without_labels() {
        let lines: Vec<String> = [
            "$ 8K",
            "\u{E101} 20",
            "\u{E102} 0",
            "\u{E103} 1",
            "\u{E104} 6h 19m",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let v = parse_sidebar(&lines);
        let got: Vec<(&str, f64, Kind)> = v
            .iter()
            .map(|s| (s.label.as_str(), s.value, s.kind))
            .collect();
        assert_eq!(
            got,
            vec![
                ("Money", 8000.0, Kind::Money),
                ("Shards", 20.0, Kind::Number),
                ("Kills", 0.0, Kind::Number),
                ("Deaths", 1.0, Kind::Number),
                ("Playtime", 6.0 * 3600.0 + 19.0 * 60.0, Kind::Time),
            ]
        );
        assert_eq!(v[0].step, 1000.0);
        let v = parse_sidebar(&[
            "★ 20".into(),
            "☠ 3".into(),
            "⌛ 5m".into(),
            "⌚ 2d 1h".into(),
        ]);
        let labels: Vec<&str> = v.iter().map(|s| s.label.as_str()).collect();
        assert_eq!(labels, vec!["Shards", "Deaths", "Keyall", "Playtime"]);
    }

    #[test]
    fn money_from_the_tab_footer() {
        let m = money_in("$ 7K • 86 ms").unwrap();
        assert_eq!((m.value, m.kind), (7000.0, Kind::Money));
        let mut t = Tracker::default();
        let id = Uuid::new_v4();
        t.update_values(id, "Bot", String::new(), &[], "$ 7K • 86 ms");
        t.update_values(id, "Bot", String::new(), &[], "$ 9K • 80 ms");
        let a = &t.accounts[&id];
        assert_eq!((a.money, a.made, a.spent), (Some(9000.0), 2000.0, 0.0));
        // one step up with no chat message still counts
        t.update_values(id, "Bot", String::new(), &["$ 10K".into()], "");
        assert_eq!(t.accounts[&id].made, 3000.0);
    }
}
