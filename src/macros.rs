//! Macros: lists of console lines that run on demand or on triggers.

use std::{
    collections::HashMap,
    sync::{Arc, LazyLock},
    time::{Duration, Instant},
};

use parking_lot::Mutex;
use regex::Regex;
use tokio::sync::broadcast::error::RecvError;
use uuid::Uuid;

use crate::{
    bot::{
        Bot, BotEvent, BotId, LineKind,
        commands::{self, ExecContext, Source},
    },
    cancel::Cancel,
    chat::StyledText,
    config::{MacroDef, Repeat, Trigger},
};

struct MacroRun {
    bot_id: BotId,
    macro_id: Uuid,
    name: String,
    cancel: Cancel,
}

static RUNNING: LazyLock<Mutex<Vec<MacroRun>>> = LazyLock::new(Default::default);

fn script_line(bot: &Bot, text: String) {
    bot.log(LineKind::Script, StyledText::plain(text, 0xC792EA));
}

/// Start a macro on a bot. Returns `false` if it's already running there.
pub fn run_macro_id(bot: &Arc<Bot>, macro_id: Uuid, captures: Vec<String>) -> bool {
    let Some(def) = bot.store.read().macro_by_id(macro_id).cloned() else {
        bot.error("That macro no longer exists");
        return false;
    };
    run_macro(bot, def, captures)
}

pub fn run_macro(bot: &Arc<Bot>, def: MacroDef, captures: Vec<String>) -> bool {
    let cancel = Cancel::new();
    {
        let mut running = RUNNING.lock();
        if running
            .iter()
            .any(|r| r.bot_id == bot.id && r.macro_id == def.id)
        {
            return false;
        }
        running.push(MacroRun {
            bot_id: bot.id,
            macro_id: def.id,
            name: def.name.clone(),
            cancel: cancel.clone(),
        });
    }
    let bot = bot.clone();
    crate::runtime::spawn(async move {
        let ctx = ExecContext {
            cancel: cancel.clone(),
            source: Source::Macro(def.name.clone()),
            captures,
        };
        run_body(&bot, &def, &ctx).await;
        RUNNING
            .lock()
            .retain(|r| !(r.bot_id == bot.id && r.macro_id == def.id));
    });
    true
}

/// The runnable lines of a macro body, with their 1-based line numbers: blank
/// lines and `#`/`//` comments are dropped.
fn macro_body_lines(body: &str) -> Vec<(usize, String)> {
    body.lines()
        .enumerate()
        .map(|(i, l)| (i + 1, l.to_owned()))
        .filter(|(_, l)| {
            let t = l.trim();
            !t.is_empty() && !t.starts_with('#') && !t.starts_with("//")
        })
        .collect()
}

async fn run_body(bot: &Arc<Bot>, def: &MacroDef, ctx: &ExecContext) {
    let iterations: u64 = match def.repeat {
        Repeat::Once => 1,
        Repeat::Times { count } => count.max(1) as u64,
        Repeat::Forever => u64::MAX,
    };
    let lines = macro_body_lines(&def.body);
    if lines.is_empty() {
        script_line(bot, format!("[macro {}] has no lines to run", def.name));
        return;
    }
    script_line(bot, format!("[macro {}] started", def.name));
    for iteration in 0..iterations {
        for (line_no, line) in &lines {
            if ctx.cancel.is_cancelled() || bot.is_removed() {
                script_line(bot, format!("[macro {}] stopped", def.name));
                return;
            }
            if let Err(e) = commands::execute(bot, line, ctx).await {
                if ctx.cancel.is_cancelled() {
                    script_line(bot, format!("[macro {}] stopped", def.name));
                } else {
                    bot.error(format!("[macro {}] line {line_no} failed: {e:#}", def.name));
                }
                return;
            }
        }
        if def.repeat != Repeat::Once && iteration + 1 < iterations {
            // never spin in a tight loop, even if the macro has no waits
            if !ctx.cancel.sleep(Duration::from_millis(100)).await {
                script_line(bot, format!("[macro {}] stopped", def.name));
                return;
            }
        }
    }
    script_line(bot, format!("[macro {}] finished", def.name));
}

/// Stop running macros on a bot (optionally only the ones with this name).
pub fn stop_macros(bot_id: BotId, name: Option<&str>) -> usize {
    let running = RUNNING.lock();
    let mut n = 0;
    for r in running.iter() {
        if r.bot_id == bot_id && name.is_none_or(|nm| r.name.eq_ignore_ascii_case(nm)) {
            r.cancel.cancel();
            n += 1;
        }
    }
    n
}

/// Stop a macro on every bot.
pub fn stop_macro_everywhere(macro_id: Uuid) -> usize {
    let running = RUNNING.lock();
    let mut n = 0;
    for r in running.iter().filter(|r| r.macro_id == macro_id) {
        r.cancel.cancel();
        n += 1;
    }
    n
}

pub fn running_on(bot_id: BotId) -> Vec<String> {
    RUNNING
        .lock()
        .iter()
        .filter(|r| r.bot_id == bot_id)
        .map(|r| r.name.clone())
        .collect()
}

pub fn is_running(bot_id: BotId, macro_id: Uuid) -> bool {
    RUNNING
        .lock()
        .iter()
        .any(|r| r.bot_id == bot_id && r.macro_id == macro_id)
}

pub fn running_count(macro_id: Uuid) -> usize {
    RUNNING
        .lock()
        .iter()
        .filter(|r| r.macro_id == macro_id)
        .count()
}

/// Watch a bot's events and start macros whose triggers match.
pub fn start_watcher(bot: Arc<Bot>) {
    crate::runtime::spawn(async move {
        let mut rx = bot.subscribe();
        let mut regex_cache: HashMap<String, Option<Regex>> = HashMap::new();
        let mut last_interval_run: HashMap<Uuid, Instant> = HashMap::new();
        let mut timer = tokio::time::interval(Duration::from_millis(250));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                ev = rx.recv() => {
                    let ev = match ev {
                        Ok(ev) => ev,
                        Err(RecvError::Lagged(_)) => continue,
                        Err(RecvError::Closed) => break,
                    };
                    if let BotEvent::Spawn = ev {
                        // interval timers restart from the spawn
                        last_interval_run.clear();
                    }
                    let username = bot.username();
                    let macros: Vec<MacroDef> = bot
                        .store
                        .read()
                        .macros
                        .iter()
                        .filter(|m| m.enabled && !m.triggers.is_empty() && m.applies_to(&username))
                        .cloned()
                        .collect();
                    for m in macros {
                        for trigger in &m.triggers {
                            if let Some(captures) = trigger_matches(&bot, trigger, &ev, &username, &mut regex_cache) {
                                run_macro(&bot, m.clone(), captures);
                                break;
                            }
                        }
                    }
                }
                _ = timer.tick() => {
                    if bot.is_removed() {
                        break;
                    }
                    if !bot.is_online() {
                        continue;
                    }
                    let username = bot.username();
                    let macros: Vec<MacroDef> = bot
                        .store
                        .read()
                        .macros
                        .iter()
                        .filter(|m| m.enabled && m.applies_to(&username))
                        .cloned()
                        .collect();
                    for m in macros {
                        for trigger in &m.triggers {
                            if let Trigger::Interval { seconds } = trigger {
                                let every = Duration::from_secs_f32(seconds.max(0.5));
                                let last = last_interval_run.entry(m.id).or_insert_with(Instant::now);
                                if last.elapsed() >= every {
                                    *last = Instant::now();
                                    run_macro(&bot, m.clone(), Vec::new());
                                }
                            }
                        }
                    }
                }
            }
        }
        stop_macros(bot.id, None);
    });
}

fn compiled<'a>(
    bot: &Bot,
    cache: &'a mut HashMap<String, Option<Regex>>,
    pattern: &str,
) -> Option<&'a Regex> {
    if !cache.contains_key(pattern) {
        let re = match Regex::new(pattern) {
            Ok(r) => Some(r),
            Err(e) => {
                bot.error(format!("Invalid macro trigger regex `{pattern}`: {e}"));
                None
            }
        };
        cache.insert(pattern.to_owned(), re);
    }
    cache.get(pattern).and_then(|r| r.as_ref())
}

fn trigger_matches(
    bot: &Bot,
    trigger: &Trigger,
    ev: &BotEvent,
    username: &str,
    cache: &mut HashMap<String, Option<Regex>>,
) -> Option<Vec<String>> {
    match (trigger, ev) {
        (Trigger::Spawn, BotEvent::Spawn) => Some(Vec::new()),
        (Trigger::Death, BotEvent::Death) => Some(Vec::new()),
        (Trigger::Chat { pattern }, BotEvent::Chat { sender, .. }) => {
            // don't react to our own messages (avoids feedback loops)
            if sender
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case(username))
            {
                return None;
            }
            let re = compiled(bot, cache, pattern)?;
            ev.chat_captures(re)
        }
        (Trigger::GuiOpen { pattern }, BotEvent::GuiOpen { title, .. }) => {
            if pattern.trim().is_empty() {
                return Some(vec![title.clone()]);
            }
            let re = compiled(bot, cache, pattern)?;
            let caps = re.captures(title)?;
            Some(
                caps.iter()
                    .map(|m| m.map(|m| m.as_str().to_owned()).unwrap_or_default())
                    .collect(),
            )
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_lines_skip_blanks_and_comments() {
        let body = "\
# a comment
say hello

// another comment
   .goto 0 64 0
   # indented comment
jump";
        let lines = macro_body_lines(body);
        assert_eq!(
            lines,
            vec![
                (2, "say hello".to_owned()),
                (5, "   .goto 0 64 0".to_owned()),
                (7, "jump".to_owned()),
            ]
        );
    }

    #[test]
    fn body_lines_empty_when_only_comments() {
        assert!(macro_body_lines("# just a comment\n\n// nothing here").is_empty());
        assert!(macro_body_lines("").is_empty());
    }
}
