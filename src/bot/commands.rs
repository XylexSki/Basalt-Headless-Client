//! The console: chat, server commands and Basalt's own client commands.
//!
//! - `hello` sends a chat message
//! - `/spawn` sends a server command
//! - `.goto 10 64 -20` runs a client command (the prefix is configurable)
//! - `..text` sends `.text` as chat

use std::{sync::Arc, time::Duration};

use anyhow::{Context, anyhow, bail};
use azalea::{BlockPos, Vec3};
use regex::Regex;

use super::stealth::AimAt;
use super::{
    Bot, LineKind,
    actions::{self, AuraTargets, ClickMode, GoalSpec},
};
use crate::{cancel::Cancel, chat::StyledText, util::split_args};

/// Where a command came from. Affects comment handling and messages.
#[derive(Clone, Debug)]
pub enum Source {
    Console,
    Macro(String),
    Script(String),
}

#[derive(Clone)]
pub struct ExecContext {
    pub cancel: Cancel,
    pub source: Source,
    /// Regex captures from a chat trigger ($0, $1, ...).
    pub captures: Vec<String>,
}

impl ExecContext {
    pub fn console() -> Self {
        Self {
            cancel: Cancel::new(),
            source: Source::Console,
            captures: Vec::new(),
        }
    }
}

pub struct CommandHelp {
    pub name: &'static str,
    pub usage: &'static str,
    pub help: &'static str,
    pub category: &'static str,
}

macro_rules! cmds {
    ($( $cat:literal => [ $( ($name:literal, $usage:literal, $help:literal) ),* $(,)? ] ),* $(,)?) => {
        &[ $( $( CommandHelp { name: $name, usage: $usage, help: $help, category: $cat }, )* )* ]
    };
}

pub const COMMANDS: &[CommandHelp] = cmds![
    "General" => [
        ("help", "help [command]", "List commands or show help for one"),
        ("say", "say <text>", "Send text as chat, even if it starts with the command prefix"),
        ("echo", "echo <text>", "Print text to this console only"),
        ("status", "status", "Show position, health, food, dimension and ping"),
        ("players", "players", "List online players (tab list)"),
        ("entities", "entities [radius]", "List nearby entities"),
        ("clear", "clear", "Clear this console"),
        ("cancel", "cancel", "Cancel console commands that are still running (goto, waitchat, ...)"),
    ],
    "Movement" => [
        ("goto", "goto <x> <y> <z> | goto <x> <z> | goto y <y>", "Pathfind to a position and wait until there"),
        ("near", "near <x> <y> <z> [radius]", "Pathfind to within a radius of a position"),
        ("follow", "follow <player> [distance]", "Keep following a player until .stop"),
        ("stop", "stop", "Stop pathfinding, following and walking"),
        ("walk", "walk <forward|back|left|right|stop> [ms]", "Walk in a direction (optionally for some time)"),
        ("sprint", "sprint [ms]", "Sprint forward (optionally for some time)"),
        ("jump", "jump", "Jump once"),
        ("sneak", "sneak [on|off]", "Toggle or set sneaking"),
        ("look", "look <yaw> <pitch>", "Set the look direction in degrees"),
        ("lookat", "lookat <x> <y> <z> | lookat <player|entity>", "Look at a position or entity"),
        ("turn", "turn <degrees>", "Turn left/right relative to the current direction"),
    ],
    "Interaction" => [
        ("use", "use", "Use the held item (right click)"),
        ("interact", "interact <x> <y> <z>", "Right click a block (walks into reach first)"),
        ("mine", "mine <x> <y> <z>", "Break a block (walks into reach first)"),
        ("attack", "attack [nearest|player|hostile|<name>|<type>|<id>]", "Attack an entity once (walks up to it first)"),
        ("rightclick", "rightclick [nearest|<name>|<type>|<id>]", "Right click an entity (walks up to it first)"),
        ("killaura", "killaura [range] [hostile|players|all] | killaura off", "Automatically attack nearby targets"),
        ("findblock", "findblock <block> [count] [radius]", "Find the nearest blocks of a type"),
        ("block", "block <x> <y> <z>", "Show which block is at a position"),
        ("respawn", "respawn", "Respawn after dying"),
    ],
    "Inventory & GUI" => [
        ("inv", "inv", "List the items in the inventory"),
        ("slot", "slot <1-9>", "Select a hotbar slot"),
        ("equip", "equip <item>", "Hold an item from the inventory"),
        ("gui", "gui", "Show the open GUI (container) and its slots"),
        ("open", "open <x> <y> <z>", "Open a container (walks into reach) and wait for the GUI"),
        ("click", "click <slot> [left|right|shift|middle|drop|dropall|double|swap <1-9>]", "Click a slot in the open GUI (or inventory)"),
        ("clickitem", "clickitem <name> [left|right|shift|...]", "Click the first slot whose item name/id contains the text"),
        ("waitgui", "waitgui [seconds]", "Wait until a GUI is open"),
        ("close", "close", "Close the open GUI (or the inventory or sign editor)"),
        ("sign", "sign | sign <line 1> | <line 2> | <line 3> | <line 4> | sign done", "Show, fill in or finish the sign the server opened for editing"),
        ("rename", "rename <name>", "Type a name into the open anvil (like typing it in the game)"),
        ("drop", "drop <slot|held|all> [one]", "Drop a slot's items (all = whole inventory)"),
        ("dropcursor", "dropcursor", "Drop the item held on the cursor"),
    ],
    "Automation" => [
        ("wait", "wait <ms>", "Pause (for macros)"),
        ("waitticks", "waitticks <ticks>", "Pause for game ticks (20 per second)"),
        ("waitchat", "waitchat <regex> [seconds]", "Wait until a chat message matches"),
        ("macro", "macro <name> | macro stop [name] | macro list", "Run or stop a macro"),
        ("script", "script <file> | script stop [file] | script list", "Run or stop a script"),
    ],
    "Screens" => [
        ("screen", "screen <name> | screen list", "Open a custom screen (stats, ...) in the 3D view"),
        ("confirm", "confirm <question>", "Ask a yes/no question on the screen and wait (for macros)"),
        ("resetstats", "resetstats", "Reset this account's DonutSMP statistics"),
    ],
    "Connection" => [
        ("reconnect", "reconnect", "Reconnect to the server"),
        ("disconnect", "disconnect", "Disconnect from the server"),
    ],
];

/// Replace `$0..$9` with chat trigger captures and `{name}`, `{x}`, `{y}`,
/// `{z}`, `{server}` with live values.
fn substitute(bot: &Bot, line: &str, ctx: &ExecContext) -> String {
    let mut out = line.to_owned();
    if !ctx.captures.is_empty() {
        for (i, cap) in ctx.captures.iter().enumerate().rev() {
            out = out.replace(&format!("${i}"), cap);
        }
    }
    if out.contains('{') {
        let view = bot.view();
        let [x, y, z] = view.block_pos();
        out = out
            .replace("{name}", &bot.username())
            .replace("{x}", &x.to_string())
            .replace("{y}", &y.to_string())
            .replace("{z}", &z.to_string())
            .replace("{server}", &bot.settings.read().server)
            .replace("{health}", &format!("{:.0}", view.health))
            .replace("{food}", &view.food.to_string());
    }
    out
}

/// Execute one console line.
pub async fn execute(bot: &Arc<Bot>, line: &str, ctx: &ExecContext) -> anyhow::Result<()> {
    if ctx.cancel.is_cancelled() {
        bail!("cancelled");
    }
    let line = substitute(bot, line, ctx);
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    // `#` starts a comment in macros (in the console it's normal chat)
    if !matches!(ctx.source, Source::Console) && trimmed.starts_with('#') {
        return Ok(());
    }
    let prefix = bot.store.read().settings.command_prefix.clone();
    let prefix = if prefix.is_empty() {
        ".".to_owned()
    } else {
        prefix
    };
    if let Some(rest) = trimmed.strip_prefix(&prefix) {
        if rest.starts_with(&prefix) {
            // escaped: `..hi` sends `.hi`
            return send_chat(bot, &trimmed[prefix.len()..]);
        }
        return client_command(bot, rest, ctx).await;
    }
    send_chat(bot, trimmed)
}

/// Handle a console line right away when it's a chat message, so messages
/// typed quickly keep their order (they share one rate-limited queue).
/// Returns `None` for client commands, which run as tasks.
pub fn try_chat_now(bot: &Arc<Bot>, line: &str, ctx: &ExecContext) -> Option<anyhow::Result<()>> {
    let line = substitute(bot, line, ctx);
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Some(Ok(()));
    }
    let prefix = bot.store.read().settings.command_prefix.clone();
    let prefix = if prefix.is_empty() {
        ".".to_owned()
    } else {
        prefix
    };
    match trimmed.strip_prefix(&prefix) {
        None => Some(send_chat(bot, trimmed)),
        Some(rest) if rest.starts_with(&prefix) => Some(send_chat(bot, rest)),
        Some(rest) => {
            let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            name.eq_ignore_ascii_case("say")
                .then(|| send_chat(bot, args.trim()))
        }
    }
}

pub(crate) fn send_chat(bot: &Bot, text: &str) -> anyhow::Result<()> {
    let client = bot.require_client()?;
    if !bot.is_online() {
        bail!(
            "{} is still connecting; chat and commands work once it's in the game",
            bot.username()
        );
    }
    let len = text.chars().count();
    let limit = if text.starts_with('/') { 32767 } else { 256 };
    if len > limit {
        bail!("message is too long ({len} characters, the limit is {limit})");
    }
    if text.chars().any(|c| c == '§' || c.is_control()) {
        bail!("chat messages can't contain § or control characters");
    }
    // a person can't type faster than about a message a second, and
    // vanilla servers kick for chat spam
    let wait = super::stealth::reserve_chat(bot)?;
    if wait.is_zero() {
        actions::guard(|| client.chat(text))?;
    } else {
        let text = text.to_owned();
        crate::runtime::spawn(async move {
            tokio::time::sleep(wait).await;
            let _ = actions::guard(|| client.chat(&text));
        });
    }
    Ok(())
}

fn parse_i32(s: &str, what: &str) -> anyhow::Result<i32> {
    s.trim()
        .trim_end_matches(',')
        .parse::<f64>()
        .map(|v| v.floor() as i32)
        .map_err(|_| anyhow!("`{s}` isn't a valid {what}"))
}

fn parse_f64(s: &str, what: &str) -> anyhow::Result<f64> {
    s.trim()
        .trim_end_matches(',')
        .parse::<f64>()
        .map_err(|_| anyhow!("`{s}` isn't a valid {what}"))
}

/// Coordinates, with `~` meaning "relative to the bot".
fn parse_coord(s: &str, current: f64, what: &str) -> anyhow::Result<f64> {
    if let Some(rest) = s.strip_prefix('~') {
        let off = if rest.is_empty() {
            0.0
        } else {
            parse_f64(rest, what)?
        };
        Ok(current + off)
    } else {
        parse_f64(s, what)
    }
}

fn parse_block_pos(bot: &Bot, args: &[String]) -> anyhow::Result<BlockPos> {
    if args.len() < 3 {
        bail!("expected x y z");
    }
    let p = bot.with_view(|v| v.position);
    Ok(BlockPos::new(
        parse_coord(&args[0], p[0], "x")?.floor() as i32,
        parse_coord(&args[1], p[1], "y")?.floor() as i32,
        parse_coord(&args[2], p[2], "z")?.floor() as i32,
    ))
}

fn ms_arg(args: &[String], idx: usize) -> anyhow::Result<Option<Duration>> {
    match args.get(idx) {
        None => Ok(None),
        Some(s) => {
            let ms: u64 = s
                .parse()
                .map_err(|_| anyhow!("`{s}` isn't a number of milliseconds"))?;
            Ok(Some(Duration::from_millis(ms)))
        }
    }
}

async fn client_command(bot: &Arc<Bot>, rest: &str, ctx: &ExecContext) -> anyhow::Result<()> {
    let args = split_args(rest);
    let Some((name, args)) = args.split_first() else {
        bail!("type .help for a list of commands");
    };
    let name = name.to_ascii_lowercase();
    let raw_rest = rest
        .trim_start()
        .split_once(char::is_whitespace)
        .map(|(_, r)| r.trim())
        .unwrap_or("");
    let cancel = &ctx.cancel;

    match name.as_str() {
        "help" | "?" => {
            let prefix = bot.store.read().settings.command_prefix.clone();
            if let Some(topic) = args.first() {
                let topic = topic.trim_start_matches(&prefix).to_ascii_lowercase();
                let cmd = COMMANDS
                    .iter()
                    .find(|c| c.name == topic)
                    .with_context(|| format!("no command `{topic}`"))?;
                bot.info(format!("{prefix}{}  —  {}", cmd.usage, cmd.help));
            } else {
                let mut cat = "";
                for c in COMMANDS {
                    if c.category != cat {
                        cat = c.category;
                        bot.log(
                            LineKind::Success,
                            StyledText::plain(format!("— {cat} —"), 0x7EE787),
                        );
                    }
                    bot.info(format!("  {prefix}{:<34} {}", c.usage, c.help));
                }
                bot.info(
                    "Anything else is sent as chat; lines starting with / are server commands.",
                );
            }
        }
        "say" => send_chat(bot, raw_rest)?,
        "echo" | "print" | "log" => bot.log(LineKind::Script, raw_rest),
        "clear" | "cls" => bot.clear_console(),
        "cancel" | "abort" => {
            // only meaningful from the console; macros/scripts have their own stop
            bot.cancel_console_commands();
            actions::stop_movement(bot);
            bot.info("Cancelled running console commands");
        }
        "status" | "pos" | "where" | "health" => {
            let v = bot.view();
            if !v.in_world || !bot.is_online() {
                bail!(
                    "{} isn't in the game ({})",
                    bot.username(),
                    bot.status.read().label()
                );
            }
            bot.info(format!(
                "Position {:.1} {:.1} {:.1} facing {} (yaw {:.0}, pitch {:.0})",
                v.position[0],
                v.position[1],
                v.position[2],
                v.facing(),
                v.yaw,
                v.pitch
            ));
            bot.info(format!(
                "Health {:.1}/20, food {}/20 (saturation {:.1}), level {} | {} | {} | ping {}",
                v.health,
                v.food,
                v.saturation,
                v.xp_level,
                v.dimension,
                v.gamemode,
                v.ping.map(|p| format!("{p}ms")).unwrap_or("?".into())
            ));
        }
        "players" | "list" | "online" => {
            let players = bot.with_view(|v| v.players.clone());
            bot.info(format!("{} players online:", players.len()));
            let names: Vec<String> = players
                .iter()
                .map(|p| format!("{} ({}ms)", p.name, p.latency))
                .collect();
            for chunk in names.chunks(8) {
                bot.info(format!("  {}", chunk.join(", ")));
            }
        }
        "entities" | "nearby" => {
            let radius = args
                .first()
                .map(|r| parse_f64(r, "radius"))
                .transpose()?
                .unwrap_or(32.0);
            let entities = bot.with_view(|v| v.entities.clone());
            let list: Vec<_> = entities.iter().filter(|e| e.distance <= radius).collect();
            bot.info(format!("{} entities within {radius} blocks:", list.len()));
            for e in list.iter().take(40) {
                bot.info(format!(
                    "  #{:<6} {:<20} {:>5.1}m  at {:.0} {:.0} {:.0}",
                    e.id, e.name, e.distance, e.pos[0], e.pos[1], e.pos[2]
                ));
            }
        }

        // ---- movement ----
        "goto" | "go" | "pathfind" => {
            let client = bot.require_client()?;
            let spec = match args.len() {
                2 if args[0].eq_ignore_ascii_case("y") => GoalSpec::Y(parse_i32(&args[1], "y")?),
                2 => {
                    let p = bot.with_view(|v| v.position);
                    GoalSpec::Xz(
                        parse_coord(&args[0], p[0], "x")?.floor() as i32,
                        parse_coord(&args[1], p[2], "z")?.floor() as i32,
                    )
                }
                3 => GoalSpec::Block(parse_block_pos(bot, args)?),
                _ => bail!("usage: goto <x> <y> <z> | goto <x> <z> | goto y <y>"),
            };
            bot.info(format!("Pathfinding to {}…", spec.describe()));
            let msg = actions::goto(&client, &spec, cancel, Duration::from_secs(600)).await?;
            bot.success(msg);
        }
        "near" => {
            let client = bot.require_client()?;
            let pos = parse_block_pos(bot, args)?;
            let radius = args
                .get(3)
                .map(|r| parse_f64(r, "radius"))
                .transpose()?
                .unwrap_or(3.0) as f32;
            let spec = GoalSpec::Near(pos.center(), radius);
            bot.info(format!("Pathfinding {}…", spec.describe()));
            let msg = actions::goto(&client, &spec, cancel, Duration::from_secs(600)).await?;
            bot.success(msg);
        }
        "follow" => {
            let player = args
                .first()
                .context("usage: follow <player> [distance]")?
                .clone();
            let distance = args
                .get(1)
                .map(|d| parse_f64(d, "distance"))
                .transpose()?
                .unwrap_or(2.5) as f32;
            actions::follow(bot, player.clone(), distance)?;
            bot.success(format!("Following {player} (use .stop to stop)"));
        }
        "stop" => {
            actions::stop_movement(bot);
            bot.success("Stopped moving");
        }
        "walk" | "move" => {
            let dir = args
                .first()
                .context("usage: walk <forward|back|left|right|stop> [ms]")?;
            let d =
                actions::parse_walk(dir).with_context(|| format!("unknown direction `{dir}`"))?;
            actions::walk(bot, d, ms_arg(args, 1)?)?;
        }
        "sprint" => actions::sprint(bot, ms_arg(args, 0)?)?,
        "jump" => {
            let client = bot.require_client()?;
            actions::close_gui_for_movement(&client);
            actions::guard(|| client.jump())?;
        }
        "sneak" | "crouch" => {
            let client = bot.require_client()?;
            let current = bot.with_view(|v| v.crouching);
            let on = match args.first().map(|s| s.to_ascii_lowercase()) {
                Some(s) if s == "on" || s == "true" => true,
                Some(s) if s == "off" || s == "false" => false,
                _ => !current,
            };
            actions::close_gui_for_movement(&client);
            actions::guard(|| client.set_crouching(on))?;
            bot.info(if on { "Sneaking" } else { "Stopped sneaking" });
        }
        "look" => {
            let client = bot.require_client()?;
            if args.len() < 2 {
                bail!("usage: look <yaw> <pitch>");
            }
            let yaw = parse_f64(&args[0], "yaw")? as f32;
            let pitch = (parse_f64(&args[1], "pitch")? as f32).clamp(-90.0, 90.0);
            actions::look_wait(&client, AimAt::Angles { yaw, pitch }, cancel).await?;
        }
        "turn" => {
            let client = bot.require_client()?;
            let deg = parse_f64(args.first().context("usage: turn <degrees>")?, "angle")? as f32;
            let (yaw, pitch) = bot.with_view(|v| (v.yaw, v.pitch));
            actions::look_wait(
                &client,
                AimAt::Angles {
                    yaw: yaw + deg,
                    pitch,
                },
                cancel,
            )
            .await?;
        }
        "lookat" => {
            let client = bot.require_client()?;
            if args.len() >= 3 && (args[0].parse::<f64>().is_ok() || args[0].starts_with('~')) {
                let p = bot.with_view(|v| v.position);
                let target = Vec3::new(
                    parse_coord(&args[0], p[0], "x")?,
                    parse_coord(&args[1], p[1], "y")?,
                    parse_coord(&args[2], p[2], "z")?,
                );
                actions::look_wait(&client, AimAt::Point(target), cancel).await?;
            } else {
                let query = args.first().map(String::as_str).unwrap_or("player");
                let target = bot
                    .with_view(|v| actions::find_entity(v, query))
                    .with_context(|| format!("can't see `{query}`"))?;
                let entity = actions::ecs_entity(&client, target.id)
                    .context("that entity is no longer loaded")?;
                actions::look_wait(&client, AimAt::entity(entity), cancel).await?;
                bot.info(format!("Looking at {}", target.name));
            }
        }

        // ---- interaction ----
        "use" | "useitem" => {
            let client = bot.require_client()?;
            actions::use_item(&client)?;
        }
        "interact" | "rclick" => {
            let client = bot.require_client()?;
            let pos = parse_block_pos(bot, args)?;
            actions::interact_block(&client, pos, cancel).await?;
        }
        "mine" | "break" | "dig" => {
            let client = bot.require_client()?;
            let pos = parse_block_pos(bot, args)?;
            let block = actions::block_at(&client, pos)?.unwrap_or_else(|| "unloaded".into());
            bot.info(format!("Mining {block} at {} {} {}…", pos.x, pos.y, pos.z));
            actions::mine(&client, pos, cancel, Duration::from_secs(60)).await?;
            bot.success("Done mining");
        }
        "attack" | "hit" => {
            let client = bot.require_client()?;
            let query = args.first().map(String::as_str).unwrap_or("nearest");
            let target = bot
                .with_view(|v| actions::find_entity(v, query))
                .with_context(|| format!("can't see `{query}`"))?;
            actions::attack_reach(&client, &target, cancel).await?;
            bot.info(format!("Attacked {}", target.name));
        }
        "rightclick" | "interactentity" => {
            let client = bot.require_client()?;
            let query = args.first().map(String::as_str).unwrap_or("nearest");
            let target = bot
                .with_view(|v| actions::find_entity(v, query))
                .with_context(|| format!("can't see `{query}`"))?;
            actions::interact_entity_reach(&client, &target, cancel).await?;
            bot.info(format!("Right clicked {}", target.name));
        }
        "killaura" | "aura" => {
            if args
                .first()
                .is_some_and(|a| a.eq_ignore_ascii_case("off") || a.eq_ignore_ascii_case("stop"))
            {
                if let Some(h) = bot.tasks.lock().killaura.take() {
                    h.abort();
                }
                bot.success("Killaura off");
            } else {
                let range = args
                    .first()
                    .map(|r| parse_f64(r, "range"))
                    .transpose()?
                    .unwrap_or(3.5)
                    .clamp(1.0, 6.0);
                let targets = match args.get(1).map(|s| s.to_ascii_lowercase()).as_deref() {
                    None | Some("hostile") | Some("mobs") => AuraTargets::Hostile,
                    Some("players") | Some("player") => AuraTargets::Players,
                    Some("all") => AuraTargets::All,
                    Some(other) => bail!("unknown target type `{other}` (hostile, players, all)"),
                };
                actions::killaura(bot, range, targets)?;
                bot.success(format!(
                    "Killaura on ({targets:?}, {range} blocks). `.killaura off` to stop."
                ));
            }
        }
        "findblock" | "find" => {
            let client = bot.require_client()?;
            let name = args
                .first()
                .context("usage: findblock <block> [count] [radius]")?;
            let count = args
                .get(1)
                .map(|c| c.parse::<usize>())
                .transpose()?
                .unwrap_or(5)
                .clamp(1, 100);
            let radius = args
                .get(2)
                .map(|r| parse_f64(r, "radius"))
                .transpose()?
                .unwrap_or(64.0);
            let found = actions::find_blocks(&client, name, count, radius)?;
            if found.is_empty() {
                bot.warn(format!(
                    "No {name} found within {radius} blocks (only loaded chunks are searched)"
                ));
            } else {
                for p in found {
                    bot.info(format!("  {name} at {} {} {}", p.x, p.y, p.z));
                }
            }
        }
        "block" => {
            let client = bot.require_client()?;
            let pos = parse_block_pos(bot, args)?;
            let block =
                actions::block_at(&client, pos)?.unwrap_or_else(|| "(chunk not loaded)".into());
            bot.info(format!("{} {} {}: {block}", pos.x, pos.y, pos.z));
        }
        "respawn" => {
            let client = bot.require_client()?;
            actions::respawn(&client)?;
            bot.info("Respawn requested");
        }

        // ---- inventory ----
        "inv" | "inventory" | "items" => {
            let v = bot.live_view();
            let mut any = false;
            for (slot, item) in v.inventory.iter().enumerate() {
                if let Some(item) = item {
                    any = true;
                    let label = match slot {
                        0 => "craft out".to_owned(),
                        1..=4 => format!("craft {slot}"),
                        5 => "helmet".into(),
                        6 => "chestplate".into(),
                        7 => "leggings".into(),
                        8 => "boots".into(),
                        36..=44 => format!("hotbar {}", slot - 35),
                        45 => "offhand".into(),
                        _ => format!("slot {slot}"),
                    };
                    bot.info(format!(
                        "  [{slot:>2}] {label:<11} {}x {} ({})",
                        item.count,
                        item.plain_name(),
                        item.id
                    ));
                }
            }
            if !any {
                bot.info("The inventory is empty");
            }
        }
        "slot" | "hotbar" | "select" => {
            let client = bot.require_client()?;
            let n: u8 = args
                .first()
                .context("usage: slot <1-9>")?
                .parse()
                .ok()
                .filter(|n| (1..=9).contains(n))
                .context("hotbar slots are 1-9")?;
            actions::select_hotbar(&client, n - 1)?;
        }
        "equip" | "hold" => {
            let needle = raw_rest;
            if needle.is_empty() {
                bail!("usage: equip <item>");
            }
            let msg = actions::equip(bot, needle)?;
            bot.success(msg);
        }
        "gui" | "container" | "menu" => {
            let v = bot.live_view();
            match &v.container {
                None => bot.info("No GUI is open. Slot numbers for the inventory: hotbar 36-44, main 9-35, armor 5-8, offhand 45."),
                Some(c) => {
                    bot.info(format!("GUI \"{}\" ({}, window {}, {} slots):", c.title.to_plain(), c.kind, c.window_id, c.container_slots));
                    for item in c.slots.iter().take(c.container_slots).flatten() {
                        let lore = item.lore.first().map(|l| format!(" — {}", l.to_plain())).unwrap_or_default();
                        bot.info(format!("  [{:>2}] {}x {}{lore}", item.slot, item.count, item.plain_name()));
                    }
                    bot.info(format!("Your inventory is slots {}-{} of this GUI.", c.container_slots, c.slots.len().saturating_sub(1)));
                }
            }
        }
        "open" => {
            let pos = parse_block_pos(bot, args)?;
            let title = actions::open_container(bot, pos, Duration::from_secs(5), cancel).await?;
            bot.success(format!("Opened \"{title}\""));
        }
        "click" => {
            let client = bot.require_client()?;
            let slot: usize = args
                .first()
                .context(
                    "usage: click <slot> [left|right|shift|middle|drop|dropall|double|swap N]",
                )?
                .parse()
                .map_err(|_| anyhow!("the slot must be a number (see .gui)"))?;
            let mode = match args.get(1) {
                Some(m) => ClickMode::parse(m, args.get(2).map(String::as_str))?,
                None => ClickMode::Left,
            };
            actions::click_paced(bot, &client, slot, mode, cancel).await?;
        }
        "clickitem" | "clickname" => {
            let client = bot.require_client()?;
            if args.is_empty() {
                bail!("usage: clickitem <name> [left|right|shift|...]");
            }
            // the last word is a click type if it parses as one
            let (needle, mode) = match args.last().and_then(|m| ClickMode::parse(m, None).ok()) {
                Some(mode) if args.len() > 1 => (args[..args.len() - 1].join(" "), mode),
                _ => (args.join(" "), ClickMode::Left),
            };
            let view = bot.live_view();
            let slot = actions::find_slot(&view, &needle)
                .with_context(|| format!("no slot with `{needle}`"))?;
            let name = view
                .active_slots()
                .get(slot)
                .cloned()
                .flatten()
                .map(|i| i.plain_name())
                .unwrap_or_default();
            actions::click_paced(bot, &client, slot, mode, cancel).await?;
            bot.info(format!("Clicked slot {slot} ({name})"));
        }
        "waitgui" => {
            let secs = args
                .first()
                .map(|s| parse_f64(s, "seconds"))
                .transpose()?
                .unwrap_or(10.0);
            match actions::wait_for_gui(bot, Duration::from_secs_f64(secs.max(0.1)), cancel).await?
            {
                Some(title) => bot.info(format!("GUI open: \"{title}\"")),
                None => bail!("no GUI opened within {secs}s"),
            }
        }
        "close" | "closegui" => {
            let client = bot.require_client()?;
            let closed = actions::close_container(&client)?
                || actions::guard(|| crate::bot::vanilla::finish_sign(&client, None))?
                || actions::guard(|| crate::bot::vanilla::close_inventory_screen(&client))?;
            if !closed {
                bot.info("No GUI is open");
            }
        }
        "sign" => {
            let client = bot.require_client()?;
            let editor = actions::guard(|| crate::bot::vanilla::sign_editor(&client))?.context(
                "no sign is open for editing (the server opens it, e.g. after placing a sign)",
            )?;
            let rest = raw_rest.trim();
            if rest.is_empty() {
                bot.info(format!(
                    "Sign at {} {} {} ({} side):",
                    editor.pos.x,
                    editor.pos.y,
                    editor.pos.z,
                    if editor.front { "front" } else { "back" }
                ));
                for (i, l) in editor.lines.iter().enumerate() {
                    bot.info(format!("  {}: {l}", i + 1));
                }
            } else if rest.eq_ignore_ascii_case("done") {
                actions::guard(|| crate::bot::vanilla::finish_sign(&client, None))?;
            } else {
                let parts: Vec<&str> = rest.split('|').map(str::trim).collect();
                if parts.len() > 4 {
                    bail!("a sign has 4 lines (separate them with |)");
                }
                let lines: [String; 4] = std::array::from_fn(|i| {
                    parts.get(i).map(|s| s.to_string()).unwrap_or_default()
                });
                actions::guard(|| crate::bot::vanilla::finish_sign(&client, Some(lines)))?;
            }
        }
        "rename" => {
            let client = bot.require_client()?;
            crate::bot::vanilla::type_anvil_name(&client, raw_rest.trim(), cancel).await?;
        }
        "drop" | "throw" => {
            let client = bot.require_client()?;
            let which = args
                .first()
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_else(|| "held".into());
            let one = args.get(1).is_some_and(|s| s.eq_ignore_ascii_case("one"));
            let mode = if one {
                ClickMode::Drop
            } else {
                ClickMode::DropAll
            };
            let view = bot.live_view();
            match which.as_str() {
                "held" | "hand" => {
                    let slot = 36 + view.selected_slot as usize;
                    if view.container.is_some() {
                        bail!("close the open GUI first");
                    }
                    actions::click_paced(bot, &client, slot, mode, cancel).await?;
                }
                "all" | "everything" => {
                    if view.container.is_some() {
                        bail!("close the open GUI first");
                    }
                    let slots: Vec<usize> = view
                        .inventory
                        .iter()
                        .enumerate()
                        .filter(|(i, s)| *i >= 9 && s.is_some())
                        .map(|(i, _)| i)
                        .collect();
                    for slot in &slots {
                        actions::click_paced(bot, &client, *slot, ClickMode::DropAll, cancel)
                            .await?;
                    }
                    bot.info(format!("Dropped {} stacks", slots.len()));
                }
                n => {
                    let slot: usize = n
                        .parse()
                        .map_err(|_| anyhow!("drop <slot|held|all> [one]"))?;
                    actions::click_paced(bot, &client, slot, mode, cancel).await?;
                }
            }
        }
        "dropcursor" => {
            let client = bot.require_client()?;
            actions::drop_cursor(&client)?;
        }

        // ---- automation ----
        "wait" | "sleep" | "delay" => {
            let ms: u64 = args
                .first()
                .context("usage: wait <ms>")?
                .parse()
                .map_err(|_| anyhow!("wait takes milliseconds, e.g. `wait 500`"))?;
            if !cancel.sleep(Duration::from_millis(ms)).await {
                bail!("cancelled");
            }
        }
        "waitticks" => {
            let client = bot.require_client()?;
            let n: u32 = args.first().context("usage: waitticks <ticks>")?.parse()?;
            actions::wait_ticks(&client, n, cancel).await?;
        }
        "waitchat" => {
            let pattern = args.first().context("usage: waitchat <regex> [seconds]")?;
            let re = Regex::new(pattern).map_err(|e| anyhow!("invalid regex: {e}"))?;
            let secs = args
                .get(1)
                .map(|s| parse_f64(s, "seconds"))
                .transpose()?
                .unwrap_or(30.0);
            let mut rx = bot.subscribe();
            let deadline = tokio::time::Instant::now() + Duration::from_secs_f64(secs);
            loop {
                tokio::select! {
                    ev = rx.recv() => match ev {
                        Ok(ev) if ev.chat_captures(&re).is_some() => break,
                        Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                        Err(_) => bail!("the bot was removed"),
                    },
                    _ = tokio::time::sleep_until(deadline) => bail!("no matching chat message within {secs}s"),
                    _ = cancel.cancelled() => bail!("cancelled"),
                }
            }
        }
        "macro" | "m" => {
            let sub = args
                .first()
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            match sub.as_str() {
                "" => bail!("usage: macro <name> | macro stop [name] | macro list"),
                "list" | "ls" => {
                    let cfg = bot.store.read();
                    if cfg.macros.is_empty() {
                        bot.info("No macros yet. Create them on the Macros page.");
                    }
                    for m in &cfg.macros {
                        let triggers: Vec<String> = m.triggers.iter().map(|t| t.label()).collect();
                        bot.info(format!(
                            "  {}{} {}",
                            m.name,
                            if m.enabled { "" } else { " (disabled)" },
                            if triggers.is_empty() {
                                "[manual]".to_owned()
                            } else {
                                format!("[{}]", triggers.join(", "))
                            }
                        ));
                    }
                    let running = crate::macros::running_on(bot.id);
                    if !running.is_empty() {
                        bot.info(format!("Running: {}", running.join(", ")));
                    }
                }
                "stop" => {
                    let n = crate::macros::stop_macros(bot.id, args.get(1).map(String::as_str));
                    bot.info(format!("Stopped {n} macro run(s)"));
                }
                _ => {
                    let name = args.join(" ");
                    let id = bot
                        .store
                        .read()
                        .macro_by_name(&name)
                        .map(|m| m.id)
                        .with_context(|| format!("no macro named `{name}`"))?;
                    if !crate::macros::run_macro_id(bot, id, Vec::new()) {
                        bail!("that macro is already running on this bot");
                    }
                }
            }
        }
        "script" | "s" => {
            let sub = args
                .first()
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            match sub.as_str() {
                "" => bail!("usage: script <file> | script stop [file] | script list"),
                "list" | "ls" => {
                    let files = crate::script::list_scripts(&bot.store.paths.scripts_dir);
                    bot.info(format!(
                        "Scripts: {}",
                        if files.is_empty() {
                            "(none)".into()
                        } else {
                            files.join(", ")
                        }
                    ));
                    let running = crate::script::running_for(bot.id);
                    if !running.is_empty() {
                        bot.info(format!("Running here: {}", running.join(", ")));
                    }
                }
                "stop" => {
                    let n = crate::script::stop_scripts(bot.id, args.get(1).map(String::as_str));
                    bot.info(format!("Stopped {n} script(s)"));
                }
                _ => {
                    let name = args.join(" ");
                    crate::script::start_named(bot, &name)?;
                }
            }
        }

        // ---- screens ----
        "screen" => {
            let name = raw_rest.trim();
            if name.is_empty() || name.eq_ignore_ascii_case("list") {
                let names: Vec<&str> =
                    crate::screens::SCREENS.iter().map(|d| d.name).collect();
                bot.info(format!("Screens: {}", names.join(", ")));
            } else {
                crate::screens::open_named(bot, name)?;
                bot.info(format!("Opened the {name} screen in the 3D view"));
            }
        }
        "confirm" => {
            let question = raw_rest.trim();
            if question.is_empty() {
                bail!("usage: confirm <question>");
            }
            bot.info(format!("Waiting for an answer to: {question} (open the 3D view)"));
            let yes = crate::screens::ask(
                bot,
                "Confirm",
                question,
                Duration::from_secs(120),
                cancel,
            )
            .await?;
            if yes {
                bot.success("Confirmed");
            } else {
                bail!("not confirmed");
            }
        }
        "resetstats" => {
            crate::donut::reset(&bot.store.paths.data_dir, bot.account_id);
            bot.success("Reset this account's DonutSMP statistics");
        }

        // ---- connection ----
        "reconnect" | "rejoin" => {
            bot.connect();
        }
        "disconnect" | "quit" | "leave" => {
            bot.disconnect();
        }
        other => {
            let prefix = bot.store.read().settings.command_prefix.clone();
            bail!("unknown command `{prefix}{other}` (type {prefix}help)");
        }
    }
    Ok(())
}
