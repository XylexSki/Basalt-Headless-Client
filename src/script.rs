//! Scripting with Rhai (a small, safe, JavaScript/Rust-like language).
//!
//! Each script runs on its own thread with a fresh engine. API calls that
//! wait (goto, sleep, wait_chat, ...) block the script thread but nothing
//! else, and every call checks whether the script was stopped.

use std::{
    cell::RefCell,
    collections::HashMap,
    path::Path,
    rc::Rc,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, bail};
use azalea::BlockPos;
use parking_lot::Mutex;
use rand::Rng;
use regex::Regex;
use rhai::{Array, Dynamic, Engine, EvalAltResult, ImmutableString, Map, Position};
use tokio::sync::broadcast::{self, error::TryRecvError};

use crate::{
    bot::{
        Bot, BotEvent, BotId, ItemView, LineKind,
        actions::{self, ClickMode, GoalSpec},
        commands::{self, ExecContext, Source},
        stealth::AimAt,
    },
    cancel::Cancel,
    chat::StyledText,
};

pub struct RunningScript {
    pub id: u64,
    pub bot_id: BotId,
    pub name: String,
    pub cancel: Cancel,
    pub started: Instant,
}

static RUNNING: LazyLock<Mutex<Vec<RunningScript>>> = LazyLock::new(Default::default);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);
/// Values shared between all scripts on all bots.
static GLOBALS: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Default::default);

/// Script files (`*.rhai`) in the scripts folder, sorted.
pub fn list_scripts(dir: &Path) -> Vec<String> {
    let mut files: Vec<String> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| {
                    e.path()
                        .extension()
                        .is_some_and(|x| x.eq_ignore_ascii_case("rhai"))
                })
                .filter_map(|e| e.file_name().to_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    files.sort_by_key(|f| f.to_lowercase());
    files
}

pub fn resolve_script_path(dir: &Path, name: &str) -> anyhow::Result<std::path::PathBuf> {
    let name = name.trim();
    if name.is_empty() {
        bail!("no script name given");
    }
    if name.contains("..") || name.contains('/') || name.contains('\\') {
        bail!("script names can't contain paths");
    }
    let file = if name.to_lowercase().ends_with(".rhai") {
        name.to_owned()
    } else {
        format!("{name}.rhai")
    };
    let path = dir.join(&file);
    if !path.is_file() {
        bail!("no script named `{file}` in {}", dir.display());
    }
    Ok(path)
}

/// Start a script file from the scripts folder on a bot.
pub fn start_named(bot: &Arc<Bot>, name: &str) -> anyhow::Result<u64> {
    let path = resolve_script_path(&bot.store.paths.scripts_dir, name)?;
    let source =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let file_name = path
        .file_name()
        .and_then(|f| f.to_str())
        .unwrap_or(name)
        .to_owned();
    start(bot, &file_name, source)
}

/// Compile a script without running it, returning a readable error.
pub fn check_syntax(source: &str) -> Result<(), String> {
    let engine = Engine::new();
    engine
        .compile(source)
        .map(|_| ())
        .map_err(|e| describe_parse_error(&e))
}

fn describe_parse_error(e: &rhai::ParseError) -> String {
    let pos = e.position();
    if pos.is_none() {
        e.to_string()
    } else {
        format!(
            "{} (line {}, column {})",
            e.err_type(),
            pos.line().unwrap_or(0),
            pos.position().unwrap_or(0)
        )
    }
}

/// Start a script with the given source on a bot.
pub fn start(bot: &Arc<Bot>, name: &str, source: String) -> anyhow::Result<u64> {
    // compile up front so syntax errors are reported immediately (the AST
    // isn't Send, so the script thread compiles it again)
    Engine::new()
        .compile(&source)
        .map_err(|e| anyhow::anyhow!("syntax error in {name}: {}", describe_parse_error(&e)))?;

    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let cancel = Cancel::new();
    RUNNING.lock().push(RunningScript {
        id,
        bot_id: bot.id,
        name: name.to_owned(),
        cancel: cancel.clone(),
        started: Instant::now(),
    });

    let bot = bot.clone();
    let name = name.to_owned();
    let spawn = std::thread::Builder::new()
        .name(format!("script-{id}"))
        .stack_size(8 * 1024 * 1024)
        .spawn({
            let name = name.clone();
            let cancel = cancel.clone();
            move || {
                script_log(&bot, format!("[{name}] started"));
                let engine = build_engine(bot.clone(), name.clone(), cancel.clone());
                let result = match engine.compile(&source) {
                    Ok(ast) => engine.run_ast(&ast),
                    Err(e) => Err(format!("syntax error: {}", describe_parse_error(&e)).into()),
                };
                match result {
                    Ok(()) => script_log(&bot, format!("[{name}] finished")),
                    Err(e)
                        if cancel.is_cancelled()
                            || matches!(*e, EvalAltResult::ErrorTerminated(..)) =>
                    {
                        script_log(&bot, format!("[{name}] stopped"))
                    }
                    Err(e) => bot.error(format!("[{name}] {}", describe_runtime_error(&e))),
                }
                RUNNING.lock().retain(|r| r.id != id);
            }
        });
    if let Err(e) = spawn {
        RUNNING.lock().retain(|r| r.id != id);
        bail!("couldn't start the script thread: {e}");
    }
    Ok(id)
}

fn describe_runtime_error(e: &EvalAltResult) -> String {
    let pos = e.position();
    let mut msg = e.to_string();
    // Rhai appends " (line N, position M)" itself for most errors
    if !pos.is_none() && !msg.contains("line ") {
        msg = format!("{msg} (line {})", pos.line().unwrap_or(0));
    }
    msg
}

pub fn stop_scripts(bot_id: BotId, name: Option<&str>) -> usize {
    let running = RUNNING.lock();
    let mut n = 0;
    for r in running.iter() {
        let name_ok = name.is_none_or(|nm| {
            r.name.eq_ignore_ascii_case(nm) || r.name.eq_ignore_ascii_case(&format!("{nm}.rhai"))
        });
        if r.bot_id == bot_id && name_ok {
            r.cancel.cancel();
            n += 1;
        }
    }
    n
}

pub fn stop_scripts_for(bot_id: BotId) {
    stop_scripts(bot_id, None);
}

pub fn stop_id(id: u64) {
    if let Some(r) = RUNNING.lock().iter().find(|r| r.id == id) {
        r.cancel.cancel();
    }
}

pub fn stop_all() {
    for r in RUNNING.lock().iter() {
        r.cancel.cancel();
    }
}

pub fn running_for(bot_id: BotId) -> Vec<String> {
    RUNNING
        .lock()
        .iter()
        .filter(|r| r.bot_id == bot_id)
        .map(|r| r.name.clone())
        .collect()
}

/// (id, bot id, name, running for)
pub fn all_running() -> Vec<(u64, BotId, String, Duration)> {
    RUNNING
        .lock()
        .iter()
        .map(|r| (r.id, r.bot_id, r.name.clone(), r.started.elapsed()))
        .collect()
}

fn script_log(bot: &Bot, text: String) {
    bot.log(LineKind::Script, StyledText::plain(text, 0xC792EA));
}

// ---------------------------------------------------------------------------
// API
// ---------------------------------------------------------------------------

type RhaiResult<T> = Result<T, Box<EvalAltResult>>;

fn err<T>(msg: impl std::fmt::Display) -> RhaiResult<T> {
    Err(msg.to_string().into())
}

struct Ctx {
    bot: Arc<Bot>,
    name: String,
    cancel: Cancel,
    events: RefCell<broadcast::Receiver<BotEvent>>,
}

impl Ctx {
    fn check(&self) -> RhaiResult<()> {
        if self.cancel.is_cancelled() {
            return Err(EvalAltResult::ErrorTerminated(Dynamic::UNIT, Position::NONE).into());
        }
        Ok(())
    }

    fn client(&self) -> RhaiResult<azalea::Client> {
        self.check()?;
        self.bot.require_client().map_err(|e| e.to_string().into())
    }

    /// Turn an action error into a script error, or a termination if the
    /// script was stopped.
    fn map<T>(&self, r: anyhow::Result<T>) -> RhaiResult<T> {
        match r {
            Ok(v) => Ok(v),
            Err(e) => {
                self.check()?;
                Err(format!("{e:#}").into())
            }
        }
    }

    fn block_on<F: Future>(&self, fut: F) -> F::Output {
        crate::runtime::block_on(fut)
    }
}

fn item_map(item: &ItemView) -> Dynamic {
    let mut m = Map::new();
    m.insert("slot".into(), (item.slot as i64).into());
    m.insert("id".into(), item.id.clone().into());
    m.insert("name".into(), item.plain_name().into());
    m.insert("count".into(), (item.count as i64).into());
    let lore: Array = item
        .lore
        .iter()
        .map(|l| Dynamic::from(l.to_plain()))
        .collect();
    m.insert("lore".into(), lore.into());
    m.insert("custom_name".into(), item.custom_name.into());
    m.insert("enchanted".into(), item.enchanted.into());
    if let Some((d, max)) = item.damage {
        m.insert("durability".into(), ((max - d) as i64).into());
        m.insert("max_durability".into(), (max as i64).into());
    }
    m.into()
}

fn pos_map(x: f64, y: f64, z: f64) -> Dynamic {
    let mut m = Map::new();
    m.insert("x".into(), x.into());
    m.insert("y".into(), y.into());
    m.insert("z".into(), z.into());
    m.into()
}

fn int_pos_map(p: BlockPos) -> Dynamic {
    let mut m = Map::new();
    m.insert("x".into(), (p.x as i64).into());
    m.insert("y".into(), (p.y as i64).into());
    m.insert("z".into(), (p.z as i64).into());
    m.into()
}

fn event_map(ev: &BotEvent) -> Dynamic {
    let mut m = Map::new();
    m.insert("type".into(), ev.name().into());
    match ev {
        BotEvent::Chat {
            text,
            sender,
            content,
            kind,
        } => {
            m.insert("text".into(), text.clone().into());
            m.insert("content".into(), content.clone().into());
            m.insert(
                "sender".into(),
                sender.clone().map(Dynamic::from).unwrap_or(Dynamic::UNIT),
            );
            m.insert("kind".into(), format!("{kind:?}").to_lowercase().into());
        }
        BotEvent::ActionBar(t)
        | BotEvent::Title(t)
        | BotEvent::Subtitle(t)
        | BotEvent::Disconnected(t) => {
            m.insert("text".into(), t.clone().into());
        }
        BotEvent::GuiOpen { id, kind, title } => {
            m.insert("id".into(), (*id as i64).into());
            m.insert("kind".into(), kind.clone().into());
            m.insert("title".into(), title.clone().into());
            m.insert("text".into(), title.clone().into());
        }
        BotEvent::PlayerJoin(n) | BotEvent::PlayerLeave(n) => {
            m.insert("player".into(), n.clone().into());
            m.insert("text".into(), n.clone().into());
        }
        BotEvent::MoneyChanged { balance, delta } => {
            m.insert("balance".into(), (*balance).into());
            m.insert("delta".into(), (*delta).into());
        }
        BotEvent::Connected | BotEvent::Spawn | BotEvent::Death | BotEvent::GuiClose => {}
    }
    m.into()
}

/// A DonutSMP total for the script's bot (0 if the account isn't tracked).
fn donut_amount(bot: &crate::bot::Bot, f: impl Fn(&crate::donut::AccountStats) -> f64) -> f64 {
    crate::donut::stats_for(&bot.store.paths.data_dir, bot.account_id)
        .map(|s| f(&s))
        .unwrap_or(0.0)
}

/// A labelled DonutSMP sidebar number (Shards, Kills, Deaths, ...).
fn donut_value(bot: &crate::bot::Bot, label: &str) -> i64 {
    crate::donut::stats_for(&bot.store.paths.data_dir, bot.account_id)
        .and_then(|s| {
            s.values
                .iter()
                .find(|v| v.label.eq_ignore_ascii_case(label))
                .map(|v| v.value as i64)
        })
        .unwrap_or(0)
}

fn to_f64(d: &Dynamic) -> Option<f64> {
    d.as_float()
        .ok()
        .or_else(|| d.as_int().ok().map(|i| i as f64))
}

/// A number argument: scripts can pass ints or floats (e.g. `pos().x`).
fn num(d: &Dynamic, what: &str) -> RhaiResult<f64> {
    to_f64(d).ok_or_else(|| format!("{what} must be a number, not {}", d.type_name()).into())
}

/// A whole-number argument; floats are rounded down (block coordinates).
fn int(d: &Dynamic, what: &str) -> RhaiResult<i64> {
    Ok(num(d, what)?.floor() as i64)
}

fn block_pos(x: &Dynamic, y: &Dynamic, z: &Dynamic) -> RhaiResult<BlockPos> {
    Ok(BlockPos::new(
        int(x, "x")? as i32,
        int(y, "y")? as i32,
        int(z, "z")? as i32,
    ))
}

/// Our functions whose names Rhai also defines; they're registered with
/// exact-typed overloads so they take priority over the built-ins.
#[cfg(test)]
const TYPED_OVERRIDES: &[&str] = &["log", "sleep"];

fn build_engine(bot: Arc<Bot>, name: String, cancel: Cancel) -> Engine {
    let mut engine = Engine::new();
    engine.set_max_expr_depths(128, 64);
    engine.set_max_call_levels(256);
    engine.set_max_string_size(1 << 20);
    engine.set_max_array_size(100_000);
    engine.set_max_map_size(100_000);

    {
        let cancel = cancel.clone();
        engine.on_progress(move |_| {
            if cancel.is_cancelled() {
                Some(Dynamic::UNIT)
            } else {
                None
            }
        });
    }
    {
        let bot = bot.clone();
        let name = name.clone();
        engine.on_print(move |s| {
            bot.log(
                LineKind::Script,
                StyledText::plain(format!("[{name}] {s}"), 0xD4D4D4),
            )
        });
    }
    {
        let bot = bot.clone();
        let name = name.clone();
        engine.on_debug(move |s, _, pos| {
            bot.log(
                LineKind::Script,
                StyledText::plain(format!("[{name}] debug {pos:?}: {s}"), 0x8B949E),
            )
        });
    }

    let ctx = Rc::new(Ctx {
        events: RefCell::new(bot.subscribe()),
        bot,
        name,
        cancel,
    });

    macro_rules! reg {
        ($name:literal, |$c:ident $(, $arg:ident : $ty:ty)*| -> $ret:ty $body:block) => {{
            let $c = ctx.clone();
            engine.register_fn($name, move |$($arg: $ty),*| -> $ret { $body });
        }};
        ($name:literal, |$c:ident $(, $arg:ident : $ty:ty)*| $body:expr) => {{
            let $c = ctx.clone();
            engine.register_fn($name, move |$($arg: $ty),*| $body);
        }};
    }

    // ---- info ----
    reg!("username", |c| c.bot.username());
    reg!("server", |c| c.bot.settings.read().server.clone());
    reg!("is_online", |c| c.bot.is_online());

    // ---- DonutSMP totals (0 when the account isn't tracked) ----
    reg!("balance", |c| donut_amount(&c.bot, |s| s.money.unwrap_or(0.0)));
    reg!("money_made", |c| donut_amount(&c.bot, |s| s.made));
    reg!("money_spent", |c| donut_amount(&c.bot, |s| s.spent));
    reg!("profit", |c| donut_amount(&c.bot, |s| s.profit()));
    reg!("profit_per_hour", |c| donut_amount(&c.bot, |s| s
        .per_hour(s.profit())));
    reg!("shards", |c| donut_value(&c.bot, "shards"));
    reg!("kills", |c| donut_value(&c.bot, "kills"));
    reg!("deaths", |c| donut_value(&c.bot, "deaths"));
    reg!("sidebar", |c| -> Array {
        crate::donut::sidebar(c.bot.account_id)
            .map(|(_, lines)| lines.into_iter().map(Dynamic::from).collect())
            .unwrap_or_default()
    });

    // ---- custom screens (shown in the bot's 3D view) ----
    reg!("show_screen", |c, name: &str| -> RhaiResult<bool> {
        c.check()?;
        Ok(crate::screens::open_named(&c.bot, name).is_ok())
    });
    reg!("show_info", |c, title: &str, text: &str| {
        let spec = crate::screens::ScreenSpec::info("script", title)
            .text(text)
            .button(crate::screens::Button::new(
                "Close",
                crate::screens::Action::Back,
            ));
        crate::screens::open(&c.bot, spec);
    });
    reg!("confirm", |c, title: &str, message: &str| -> RhaiResult<bool> {
        c.check()?;
        let r = c.block_on(crate::screens::ask(
            &c.bot,
            title,
            message,
            Duration::from_secs(120),
            &c.cancel,
        ));
        c.map(r)
    });
    reg!("close_screens", |c| crate::screens::close_all(&c.bot));

    reg!("pos", |c| c.bot.with_live_view(|v| pos_map(
        v.position[0],
        v.position[1],
        v.position[2]
    )));
    reg!("block_pos", |c| c.bot.with_live_view(|v| {
        let [x, y, z] = v.block_pos();
        int_pos_map(BlockPos::new(x, y, z))
    }));
    reg!("x", |c| c.bot.with_live_view(|v| v.position[0]));
    reg!("y", |c| c.bot.with_live_view(|v| v.position[1]));
    reg!("z", |c| c.bot.with_live_view(|v| v.position[2]));
    reg!("yaw", |c| c.bot.with_live_view(|v| v.yaw as f64));
    reg!("pitch", |c| c.bot.with_live_view(|v| v.pitch as f64));
    reg!("health", |c| c.bot.with_live_view(|v| v.health as f64));
    reg!("food", |c| c.bot.with_live_view(|v| v.food as i64));
    reg!("saturation", |c| c
        .bot
        .with_live_view(|v| v.saturation as f64));
    reg!("xp_level", |c| c.bot.with_live_view(|v| v.xp_level as i64));
    reg!("dimension", |c| c
        .bot
        .with_live_view(|v| v.dimension.clone()));
    reg!("gamemode", |c| c.bot.with_live_view(|v| v.gamemode.clone()));
    reg!("is_dead", |c| c.bot.with_live_view(|v| v.dead));
    reg!("ping", |c| c.bot.with_view(|v| v.ping.unwrap_or(-1) as i64));
    reg!("players", |c| -> Array {
        c.bot.with_view(|v| {
            v.players
                .iter()
                .map(|p| Dynamic::from(p.name.clone()))
                .collect()
        })
    });
    reg!("entities", |c| -> Array {
        c.bot.with_view(|v| {
            v.entities
                .iter()
                .map(|e| {
                    let mut m = Map::new();
                    m.insert("id".into(), (e.id as i64).into());
                    m.insert("kind".into(), e.kind.clone().into());
                    m.insert("name".into(), e.name.clone().into());
                    m.insert("x".into(), e.pos[0].into());
                    m.insert("y".into(), e.pos[1].into());
                    m.insert("z".into(), e.pos[2].into());
                    m.insert("distance".into(), e.distance.into());
                    m.insert("is_player".into(), e.is_player.into());
                    Dynamic::from(m)
                })
                .collect()
        })
    });
    reg!("nearest_entity", |c, query: &str| -> Dynamic {
        c.bot
            .with_view(|v| actions::find_entity(v, query))
            .map(|e| {
                let mut m = Map::new();
                m.insert("id".into(), (e.id as i64).into());
                m.insert("kind".into(), e.kind.into());
                m.insert("name".into(), e.name.into());
                m.insert("x".into(), e.pos[0].into());
                m.insert("y".into(), e.pos[1].into());
                m.insert("z".into(), e.pos[2].into());
                m.insert("distance".into(), e.distance.into());
                m.insert("is_player".into(), e.is_player.into());
                Dynamic::from(m)
            })
            .unwrap_or(Dynamic::UNIT)
    });
    reg!("inventory", |c| -> Array {
        c.bot
            .with_live_view(|v| v.inventory.iter().flatten().map(item_map).collect())
    });
    reg!("held_item", |c| -> Dynamic {
        c.bot
            .with_live_view(|v| v.held_item().map(item_map).unwrap_or(Dynamic::UNIT))
    });
    reg!("selected_slot", |c| c
        .bot
        .with_live_view(|v| v.selected_slot as i64 + 1));
    reg!("gui_open", |c| c
        .bot
        .with_live_view(|v| v.container.is_some()));
    reg!("gui_title", |c| c.bot.with_live_view(|v| v
        .container
        .as_ref()
        .map(|g| g.title.to_plain())
        .unwrap_or_default()));
    reg!("gui_kind", |c| c.bot.with_live_view(|v| v
        .container
        .as_ref()
        .map(|g| g.kind.clone())
        .unwrap_or_default()));
    reg!("gui_size", |c| c.bot.with_live_view(|v| v
        .container
        .as_ref()
        .map(|g| g.container_slots as i64)
        .unwrap_or(0)));
    reg!("gui_items", |c| -> Array {
        c.bot.with_live_view(|v| match &v.container {
            Some(g) => g
                .slots
                .iter()
                .take(g.container_slots)
                .flatten()
                .map(item_map)
                .collect(),
            None => Array::new(),
        })
    });
    reg!("slot_item", |c, slot: Dynamic| -> RhaiResult<Dynamic> {
        let slot = int(&slot, "slot")?;
        Ok(c.bot.with_live_view(|v| {
            v.active_slots()
                .get(slot.max(0) as usize)
                .and_then(|s| s.as_ref())
                .map(item_map)
                .unwrap_or(Dynamic::UNIT)
        }))
    });
    reg!("find_item", |c, needle: &str| c.bot.with_live_view(|v| {
        actions::find_slot(v, needle)
            .map(|s| s as i64)
            .unwrap_or(-1)
    }));
    reg!("find_inventory_item", |c, needle: &str| {
        c.bot.with_live_view(|v| {
            actions::find_inventory_slot(v, needle)
                .map(|s| s as i64)
                .unwrap_or(-1)
        })
    });
    reg!("count_item", |c, needle: &str| {
        c.bot.with_live_view(|v| {
            v.inventory
                .iter()
                .enumerate()
                .filter(|(i, _)| *i >= 9)
                .filter_map(|(_, s)| s.as_ref())
                .filter(|it| it.matches(needle))
                .map(|it| it.count as i64)
                .sum::<i64>()
        })
    });
    reg!("block", |c,
                   x: Dynamic,
                   y: Dynamic,
                   z: Dynamic|
     -> RhaiResult<String> {
        let pos = block_pos(&x, &y, &z)?;
        let client = c.client()?;
        let b = c.map(actions::block_at(&client, pos))?;
        Ok(b.unwrap_or_default())
    });
    reg!("find_blocks", |c,
                         name: &str,
                         max: Dynamic,
                         radius: Dynamic|
     -> RhaiResult<Array> {
        let max = int(&max, "max")?.clamp(1, 1000) as usize;
        let radius = num(&radius, "radius")?;
        let client = c.client()?;
        let found = c.map(actions::find_blocks(&client, name, max, radius))?;
        Ok(found.into_iter().map(int_pos_map).collect())
    });

    // ---- chat & commands ----
    reg!("chat", |c, msg: &str| -> RhaiResult<()> {
        c.check()?;
        let ctx = ExecContext {
            cancel: c.cancel.clone(),
            source: Source::Script(c.name.clone()),
            captures: vec![],
        };
        let prefix = c.bot.store.read().settings.command_prefix.clone();
        // escape the client command prefix so chat() always sends chat
        let line = if !prefix.is_empty() && msg.starts_with(&prefix) {
            format!("{prefix}{msg}")
        } else {
            msg.to_owned()
        };
        let r = c.block_on(commands::execute(&c.bot, &line, &ctx));
        c.map(r)
    });
    reg!("command", |c, cmd: &str| -> RhaiResult<()> {
        c.check()?;
        let cmd = cmd.trim().trim_start_matches('/');
        c.map(commands::send_chat(&c.bot, &format!("/{cmd}")))
    });
    reg!("exec", |c, line: &str| -> RhaiResult<()> {
        c.check()?;
        let ctx = ExecContext {
            cancel: c.cancel.clone(),
            source: Source::Script(c.name.clone()),
            captures: vec![],
        };
        let r = c.block_on(commands::execute(&c.bot, line, &ctx));
        c.map(r)
    });
    // Rhai has its own `log(number)` (logarithm); the exact-typed overloads
    // make `log(5)` print like `log("5")` does.
    fn log_line(c: &Ctx, msg: impl std::fmt::Display) {
        c.bot.log(
            LineKind::Script,
            StyledText::plain(format!("[{}] {msg}", c.name), 0xD4D4D4),
        )
    }
    reg!("log", |c, msg: &str| log_line(&c, msg));
    reg!("log", |c, n: i64| log_line(&c, n));
    reg!("log", |c, n: f64| log_line(&c, n));
    reg!("log", |c, b: bool| log_line(&c, b));
    reg!("log", |c, v: Dynamic| log_line(&c, v));
    reg!("run_macro", |c, name: &str| -> RhaiResult<bool> {
        c.check()?;
        let id = c.bot.store.read().macro_by_name(name).map(|m| m.id);
        match id {
            Some(id) => Ok(crate::macros::run_macro_id(&c.bot, id, Vec::new())),
            None => err(format!("no macro named `{name}`")),
        }
    });

    // ---- timing ----
    // Rhai has its own `sleep(seconds)`; exact-typed overloads make ours
    // (milliseconds, and stoppable) win.
    fn sleep_ms(c: &Ctx, ms: i64) -> RhaiResult<()> {
        c.check()?;
        let ok = c.block_on(c.cancel.sleep(Duration::from_millis(ms.max(0) as u64)));
        if !ok {
            c.check()?;
        }
        Ok(())
    }
    reg!("sleep", |c, ms: i64| -> RhaiResult<()> { sleep_ms(&c, ms) });
    reg!("sleep", |c, ms: f64| -> RhaiResult<()> {
        sleep_ms(&c, ms.floor() as i64)
    });
    reg!("sleep", |c, ms: Dynamic| -> RhaiResult<()> {
        sleep_ms(&c, int(&ms, "ms")?)
    });
    reg!("wait_ticks", |c, n: Dynamic| -> RhaiResult<()> {
        let n = int(&n, "ticks")?;
        let client = c.client()?;
        let r = c.block_on(actions::wait_ticks(&client, n.max(0) as u32, &c.cancel));
        c.map(r)
    });
    reg!("now", |_c| chrono::Utc::now().timestamp_millis());
    reg!("random", |_c,
                    min: Dynamic,
                    max: Dynamic|
     -> RhaiResult<Dynamic> {
        // two ints: a random int in min..=max; otherwise a float in min..max
        if let (Ok(a), Ok(b)) = (min.as_int(), max.as_int()) {
            return Ok(if b <= a {
                a
            } else {
                rand::rng().random_range(a..=b)
            }
            .into());
        }
        let (a, b) = (num(&min, "min")?, num(&max, "max")?);
        Ok(if b <= a {
            a
        } else {
            rand::rng().random_range(a..b)
        }
        .into())
    });
    reg!("random_float", |_c| rand::rng().random::<f64>());
    reg!("set_global", |_c, key: &str, value: Dynamic| {
        GLOBALS.lock().insert(key.to_owned(), value.to_string());
    });
    reg!("get_global", |_c, key: &str| -> Dynamic {
        GLOBALS
            .lock()
            .get(key)
            .cloned()
            .map(Dynamic::from)
            .unwrap_or(Dynamic::UNIT)
    });

    // ---- movement ----
    reg!("look", |c,
                  yaw: Dynamic,
                  pitch: Dynamic|
     -> RhaiResult<()> {
        let (yaw, pitch) = (num(&yaw, "yaw")?, num(&pitch, "pitch")?);
        let client = c.client()?;
        let at = AimAt::Angles {
            yaw: yaw as f32,
            pitch: (pitch as f32).clamp(-90.0, 90.0),
        };
        c.map(c.block_on(actions::look_wait(&client, at, &c.cancel)))
    });
    reg!("look_at", |c,
                     x: Dynamic,
                     y: Dynamic,
                     z: Dynamic|
     -> RhaiResult<()> {
        let (x, y, z) = (num(&x, "x")?, num(&y, "y")?, num(&z, "z")?);
        let client = c.client()?;
        let at = AimAt::Point(azalea::Vec3::new(x, y, z));
        c.map(c.block_on(actions::look_wait(&client, at, &c.cancel)))
    });
    reg!("look_at_entity", |c, query: &str| -> RhaiResult<bool> {
        let client = c.client()?;
        let Some(target) = c.bot.with_view(|v| actions::find_entity(v, query)) else {
            return Ok(false);
        };
        let Some(entity) = actions::ecs_entity(&client, target.id) else {
            return Ok(false);
        };
        c.map(c.block_on(actions::look_wait(
            &client,
            AimAt::entity(entity),
            &c.cancel,
        )))?;
        Ok(true)
    });
    reg!("walk", |c, dir: &str| -> RhaiResult<()> {
        c.check()?;
        let d = actions::parse_walk(dir).ok_or_else(|| format!("unknown direction `{dir}`"))?;
        c.map(actions::walk(&c.bot, d, None))
    });
    reg!("walk", |c, dir: &str, ms: Dynamic| -> RhaiResult<()> {
        let ms = int(&ms, "ms")?;
        c.check()?;
        let d = actions::parse_walk(dir).ok_or_else(|| format!("unknown direction `{dir}`"))?;
        c.map(actions::walk(&c.bot, d, None))?;
        let cancel = c.cancel.clone();
        c.block_on(cancel.sleep(Duration::from_millis(ms.max(0) as u64)));
        let _ = actions::walk(&c.bot, azalea::WalkDirection::None, None);
        c.check()
    });
    reg!("sprint", |c, ms: Dynamic| -> RhaiResult<()> {
        let ms = int(&ms, "ms")?;
        c.check()?;
        c.map(actions::sprint(&c.bot, None))?;
        let cancel = c.cancel.clone();
        c.block_on(cancel.sleep(Duration::from_millis(ms.max(0) as u64)));
        let _ = actions::walk(&c.bot, azalea::WalkDirection::None, None);
        c.check()
    });
    reg!("jump", |c| -> RhaiResult<()> {
        let client = c.client()?;
        c.map(actions::guard(|| client.jump()))
    });
    reg!("sneak", |c, on: bool| -> RhaiResult<()> {
        let client = c.client()?;
        c.map(actions::guard(|| client.set_crouching(on)))
    });
    reg!("stop", |c| -> RhaiResult<()> {
        c.check()?;
        actions::stop_movement(&c.bot);
        Ok(())
    });
    reg!("is_pathing", |c| c.bot.with_live_view(|v| v.pathfinding));

    fn goto_impl(c: &Ctx, spec: GoalSpec, timeout_s: f64) -> RhaiResult<bool> {
        let client = c.client()?;
        let r = c.block_on(actions::goto(
            &client,
            &spec,
            &c.cancel,
            Duration::from_secs_f64(timeout_s.max(1.0)),
        ));
        match r {
            Ok(msg) => Ok(msg.starts_with("Arrived")),
            Err(e) => {
                c.check()?;
                c.bot.warn(format!("[{}] goto: {e:#}", c.name));
                Ok(false)
            }
        }
    }
    // `goto` is a reserved word in Rhai, so the function is called go_to
    // (with pathfind as an alias).
    for name in ["go_to", "pathfind"] {
        let c = ctx.clone();
        engine.register_fn(
            name,
            move |x: Dynamic, y: Dynamic, z: Dynamic| -> RhaiResult<bool> {
                let (Some(x), Some(y), Some(z)) = (to_f64(&x), to_f64(&y), to_f64(&z)) else {
                    return err("go_to(x, y, z) needs numbers");
                };
                goto_impl(
                    &c,
                    GoalSpec::Block(BlockPos::new(
                        x.floor() as i32,
                        y.floor() as i32,
                        z.floor() as i32,
                    )),
                    600.0,
                )
            },
        );
        let c = ctx.clone();
        engine.register_fn(
            name,
            move |x: Dynamic, y: Dynamic, z: Dynamic, timeout: Dynamic| -> RhaiResult<bool> {
                let (Some(x), Some(y), Some(z), Some(t)) =
                    (to_f64(&x), to_f64(&y), to_f64(&z), to_f64(&timeout))
                else {
                    return err("go_to(x, y, z, timeout_seconds) needs numbers");
                };
                goto_impl(
                    &c,
                    GoalSpec::Block(BlockPos::new(
                        x.floor() as i32,
                        y.floor() as i32,
                        z.floor() as i32,
                    )),
                    t,
                )
            },
        );
    }
    {
        let c = ctx.clone();
        engine.register_fn(
            "goto_near",
            move |x: Dynamic, y: Dynamic, z: Dynamic, r: Dynamic| -> RhaiResult<bool> {
                let (Some(x), Some(y), Some(z), Some(r)) =
                    (to_f64(&x), to_f64(&y), to_f64(&z), to_f64(&r))
                else {
                    return err("goto_near(x, y, z, radius) needs numbers");
                };
                goto_impl(
                    &c,
                    GoalSpec::Near(azalea::Vec3::new(x, y, z), r as f32),
                    600.0,
                )
            },
        );
    }
    {
        let c = ctx.clone();
        engine.register_fn(
            "goto_xz",
            move |x: Dynamic, z: Dynamic| -> RhaiResult<bool> {
                let (Some(x), Some(z)) = (to_f64(&x), to_f64(&z)) else {
                    return err("goto_xz(x, z) needs numbers");
                };
                goto_impl(&c, GoalSpec::Xz(x.floor() as i32, z.floor() as i32), 600.0)
            },
        );
    }
    {
        let c = ctx.clone();
        engine.register_fn(
            "goto_reach",
            move |x: Dynamic, y: Dynamic, z: Dynamic| -> RhaiResult<bool> {
                goto_impl(&c, GoalSpec::Reach(block_pos(&x, &y, &z)?), 600.0)
            },
        );
    }
    reg!("follow", |c, player: &str| -> RhaiResult<()> {
        c.check()?;
        c.map(actions::follow(&c.bot, player.to_owned(), 2.5))
    });

    // ---- interaction ----
    reg!("mine", |c,
                  x: Dynamic,
                  y: Dynamic,
                  z: Dynamic|
     -> RhaiResult<bool> {
        let pos = block_pos(&x, &y, &z)?;
        let client = c.client()?;
        let r = c.block_on(actions::mine(
            &client,
            pos,
            &c.cancel,
            Duration::from_secs(60),
        ));
        match r {
            Ok(()) => Ok(true),
            Err(e) => {
                c.check()?;
                c.bot.warn(format!("[{}] mine: {e:#}", c.name));
                Ok(false)
            }
        }
    });
    reg!("interact", |c,
                      x: Dynamic,
                      y: Dynamic,
                      z: Dynamic|
     -> RhaiResult<()> {
        let pos = block_pos(&x, &y, &z)?;
        let client = c.client()?;
        let r = c.block_on(actions::interact_block(&client, pos, &c.cancel));
        c.map(r)
    });
    reg!("use_item", |c| -> RhaiResult<()> {
        let client = c.client()?;
        c.map(actions::use_item(&client))
    });
    reg!("attack", |c, query: &str| -> RhaiResult<bool> {
        let client = c.client()?;
        let Some(target) = c.bot.with_view(|v| actions::find_entity(v, query)) else {
            return Ok(false);
        };
        let r = c.block_on(actions::attack_reach(&client, &target, &c.cancel));
        if let Err(e) = r {
            c.check()?;
            c.bot.warn(format!("[{}] attack: {e:#}", c.name));
            return Ok(false);
        }
        Ok(true)
    });
    reg!("interact_entity", |c, query: &str| -> RhaiResult<bool> {
        let client = c.client()?;
        let Some(target) = c.bot.with_view(|v| actions::find_entity(v, query)) else {
            return Ok(false);
        };
        let r = c.block_on(actions::interact_entity_reach(&client, &target, &c.cancel));
        if let Err(e) = r {
            c.check()?;
            c.bot.warn(format!("[{}] interact_entity: {e:#}", c.name));
            return Ok(false);
        }
        Ok(true)
    });
    reg!("respawn", |c| -> RhaiResult<()> {
        let client = c.client()?;
        c.map(actions::respawn(&client))
    });

    // ---- inventory & GUI ----
    reg!("select_slot", |c, n: Dynamic| -> RhaiResult<()> {
        let n = int(&n, "slot")?;
        let client = c.client()?;
        if !(1..=9).contains(&n) {
            return err("select_slot takes 1-9");
        }
        c.map(actions::select_hotbar(&client, (n - 1) as u8))
    });
    reg!("equip", |c, name: &str| -> RhaiResult<bool> {
        c.check()?;
        Ok(actions::equip(&c.bot, name).is_ok())
    });
    reg!("click", |c, slot: Dynamic| -> RhaiResult<()> {
        let slot = int(&slot, "slot")?;
        let client = c.client()?;
        c.map(c.block_on(actions::click_paced(
            &c.bot,
            &client,
            slot.max(0) as usize,
            ClickMode::Left,
            &c.cancel,
        )))
    });
    reg!("click", |c, slot: Dynamic, mode: &str| -> RhaiResult<()> {
        let slot = int(&slot, "slot")?;
        let client = c.client()?;
        let (kind, extra) = mode
            .split_once(' ')
            .map(|(a, b)| (a, Some(b)))
            .unwrap_or((mode, None));
        let mode = c.map(ClickMode::parse(kind, extra))?;
        c.map(c.block_on(actions::click_paced(
            &c.bot,
            &client,
            slot.max(0) as usize,
            mode,
            &c.cancel,
        )))
    });
    reg!("click_item", |c, needle: &str| -> RhaiResult<bool> {
        let client = c.client()?;
        let Some(slot) = c.bot.with_live_view(|v| actions::find_slot(v, needle)) else {
            return Ok(false);
        };
        c.map(c.block_on(actions::click_paced(
            &c.bot,
            &client,
            slot,
            ClickMode::Left,
            &c.cancel,
        )))?;
        Ok(true)
    });
    reg!("click_item", |c,
                        needle: &str,
                        mode: &str|
     -> RhaiResult<bool> {
        let client = c.client()?;
        let (kind, extra) = mode
            .split_once(' ')
            .map(|(a, b)| (a, Some(b)))
            .unwrap_or((mode, None));
        let mode = c.map(ClickMode::parse(kind, extra))?;
        let Some(slot) = c.bot.with_live_view(|v| actions::find_slot(v, needle)) else {
            return Ok(false);
        };
        c.map(c.block_on(actions::click_paced(&c.bot, &client, slot, mode, &c.cancel)))?;
        Ok(true)
    });
    reg!("close_gui", |c| -> RhaiResult<()> {
        let client = c.client()?;
        c.map(actions::close_container(&client).map(|_| ()))?;
        let _ = actions::guard(|| crate::bot::vanilla::close_inventory_screen(&client));
        Ok(())
    });
    reg!("sign_open", |c| -> RhaiResult<bool> {
        let client = c.client()?;
        Ok(actions::guard(|| crate::bot::vanilla::sign_editor(&client))
            .ok()
            .flatten()
            .is_some())
    });
    reg!("sign_lines", |c| -> RhaiResult<rhai::Array> {
        let client = c.client()?;
        let editor = actions::guard(|| crate::bot::vanilla::sign_editor(&client))
            .ok()
            .flatten();
        Ok(editor
            .map(|e| e.lines.iter().map(|l| Dynamic::from(l.clone())).collect())
            .unwrap_or_default())
    });
    reg!("edit_sign", |c, lines: rhai::Array| -> RhaiResult<bool> {
        let client = c.client()?;
        if lines.len() > 4 {
            return Err("a sign has 4 lines".into());
        }
        let lines: [String; 4] = std::array::from_fn(|i| {
            lines
                .get(i)
                .map(|l| l.clone().into_string().unwrap_or_else(|_| l.to_string()))
                .unwrap_or_default()
        });
        Ok(
            actions::guard(|| crate::bot::vanilla::finish_sign(&client, Some(lines)))
                .unwrap_or(false),
        )
    });
    reg!("close_sign", |c| -> RhaiResult<bool> {
        let client = c.client()?;
        Ok(actions::guard(|| crate::bot::vanilla::finish_sign(&client, None)).unwrap_or(false))
    });
    reg!("rename_item", |c, name: &str| -> RhaiResult<bool> {
        let client = c.client()?;
        let r = c.block_on(crate::bot::vanilla::type_anvil_name(
            &client, name, &c.cancel,
        ));
        match r {
            Ok(()) => Ok(true),
            Err(e) => {
                c.check()?;
                c.bot.warn(format!("[{}] rename_item: {e:#}", c.name));
                Ok(false)
            }
        }
    });
    reg!("open_container", |c,
                            x: Dynamic,
                            y: Dynamic,
                            z: Dynamic|
     -> RhaiResult<bool> {
        let pos = block_pos(&x, &y, &z)?;
        c.check()?;
        let r = c.block_on(actions::open_container(
            &c.bot,
            pos,
            Duration::from_secs(5),
            &c.cancel,
        ));
        match r {
            Ok(_) => Ok(true),
            Err(e) => {
                c.check()?;
                c.bot.warn(format!("[{}] open_container: {e:#}", c.name));
                Ok(false)
            }
        }
    });
    reg!("wait_gui", |c, timeout_ms: Dynamic| -> RhaiResult<bool> {
        let timeout_ms = int(&timeout_ms, "timeout")?;
        c.check()?;
        let r = c.block_on(actions::wait_for_gui(
            &c.bot,
            Duration::from_millis(timeout_ms.max(1) as u64),
            &c.cancel,
        ));
        Ok(c.map(r)?.is_some())
    });
    reg!("drop_slot", |c, slot: Dynamic| -> RhaiResult<()> {
        let slot = int(&slot, "slot")?;
        let client = c.client()?;
        c.map(c.block_on(actions::click_paced(
            &c.bot,
            &client,
            slot.max(0) as usize,
            ClickMode::DropAll,
            &c.cancel,
        )))
    });
    reg!("drop_item", |c, needle: &str| -> RhaiResult<bool> {
        let client = c.client()?;
        let Some(slot) = c.bot.with_live_view(|v| actions::find_slot(v, needle)) else {
            return Ok(false);
        };
        c.map(c.block_on(actions::click_paced(
            &c.bot,
            &client,
            slot,
            ClickMode::DropAll,
            &c.cancel,
        )))?;
        Ok(true)
    });

    // ---- events ----
    reg!("next_event", |c,
                        timeout_ms: Dynamic|
     -> RhaiResult<Dynamic> {
        let timeout_ms = int(&timeout_ms, "timeout")?;
        c.check()?;
        let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(0) as u64);
        loop {
            match c.events.borrow_mut().try_recv() {
                Ok(ev) => return Ok(event_map(&ev)),
                Err(TryRecvError::Lagged(_)) => continue,
                Err(TryRecvError::Closed) => return err("the bot was removed"),
                Err(TryRecvError::Empty) => {}
            }
            if Instant::now() >= deadline {
                return Ok(Dynamic::UNIT);
            }
            std::thread::sleep(Duration::from_millis(20));
            c.check()?;
        }
    });
    reg!("clear_events", |c| {
        let mut rx = c.events.borrow_mut();
        while !matches!(
            rx.try_recv(),
            Err(TryRecvError::Empty) | Err(TryRecvError::Closed)
        ) {}
    });
    reg!("wait_chat", |c,
                       pattern: &str,
                       timeout_ms: Dynamic|
     -> RhaiResult<Dynamic> {
        let timeout_ms = int(&timeout_ms, "timeout")?;
        c.check()?;
        let re = Regex::new(pattern).map_err(|e| format!("invalid regex: {e}"))?;
        let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(0) as u64);
        loop {
            match c.events.borrow_mut().try_recv() {
                Ok(ev @ BotEvent::Chat { .. }) if ev.chat_captures(&re).is_some() => {
                    let BotEvent::Chat { text, .. } = ev else {
                        unreachable!()
                    };
                    return Ok(text.into());
                }
                Ok(_) | Err(TryRecvError::Lagged(_)) => continue,
                Err(TryRecvError::Closed) => return err("the bot was removed"),
                Err(TryRecvError::Empty) => {}
            }
            if Instant::now() >= deadline {
                return Ok(Dynamic::UNIT);
            }
            std::thread::sleep(Duration::from_millis(20));
            c.check()?;
        }
    });
    reg!("wait_chat_match", |c,
                             pattern: &str,
                             timeout_ms: Dynamic|
     -> RhaiResult<Dynamic> {
        let timeout_ms = int(&timeout_ms, "timeout")?;
        c.check()?;
        let re = Regex::new(pattern).map_err(|e| format!("invalid regex: {e}"))?;
        let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(0) as u64);
        loop {
            match c.events.borrow_mut().try_recv() {
                Ok(ev @ BotEvent::Chat { .. }) => {
                    if let Some(caps) = ev.chat_captures(&re) {
                        let arr: Array = caps.into_iter().map(Dynamic::from).collect();
                        return Ok(arr.into());
                    }
                }
                Ok(_) | Err(TryRecvError::Lagged(_)) => continue,
                Err(TryRecvError::Closed) => return err("the bot was removed"),
                Err(TryRecvError::Empty) => {}
            }
            if Instant::now() >= deadline {
                return Ok(Dynamic::UNIT);
            }
            std::thread::sleep(Duration::from_millis(20));
            c.check()?;
        }
    });

    // ---- connection ----
    reg!("disconnect", |c| c.bot.disconnect());
    reg!("reconnect", |c| c.bot.connect());

    // ---- other bots ----
    reg!("bots", |c| -> Array {
        let _ = &c;
        crate::bot::all_bots()
            .iter()
            .map(|b| Dynamic::from(b.username()))
            .collect()
    });
    reg!("exec_on", |c, name: &str, line: &str| -> RhaiResult<bool> {
        c.check()?;
        match crate::bot::all_bots()
            .into_iter()
            .find(|b| b.username().eq_ignore_ascii_case(name))
        {
            Some(b) => {
                b.submit_line(line);
                Ok(true)
            }
            None => Ok(false),
        }
    });
    reg!("exec_all", |c, line: &str| -> RhaiResult<i64> {
        c.check()?;
        let bots = crate::bot::all_bots();
        for b in &bots {
            b.submit_line(line);
        }
        Ok(bots.len() as i64)
    });

    // helpers for strings
    engine.register_fn(
        "contains_ignore_case",
        |a: ImmutableString, b: ImmutableString| a.to_lowercase().contains(&b.to_lowercase()),
    );

    engine
}

/// Reference shown in the script editor.
pub const API_REFERENCE: &[(&str, &[(&str, &str)])] = &[
    (
        "Bot info",
        &[
            ("username() -> string", "The bot's username"),
            ("server() -> string", "Server address"),
            ("is_online() -> bool", "Whether the bot is in the world"),
            ("pos() -> #{x, y, z}", "Exact position (floats)"),
            ("block_pos() -> #{x, y, z}", "Block position (integers)"),
            ("x() / y() / z()", "Position components"),
            ("yaw() / pitch()", "Look direction in degrees"),
            ("health() / food() / saturation()", "Health 0-20, food 0-20"),
            (
                "xp_level() / dimension() / gamemode()",
                "Experience level, world id, gamemode",
            ),
            ("is_dead() / ping()", "Death state and latency in ms"),
            ("players() -> array", "Names in the tab list"),
            (
                "entities() -> array",
                "Nearby entities: #{id, kind, name, x, y, z, distance, is_player}",
            ),
            (
                "nearest_entity(query) -> map | ()",
                "query: \"nearest\", \"player\", \"hostile\", a name, a type or an id",
            ),
        ],
    ),
    (
        "DonutSMP",
        &[
            ("balance() -> float", "Current money balance (0 if untracked)"),
            (
                "money_made() / money_spent() -> float",
                "Totals since this account was last reset",
            ),
            ("profit() -> float", "Made minus spent"),
            ("profit_per_hour() -> float", "Profit per hour online"),
            (
                "shards() / kills() / deaths() -> int",
                "Sidebar numbers by label",
            ),
            ("sidebar() -> array", "The live sidebar lines as text"),
        ],
    ),
    (
        "Screens",
        &[
            (
                "show_screen(name) -> bool",
                "Open a built-in screen (\"stats\", ...) in the 3D view",
            ),
            ("show_info(title, text)", "Show a message screen with a Close button"),
            (
                "confirm(title, message) -> bool",
                "Ask Yes/No on the screen and wait for the answer",
            ),
            ("close_screens()", "Close every open screen on this bot"),
        ],
    ),
    (
        "Chat & commands",
        &[
            ("chat(text)", "Send a chat message"),
            ("command(cmd)", "Send a server command (with or without /)"),
            (
                "exec(line)",
                "Run any console line, including .commands (waits until done)",
            ),
            ("print(x) / log(text)", "Write to this bot's console"),
            ("run_macro(name) -> bool", "Start a macro"),
        ],
    ),
    (
        "Waiting & events",
        &[
            ("sleep(ms)", "Pause the script"),
            ("wait_ticks(n)", "Pause for n game ticks (20/s)"),
            (
                "wait_chat(regex, timeout_ms) -> string | ()",
                "Wait for a chat line; the regex may match the whole line (\"<Steve> hi\") or just the message (\"hi\")",
            ),
            (
                "wait_chat_match(regex, timeout_ms) -> array | ()",
                "Same, but returns the regex captures",
            ),
            (
                "next_event(timeout_ms) -> map | ()",
                "Next event: #{type, text, sender, title, ...}. Types: chat, spawn, death, gui_open, gui_close, title, subtitle, actionbar, player_join, player_leave, connected, disconnected",
            ),
            ("clear_events()", "Discard queued events"),
            ("now() -> int", "Unix time in milliseconds"),
            ("random(min, max) / random_float()", "Random numbers"),
            (
                "set_global(key, value) / get_global(key)",
                "Share values between scripts and bots",
            ),
        ],
    ),
    (
        "Movement",
        &[
            (
                "go_to(x, y, z [, timeout_s]) -> bool",
                "Pathfind to a block; true if it arrived (alias: pathfind)",
            ),
            (
                "goto_near(x, y, z, radius) -> bool",
                "Pathfind to within a radius",
            ),
            ("goto_xz(x, z) -> bool", "Pathfind to a column"),
            (
                "goto_reach(x, y, z) -> bool",
                "Get close enough to interact with a block",
            ),
            ("follow(player)", "Keep following a player (stop() to end)"),
            ("stop()", "Stop pathfinding, following and walking"),
            ("walk(dir [, ms])", "dir: forward, back, left, right, stop"),
            ("sprint(ms) / jump() / sneak(bool)", "Movement controls"),
            ("look(yaw, pitch) / look_at(x, y, z)", "Rotate the head"),
            ("look_at_entity(query) -> bool", "Look at an entity"),
            ("is_pathing() -> bool", "Whether the pathfinder is busy"),
        ],
    ),
    (
        "World",
        &[
            (
                "block(x, y, z) -> string",
                "Block id at a position, e.g. \"minecraft:stone\"",
            ),
            (
                "find_blocks(name, max, radius) -> array",
                "Nearest blocks of a type: [#{x, y, z}, ...]",
            ),
            (
                "mine(x, y, z) -> bool",
                "Break a block, walking into reach first; false if it didn't break",
            ),
            (
                "interact(x, y, z)",
                "Right click a block (walks into reach first)",
            ),
            ("use_item()", "Right click with the held item"),
            (
                "attack(query) -> bool",
                "Attack an entity (walks up to it first)",
            ),
            (
                "interact_entity(query) -> bool",
                "Right click an entity (walks up to it first)",
            ),
            ("respawn()", "Respawn after death"),
        ],
    ),
    (
        "Inventory & GUI",
        &[
            (
                "inventory() -> array",
                "Items: #{slot, id, name, count, lore, enchanted, durability}",
            ),
            ("held_item() -> map | ()", "Item in the main hand"),
            ("select_slot(1-9) / selected_slot()", "Hotbar selection"),
            ("equip(name) -> bool", "Hold a matching item"),
            ("count_item(name) -> int", "Total count of matching items"),
            (
                "find_item(name) -> int",
                "Slot of a matching item in the open GUI (or inventory), -1 if none",
            ),
            (
                "find_inventory_item(name) -> int",
                "Slot in the player inventory menu, -1 if none",
            ),
            (
                "slot_item(slot) -> map | ()",
                "Item in a slot of the open menu",
            ),
            (
                "gui_open() / gui_title() / gui_kind() / gui_size()",
                "Open GUI details",
            ),
            ("gui_items() -> array", "Items in the GUI's own slots"),
            (
                "open_container(x, y, z) -> bool",
                "Open a chest/furnace/... (walks into reach) and wait for it",
            ),
            ("wait_gui(timeout_ms) -> bool", "Wait until any GUI is open"),
            (
                "click(slot [, mode])",
                "mode: left, right, shift, middle, drop, dropall, double, \"swap 1\"",
            ),
            (
                "click_item(name [, mode]) -> bool",
                "Click the first slot whose item matches",
            ),
            ("drop_slot(slot) / drop_item(name)", "Throw items out"),
            ("close_gui()", "Close the open GUI (or the inventory)"),
            (
                "sign_open() -> bool",
                "Whether the server opened a sign for editing",
            ),
            (
                "sign_lines() -> array",
                "The 4 lines of the sign being edited",
            ),
            (
                "edit_sign([l1, l2, l3, l4]) -> bool",
                "Write the sign and press Done",
            ),
            ("close_sign() -> bool", "Press Done on the sign as it is"),
            (
                "rename_item(name) -> bool",
                "Type a name into the open anvil, like typing it in the game",
            ),
        ],
    ),
    (
        "Connection & other bots",
        &[
            ("disconnect() / reconnect()", "Leave or rejoin the server"),
            ("bots() -> array", "Usernames of every running bot"),
            (
                "exec_on(name, line) -> bool",
                "Run a console line on another bot (doesn't wait)",
            ),
            (
                "exec_all(line) -> int",
                "Run a console line on every bot, including this one",
            ),
        ],
    ),
    (
        "Rhai tips",
        &[
            ("`at ${x}, ${y}`", "String interpolation (backticks)"),
            (
                "s.trim()",
                "Trims s in place and returns nothing: `let m = ev.content; m.trim();`",
            ),
            (
                "s.to_lower() / s.to_upper()",
                "A lowercase / uppercase copy",
            ),
            ("s.contains(t) / s.starts_with(t)", "Substring checks"),
            ("s.split(sep) -> array", "Split a string"),
            ("parse_int(s) / parse_float(s)", "Text to number"),
            (
                "n.to_int() / n.to_float()",
                "Convert between ints and floats",
            ),
            (
                "x == ()",
                "Checks for \"nothing\" (e.g. a timed-out next_event)",
            ),
            (
                "try { … } catch (e) { … }",
                "Handle errors instead of stopping",
            ),
        ],
    ),
];

#[cfg(test)]
mod tests {
    /// Every function in the API reference must be a valid Rhai identifier
    /// (Rhai reserves some words such as `goto`).
    #[test]
    fn api_names_are_callable() {
        let engine = rhai::Engine::new();
        for (category, entries) in super::API_REFERENCE {
            if *category == "Rhai tips" {
                continue;
            }
            for (sig, _) in *entries {
                for part in sig.split(" / ") {
                    let name: String = part
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect();
                    if name.is_empty() {
                        continue;
                    }
                    let src = format!("fn __t() {{ {name}(1); }}");
                    if let Err(e) = engine.compile(&src) {
                        panic!("`{name}` can't be called from Rhai: {e}");
                    }
                }
            }
        }
    }

    /// Numbers can be passed as ints or floats to every API function (Rhai
    /// doesn't convert them automatically), and every function exists.
    #[test]
    fn api_accepts_ints_and_floats() {
        let dir = std::env::temp_dir().join(format!("basalt-script-test-{}", uuid::Uuid::new_v4()));
        let store =
            crate::config::ConfigStore::load(crate::config::AppPaths::from_dir(dir)).unwrap();
        let bot = crate::bot::detached_bot(store);
        let engine = super::build_engine(bot, "test".into(), crate::cancel::Cancel::new());
        let calls = [
            "look(1, 2)",
            "look(1.5, -2.5)",
            "look_at(1, 2, 3)",
            "look_at(1.0, 2, 3.5)",
            "block(1, 2, 3)",
            "block(1.5, 2.2, -3.7)",
            "find_blocks(\"stone\", 1, 2)",
            "find_blocks(\"stone\", 1.0, 2.5)",
            "sleep(1)",
            "sleep(1.5)",
            "random(1, 2)",
            "random(1.0, 2.5)",
            "random(1, 2.5)",
            "walk(\"forward\", 1)",
            "walk(\"stop\")",
            "sprint(1)",
            "go_to(1, 2, 3)",
            "go_to(1.5, 2, 3, 5)",
            "pathfind(1, 2, 3)",
            "goto_near(1, 2, 3, 4)",
            "goto_near(1.5, 2.5, 3.5, 2)",
            "goto_xz(1, 2.5)",
            "goto_reach(1, 2, 3)",
            "goto_reach(1.2, 2.9, 3.1)",
            "mine(1, 2, 3.7)",
            "interact(1, 2, 3)",
            "select_slot(1)",
            "select_slot(2.0)",
            "click(1)",
            "click(1.0, \"shift\")",
            "click(3, \"swap 2\")",
            "open_container(1, 2.5, 3)",
            "wait_gui(1)",
            "drop_slot(1)",
            "next_event(1)",
            "next_event(1.0)",
            "wait_chat(\"x\", 1)",
            "wait_chat_match(\"x\", 1.0)",
            "slot_item(0)",
            "slot_item(0.0)",
            "wait_ticks(1)",
            "inventory()",
            "gui_items()",
            "pos()",
            "block_pos()",
            "x() + y() + z()",
            "health()",
            "food()",
            "players()",
            "entities()",
            "nearest_entity(\"player\")",
            "held_item()",
            "count_item(\"bread\")",
            "find_item(\"bread\")",
            "find_inventory_item(\"bread\")",
            "gui_open()",
            "gui_title()",
            "gui_kind()",
            "gui_size()",
            "username()",
            "server()",
            "is_online()",
            "is_dead()",
            "ping()",
            "dimension()",
            "gamemode()",
            "yaw()",
            "pitch()",
            "saturation()",
            "xp_level()",
            "selected_slot()",
            "is_pathing()",
            "now()",
            "random_float()",
            "set_global(\"a\", 1)",
            "get_global(\"a\")",
            "bots()",
            "exec_on(\"nobody\", \".jump\")",
            "log(\"hi\")",
            "print(\"hi\")",
            "contains_ignore_case(\"AbC\", \"b\")",
            "clear_events()",
            "stop()",
            "equip(\"bread\")",
            "click_item(\"bread\")",
            "click_item(\"bread\", \"right\")",
            "drop_item(\"bread\")",
            "attack(\"hostile\")",
            "interact_entity(\"pig\")",
            "look_at_entity(\"pig\")",
            "use_item()",
            "jump()",
            "sneak(true)",
            "respawn()",
            "close_gui()",
            "sign_open()",
            "sign_lines()",
            "edit_sign([\"a\"])",
            "close_sign()",
            "rename_item(\"x\")",
            "follow(\"x\")",
            "run_macro(\"nope\")",
            "chat(\"hi\")",
            "command(\"help\")",
            "exec(\".echo hi\")",
        ];
        for call in calls {
            if let Err(e) = engine.eval::<rhai::Dynamic>(call) {
                let msg = e.to_string();
                assert!(!msg.contains("Function not found"), "{call}: {msg}");
            }
        }
        // our sleep (milliseconds) and log (prints) win over Rhai's built-ins
        let t = std::time::Instant::now();
        engine.eval::<()>("sleep(150); sleep(150.0)").unwrap();
        let took = t.elapsed();
        assert!(took >= std::time::Duration::from_millis(290), "{took:?}");
        assert!(took < std::time::Duration::from_secs(2), "{took:?}");
        engine
            .eval::<()>("log(5); log(2.5); log(true); log([1, 2])")
            .unwrap();
        // ints and floats both work as numbers
        assert_eq!(engine.eval::<i64>("random(5, 5)").unwrap(), 5);
        assert!(engine.eval::<f64>("random(1.0, 1.5)").unwrap() >= 1.0);
    }

    /// Stopping a script interrupts sleeps and loops promptly.
    #[test]
    fn stop_interrupts_sleep() {
        let dir = std::env::temp_dir().join(format!("basalt-script-test-{}", uuid::Uuid::new_v4()));
        let store =
            crate::config::ConfigStore::load(crate::config::AppPaths::from_dir(dir)).unwrap();
        let bot = crate::bot::detached_bot(store);
        for src in [
            "loop { sleep(1000); }",
            "loop { sleep(10000); }",
            "let i = 0; loop { i += 1; }",
        ] {
            let cancel = crate::cancel::Cancel::new();
            let (tx, rx) = std::sync::mpsc::channel();
            let (b, c, s) = (bot.clone(), cancel.clone(), src.to_owned());
            std::thread::spawn(move || {
                let engine = super::build_engine(b, "t".into(), c);
                let _ = tx.send(engine.run(&s).map_err(|e| e.to_string()));
            });
            std::thread::sleep(std::time::Duration::from_millis(300));
            cancel.cancel();
            let r = rx.recv_timeout(std::time::Duration::from_secs(3));
            assert!(r.is_ok(), "{src}: script didn't stop");
        }
    }

    /// None of our functions share a name with a Rhai built-in: a built-in
    /// with exact parameter types wins over ours (e.g. Rhai's own
    /// `sleep(seconds)` would shadow `sleep(ms)`), unless ours is listed in
    /// `TYPED_OVERRIDES` with exact-typed overloads.
    #[test]
    fn no_builtin_name_clashes() {
        let builtin: std::collections::HashSet<String> = rhai::Engine::new()
            .gen_fn_signatures(true)
            .iter()
            .filter_map(|sig| {
                sig.split('(')
                    .next()
                    .map(|n| n.trim().rsplit(' ').next().unwrap_or("").to_string())
            })
            .collect();
        let src = include_str!("script.rs");
        let mut clashes = Vec::new();
        for cap in regex::Regex::new(r#"(?:reg!\(|register_fn\()"(\w+)""#)
            .unwrap()
            .captures_iter(src)
        {
            let name = cap[1].to_string();
            if builtin.contains(&name)
                && !super::TYPED_OVERRIDES.contains(&name.as_str())
                && !clashes.contains(&name)
            {
                clashes.push(name);
            }
        }
        assert!(
            clashes.is_empty(),
            "these clash with Rhai built-ins: {clashes:?}"
        );
    }

    /// The example scripts run (on a bot that isn't connected) without type
    /// errors or missing functions; the only acceptable failure is "not
    /// connected".
    #[test]
    fn example_scripts_run() {
        let dir = std::env::temp_dir().join(format!("basalt-script-test-{}", uuid::Uuid::new_v4()));
        let store =
            crate::config::ConfigStore::load(crate::config::AppPaths::from_dir(dir)).unwrap();
        let bot = crate::bot::detached_bot(store);
        let mut handles = Vec::new();
        for (name, body) in crate::examples::EXAMPLE_SCRIPTS {
            let cancel = crate::cancel::Cancel::new();
            let (b, c, src) = (bot.clone(), cancel.clone(), body.to_string());
            let h = std::thread::spawn(move || {
                let engine = super::build_engine(b, "t".into(), c);
                engine.run(&src).map_err(|e| {
                    (
                        matches!(*e, rhai::EvalAltResult::ErrorTerminated(..)),
                        e.to_string(),
                    )
                })
            });
            handles.push((name, cancel, h));
        }
        std::thread::sleep(std::time::Duration::from_millis(1500));
        for (name, cancel, h) in handles {
            cancel.cancel();
            match h.join().unwrap() {
                Ok(()) => {}
                Err((true, _)) => {}
                Err((false, msg)) => assert!(msg.contains("is not connected"), "{name}: {msg}"),
            }
        }
    }

    /// Every registered function name appears in the API reference.
    #[test]
    fn registered_names_documented() {
        let src = include_str!("script.rs");
        let doc: String = super::API_REFERENCE
            .iter()
            .flat_map(|(_, e)| e.iter().map(|(sig, _)| sig.to_string()))
            .collect::<Vec<_>>()
            .join(" ");
        for cap in regex::Regex::new(r#"(?:reg!\(|register_fn\()"(\w+)""#)
            .unwrap()
            .captures_iter(src)
        {
            let name = &cap[1];
            if ["contains_ignore_case"].contains(&name) {
                continue;
            }
            assert!(
                doc.contains(&format!("{name}(")),
                "`{name}` is missing from API_REFERENCE"
            );
        }
    }
}
