//! High level actions shared by console commands, macros and scripts.
//!
//! Everything here is defensive: Azalea panics if a component is missing
//! (for example right after a disconnect), so calls into it are wrapped and
//! turned into errors instead.

use std::{
    panic::AssertUnwindSafe,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, anyhow, bail};
use azalea::{
    BlockPos, Client, SprintDirection, Vec3, WalkDirection,
    block::{BlockState, BlockStates},
    core::entity_id::MinecraftEntityId,
    ecs::entity::Entity,
    entity::{Position, inventory::Inventory},
    pathfinder::{
        Pathfinder, PathfinderClientExt,
        goals::{BlockPosGoal, Goal, RadiusGoal, ReachBlockPosGoal, XZGoal, YGoal},
    },
    registry::builtin::BlockKind,
    tick_broadcast::TickBroadcast,
};
use azalea_inventory::operations::{
    ClickOperation, CloneClick, PickupAllClick, PickupClick, QuickMoveClick, SwapClick, ThrowClick,
};
use futures::FutureExt;
use tokio::sync::broadcast;

use super::{Bot, EntityView, WorldView, stealth::AimAt};
use crate::cancel::Cancel;

/// Run a closure, converting a panic inside Azalea into an error.
pub fn guard<R>(f: impl FnOnce() -> R) -> anyhow::Result<R> {
    std::panic::catch_unwind(AssertUnwindSafe(f))
        .map_err(|_| anyhow!("the bot isn't ready (not in a world?)"))
}

/// Await a future, converting a panic inside Azalea into an error.
pub async fn guard_async<F: Future>(f: F) -> anyhow::Result<F::Output> {
    AssertUnwindSafe(f)
        .catch_unwind()
        .await
        .map_err(|_| anyhow!("the bot isn't ready (not in a world?)"))
}

/// A receiver that gets a message every game tick, if the client is alive.
pub fn ticks(client: &Client) -> Option<broadcast::Receiver<()>> {
    let ecs = client.ecs.read();
    ecs.get_resource::<TickBroadcast>().map(|t| t.subscribe())
}

/// Wait for `n` game ticks (50ms each), or until cancelled.
pub async fn wait_ticks(client: &Client, n: u32, cancel: &Cancel) -> anyhow::Result<()> {
    let mut rx = ticks(client).context("the bot isn't connected")?;
    for _ in 0..n {
        tokio::select! {
            r = rx.recv() => {
                if let Err(broadcast::error::RecvError::Closed) = r {
                    bail!("the bot disconnected");
                }
            }
            _ = cancel.cancelled() => bail!("cancelled"),
        }
    }
    Ok(())
}

/// Identifies the pathfinder's current goal, to notice when another command
/// replaced ours.
fn current_goal(client: &Client) -> Option<usize> {
    let ecs = client.ecs.read();
    ecs.get::<Pathfinder>(client.entity).and_then(|p| {
        p.goal
            .as_ref()
            .map(|g| Arc::as_ptr(g) as *const () as usize)
    })
}

fn my_position(client: &Client) -> Option<Vec3> {
    let ecs = client.ecs.read();
    ecs.get::<Position>(client.entity).map(|p| **p)
}

// ---------------------------------------------------------------------------
// Movement
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub enum GoalSpec {
    /// Stand at this block.
    Block(BlockPos),
    /// Get within `radius` blocks of this position.
    Near(Vec3, f32),
    /// Reach this X/Z column at any height.
    Xz(i32, i32),
    /// Reach this Y level.
    Y(i32),
    /// Get close enough to interact with this block.
    Reach(BlockPos),
}

impl GoalSpec {
    pub fn describe(&self) -> String {
        match self {
            GoalSpec::Block(p) => format!("{} {} {}", p.x, p.y, p.z),
            GoalSpec::Near(v, r) => format!("within {r} of {:.1} {:.1} {:.1}", v.x, v.y, v.z),
            GoalSpec::Xz(x, z) => format!("x={x} z={z}"),
            GoalSpec::Y(y) => format!("y={y}"),
            GoalSpec::Reach(p) => format!("reach of {} {} {}", p.x, p.y, p.z),
        }
    }
}

/// Players can't walk, turn, attack or use items with a screen open, so
/// close it first (when the stealth setting is on): a chest or other
/// container, the inventory a script opened, or a sign editor ("Done").
pub fn close_gui_for_movement(client: &Client) {
    if !super::stealth::settings_of(client).close_gui_before_moving {
        return;
    }
    let open = {
        let ecs = client.ecs.read();
        ecs.get::<Inventory>(client.entity)
            .is_some_and(|i| i.id != 0)
    };
    if open {
        let _ = close_container(client);
    }
    let _ = guard(|| {
        super::vanilla::close_inventory_screen(client);
        super::vanilla::finish_sign(client, None);
    });
}

/// Opening a screen releases every key (`KeyMapping.releaseAll`): the
/// player stops walking, jumping and sneaking, and the mouse lets go.
fn release_keys_for_screen(client: &Client) {
    if !super::stealth::settings_of(client).close_gui_before_moving {
        return;
    }
    super::stealth::stop_aim(client);
    let _ = guard(|| {
        client.stop_pathfinding();
        client.walk(WalkDirection::None);
        client.set_jumping(false);
        client.set_crouching(false);
    });
}

fn start_goal(
    client: &Client,
    spec: &GoalSpec,
) -> anyhow::Result<Box<dyn Fn(BlockPos) -> bool + Send + Sync>> {
    close_gui_for_movement(client);
    Ok(match spec.clone() {
        GoalSpec::Block(pos) => {
            let goal = BlockPosGoal(pos);
            guard(|| client.start_goto(goal))?;
            Box::new(move |p| goal.success(p))
        }
        GoalSpec::Near(v, r) => {
            let goal = RadiusGoal::new(v, r);
            guard(|| client.start_goto(goal))?;
            Box::new(move |p| goal.success(p))
        }
        GoalSpec::Xz(x, z) => {
            let goal = XZGoal { x, z };
            guard(|| client.start_goto(goal))?;
            Box::new(move |p| goal.success(p))
        }
        GoalSpec::Y(y) => {
            let goal = YGoal { y };
            guard(|| client.start_goto(goal))?;
            Box::new(move |p| goal.success(p))
        }
        GoalSpec::Reach(pos) => {
            let chunks = guard(|| client.world().read().chunks.clone())?;
            let goal = ReachBlockPosGoal::new(pos, chunks);
            guard(|| client.start_goto(goal.clone()))?;
            Box::new(move |p| goal.success(p))
        }
    })
}

/// Pathfind to a goal and wait until it's reached, cancelled or times out.
pub async fn goto(
    client: &Client,
    spec: &GoalSpec,
    cancel: &Cancel,
    timeout: Duration,
) -> anyhow::Result<String> {
    let success = start_goal(client, spec)?;
    let mut rx = ticks(client).context("the bot isn't connected")?;
    let deadline = Instant::now() + timeout;
    // let the pathfinder pick up the goal before checking for completion
    for _ in 0..2 {
        let _ = rx.recv().await;
    }
    let our_goal = current_goal(client);
    loop {
        tokio::select! {
            r = rx.recv() => {
                if let Err(broadcast::error::RecvError::Closed) = r {
                    bail!("the bot disconnected");
                }
            }
            _ = cancel.cancelled() => {
                let _ = guard(|| client.stop_pathfinding());
                bail!("cancelled");
            }
        }
        let goal = current_goal(client);
        if our_goal.is_some() && goal.is_some() && goal != our_goal {
            bail!("interrupted by another movement command");
        }
        let reached = guard(|| client.is_goto_target_reached())?;
        if reached {
            let pos = my_position(client).map(BlockPos::from);
            return match pos {
                Some(p) if success(p) => Ok(format!("Arrived at {} {} {}", p.x, p.y, p.z)),
                Some(p) => Ok(format!(
                    "Stopped at {} {} {} (couldn't find a full path to {})",
                    p.x,
                    p.y,
                    p.z,
                    spec.describe()
                )),
                None => Ok("Done".into()),
            };
        }
        if Instant::now() > deadline {
            let _ = guard(|| client.stop_pathfinding());
            bail!("pathfinding timed out after {}s", timeout.as_secs());
        }
    }
}

pub fn stop_movement(bot: &Bot) {
    bot.tasks.lock().stop_movement_tasks();
    if let Some(client) = bot.client() {
        let _ = guard(|| {
            client.stop_pathfinding();
            client.walk(WalkDirection::None);
            client.set_jumping(false);
        });
    }
}

pub fn parse_walk(dir: &str) -> Option<WalkDirection> {
    Some(match dir.to_ascii_lowercase().as_str() {
        "forward" | "forwards" | "f" | "w" => WalkDirection::Forward,
        "back" | "backward" | "backwards" | "b" | "s" => WalkDirection::Backward,
        "left" | "l" | "a" => WalkDirection::Left,
        "right" | "r" | "d" => WalkDirection::Right,
        "forwardleft" | "fl" | "wa" => WalkDirection::ForwardLeft,
        "forwardright" | "fr" | "wd" => WalkDirection::ForwardRight,
        "backleft" | "bl" | "sa" => WalkDirection::BackwardLeft,
        "backright" | "br" | "sd" => WalkDirection::BackwardRight,
        "none" | "stop" | "0" => WalkDirection::None,
        _ => return None,
    })
}

/// Walk in a direction, optionally only for `duration`.
pub fn walk(bot: &Arc<Bot>, dir: WalkDirection, duration: Option<Duration>) -> anyhow::Result<()> {
    let client = bot.require_client()?;
    if let Some(h) = bot.tasks.lock().walk.take() {
        h.abort();
    }
    if dir != WalkDirection::None {
        close_gui_for_movement(&client);
    }
    guard(|| client.walk(dir))?;
    if let Some(d) = duration
        && dir != WalkDirection::None
    {
        let c = client.clone();
        let handle = crate::runtime::spawn(async move {
            tokio::time::sleep(d).await;
            let _ = guard(|| c.walk(WalkDirection::None));
        });
        bot.tasks.lock().walk = Some(handle.abort_handle());
    }
    Ok(())
}

/// Movement from held keys, like the game's controls: `forward` and `left`
/// are -1, 0 or 1. Sprinting only works going forward.
pub fn drive(client: &Client, forward: i32, left: i32, sprint: bool) -> anyhow::Result<()> {
    let dir = match (forward.signum(), left.signum()) {
        (1, 0) => WalkDirection::Forward,
        (1, 1) => WalkDirection::ForwardLeft,
        (1, -1) => WalkDirection::ForwardRight,
        (-1, 0) => WalkDirection::Backward,
        (-1, 1) => WalkDirection::BackwardLeft,
        (-1, -1) => WalkDirection::BackwardRight,
        (0, 1) => WalkDirection::Left,
        (0, -1) => WalkDirection::Right,
        _ => WalkDirection::None,
    };
    if dir != WalkDirection::None {
        close_gui_for_movement(client);
    }
    guard(|| {
        if sprint && forward > 0 {
            // left/right go the right way since vanilla::VanillaPlugin
            // fixes Azalea's mirrored strafing
            let s = match left.signum() {
                1 => SprintDirection::ForwardLeft,
                -1 => SprintDirection::ForwardRight,
                _ => SprintDirection::Forward,
            };
            client.sprint(s);
        } else {
            client.walk(dir);
        }
    })
}

/// Send a player action (drop the held item, swap hands, release a bow).
pub fn player_action(
    client: &Client,
    action: azalea::protocol::packets::game::s_player_action::Action,
) -> anyhow::Result<()> {
    use azalea::{core::direction::Direction, protocol::packets::game::ServerboundPlayerAction};
    close_gui_for_movement(client);
    guard(|| {
        client.write_packet(ServerboundPlayerAction {
            action,
            pos: BlockPos::new(0, 0, 0),
            direction: Direction::Down,
            seq: 0,
        })
    })
}

/// Tell the server a screen was closed (the player inventory included).
pub fn close_screen(client: &Client, window_id: i32) -> anyhow::Result<()> {
    use azalea::protocol::packets::game::ServerboundContainerClose;
    guard(|| {
        client.write_packet(ServerboundContainerClose {
            container_id: window_id,
        })
    })
}

pub fn sprint(bot: &Arc<Bot>, duration: Option<Duration>) -> anyhow::Result<()> {
    let client = bot.require_client()?;
    if let Some(h) = bot.tasks.lock().walk.take() {
        h.abort();
    }
    close_gui_for_movement(&client);
    guard(|| client.sprint(SprintDirection::Forward))?;
    if let Some(d) = duration {
        let c = client.clone();
        let handle = crate::runtime::spawn(async move {
            tokio::time::sleep(d).await;
            let _ = guard(|| c.walk(WalkDirection::None));
        });
        bot.tasks.lock().walk = Some(handle.abort_handle());
    }
    Ok(())
}

/// Turn the head (gradually, like a person, when human aim is on). Returns
/// right away; use [`look_wait`] to wait until the head gets there.
pub fn look(client: &Client, yaw: f32, pitch: f32) -> anyhow::Result<()> {
    close_gui_for_movement(client);
    super::stealth::start_aim(
        client,
        AimAt::Angles {
            yaw,
            pitch: pitch.clamp(-90.0, 90.0),
        },
        false,
    )
}

pub fn look_at(client: &Client, target: Vec3) -> anyhow::Result<()> {
    close_gui_for_movement(client);
    super::stealth::start_aim(client, AimAt::Point(target), false)
}

/// Turn the head and wait until it gets there.
pub async fn look_wait(client: &Client, at: AimAt, cancel: &Cancel) -> anyhow::Result<()> {
    close_gui_for_movement(client);
    super::stealth::aim(client, at, false, cancel).await
}

/// Follow a player until stopped.
pub fn follow(bot: &Arc<Bot>, player: String, distance: f32) -> anyhow::Result<()> {
    let client = bot.require_client()?;
    bot.tasks.lock().stop_movement_tasks();
    let b = bot.clone();
    let handle = crate::runtime::spawn(async move {
        let mut last_goal: Option<Vec3> = None;
        let mut warned = false;
        loop {
            if !b.is_online() {
                break;
            }
            let target = b.with_view(|v| {
                v.entities
                    .iter()
                    .find(|e| e.is_player && e.name.eq_ignore_ascii_case(&player))
                    .map(|e| Vec3::new(e.pos[0], e.pos[1], e.pos[2]))
            });
            match target {
                Some(pos) => {
                    warned = false;
                    let me = my_position(&client);
                    let far = me
                        .map(|m| m.distance_to(pos) > distance as f64 + 1.0)
                        .unwrap_or(true);
                    let moved = last_goal.map(|g| g.distance_to(pos) > 1.5).unwrap_or(true);
                    if far && moved {
                        let _ = guard(|| client.start_goto(RadiusGoal::new(pos, distance)));
                        last_goal = Some(pos);
                    }
                }
                None if !warned => {
                    b.warn(format!(
                        "Can't see {player}; waiting for them to come into view"
                    ));
                    warned = true;
                }
                None => {}
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
    });
    bot.tasks.lock().follow = Some(handle.abort_handle());
    Ok(())
}

// ---------------------------------------------------------------------------
// Entities
// ---------------------------------------------------------------------------

const HOSTILE: &[&str] = &[
    "zombie",
    "zombie_villager",
    "husk",
    "drowned",
    "skeleton",
    "stray",
    "bogged",
    "wither_skeleton",
    "creeper",
    "spider",
    "cave_spider",
    "witch",
    "slime",
    "magma_cube",
    "blaze",
    "ghast",
    "phantom",
    "pillager",
    "vindicator",
    "evoker",
    "ravager",
    "vex",
    "guardian",
    "elder_guardian",
    "silverfish",
    "endermite",
    "shulker",
    "hoglin",
    "zoglin",
    "piglin_brute",
    "breeze",
    "creaking",
    "warden",
];

pub fn is_hostile(kind: &str) -> bool {
    let k = kind.strip_prefix("minecraft:").unwrap_or(kind);
    HOSTILE.contains(&k)
}

/// Find an entity in the latest snapshot.
///
/// `query` can be: `nearest` (any non-player), `player` (nearest player),
/// `hostile` (nearest hostile mob), a player name, an entity type such as
/// `zombie`, or a numeric entity id.
pub fn find_entity(view: &WorldView, query: &str) -> Option<EntityView> {
    let q = query.trim().to_lowercase();
    let q_kind = q.strip_prefix("minecraft:").unwrap_or(&q).to_owned();
    if let Ok(id) = q.parse::<i32>() {
        return view.entities.iter().find(|e| e.id == id).cloned();
    }
    let me = view.position;
    let _ = me;
    view.entities
        .iter()
        .find(|e| match q.as_str() {
            "nearest" | "any" | "" => !e.is_player,
            "player" | "players" => e.is_player,
            "hostile" | "mob" | "mobs" => is_hostile(&e.kind),
            _ => {
                (e.is_player && e.name.to_lowercase() == q)
                    || e.kind.strip_prefix("minecraft:").unwrap_or(&e.kind) == q_kind
                    || (!e.is_player && e.name.to_lowercase() == q)
            }
        })
        .cloned()
}

pub fn ecs_entity(client: &Client, id: i32) -> Option<Entity> {
    guard(|| client.entity_id_by_minecraft_id(MinecraftEntityId(id)))
        .ok()
        .flatten()
}

/// Look at an entity (its eyes, or somewhere on its body with human aim).
pub fn look_at_entity(client: &Client, entity: Entity) -> anyhow::Result<()> {
    super::stealth::start_aim(client, AimAt::entity(entity), false)
}

/// Distance from our eyes to the closest point of an entity's hitbox: what
/// the server compares with the player's reach.
fn entity_distance(client: &Client, entity: Entity) -> Option<f64> {
    use azalea::entity::dimensions::EntityDimensions;
    let ecs = client.ecs.read();
    let me = **ecs.get::<Position>(client.entity)?;
    let eye_height = ecs
        .get::<EntityDimensions>(client.entity)
        .map(|d| d.eye_height as f64)
        .unwrap_or(1.62);
    let eye = me.up(eye_height);
    let them = **ecs.get::<Position>(entity)?;
    let (w, h) = ecs
        .get::<EntityDimensions>(entity)
        .map(|d| (d.width as f64, d.height as f64))
        .unwrap_or((0.6, 1.8));
    let lo = [them.x - w / 2.0, them.y, them.z - w / 2.0];
    let hi = [them.x + w / 2.0, them.y + h, them.z + w / 2.0];
    let e = [eye.x, eye.y, eye.z];
    let sq: f64 = (0..3)
        .map(|i| (e[i] - e[i].clamp(lo[i], hi[i])).powi(2))
        .sum();
    Some(sq.sqrt())
}

/// How far the bot may hit or click entities from (eyes to hitbox).
fn entity_reach(client: &Client) -> f64 {
    super::stealth::settings_of(client)
        .attack_reach
        .clamp(1.0, 6.0)
}

/// Walk up to an entity if it's out of reach (following it if it moves).
pub async fn approach_entity(
    client: &Client,
    target: &EntityView,
    cancel: &Cancel,
) -> anyhow::Result<Entity> {
    let entity = ecs_entity(client, target.id).context("that entity is no longer loaded")?;
    let reach = entity_reach(client) - 0.15;
    for _ in 0..4 {
        let d = entity_distance(client, entity).context("that entity is no longer loaded")?;
        if d <= reach {
            return Ok(entity);
        }
        let pos = {
            let ecs = client.ecs.read();
            **ecs
                .get::<Position>(entity)
                .context("that entity is no longer loaded")?
        };
        // a failed or partial path still gets us closer; the loop re-checks
        let _ = goto(
            client,
            &GoalSpec::Near(pos, 2.0),
            cancel,
            Duration::from_secs(20),
        )
        .await;
        if cancel.is_cancelled() {
            bail!("cancelled");
        }
    }
    let d = entity_distance(client, entity).unwrap_or(f64::INFINITY);
    if d <= reach {
        Ok(entity)
    } else {
        bail!("couldn't get close to {} ({d:.1} blocks away)", target.name)
    }
}

/// Walk up to an entity if needed, then attack it.
pub async fn attack_reach(
    client: &Client,
    target: &EntityView,
    cancel: &Cancel,
) -> anyhow::Result<()> {
    let entity = approach_entity(client, target, cancel).await?;
    hit_entity(client, entity, cancel).await
}

/// Walk up to an entity if needed, then right click it.
pub async fn interact_entity_reach(
    client: &Client,
    target: &EntityView,
    cancel: &Cancel,
) -> anyhow::Result<()> {
    let entity = approach_entity(client, target, cancel).await?;
    if !super::stealth::settings_of(client).human_aim {
        super::stealth::start_aim(client, AimAt::entity(entity), false)?;
        return guard(|| client.entity_interact(entity));
    }
    look_wait(client, AimAt::entity(entity), cancel).await?;
    wait_ticks(client, 1, cancel).await?;
    if super::stealth::crosshair_entity(client) == Some(entity) {
        // a normal right click: the server gets the real spot we clicked
        use_item(client)
    } else {
        guard(|| client.entity_interact(entity))
    }
}

/// Aim at an entity and hit it. With human aim on, the hit only happens if
/// the crosshair actually lands on it (in reach and not behind a wall), like
/// a real player's.
pub async fn hit_entity(client: &Client, entity: Entity, cancel: &Cancel) -> anyhow::Result<()> {
    close_gui_for_movement(client);
    if !super::stealth::settings_of(client).human_aim {
        super::stealth::start_aim(client, AimAt::entity(entity), false)?;
        return guard(|| client.attack(entity));
    }
    look_wait(client, AimAt::entity(entity), cancel).await?;
    for _ in 0..3 {
        if super::stealth::crosshair_entity(client) == Some(entity) {
            return guard(|| client.attack(entity));
        }
        // it moved: follow it with the crosshair for a moment
        super::stealth::start_aim(client, AimAt::entity(entity), false)?;
        wait_ticks(client, 2, cancel).await?;
    }
    bail!("can't hit it from here (out of reach or something is in the way)")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuraTargets {
    Hostile,
    Players,
    All,
}

/// Attack nearby targets automatically until stopped.
///
/// With human aim on it tracks the target with the crosshair, only hits
/// when the crosshair is on it, waits for the attack cooldown (if that
/// setting is on) and varies its timing like a player clicking.
pub fn killaura(bot: &Arc<Bot>, range: f64, targets: AuraTargets) -> anyhow::Result<()> {
    let client = bot.require_client()?;
    if let Some(h) = bot.tasks.lock().killaura.take() {
        h.abort();
    }
    let b = bot.clone();
    let handle = crate::runtime::spawn(async move {
        let mut current: Option<Entity> = None;
        let mut next_hit = Instant::now();
        loop {
            if !b.is_online() {
                break;
            }
            let stealth = super::stealth::settings_of(&client);
            let range = if stealth.human_aim {
                // turn towards targets a little beyond reach, hit when in reach
                range.min(stealth.attack_reach + 1.5)
            } else {
                range
            };
            let target = b.with_view(|v| {
                v.entities
                    .iter()
                    .filter(|e| e.distance <= range)
                    .find(|e| match targets {
                        AuraTargets::Hostile => is_hostile(&e.kind),
                        AuraTargets::Players => e.is_player,
                        AuraTargets::All => e.is_player || is_hostile(&e.kind),
                    })
                    .cloned()
            });
            // nobody fights with a chest or the inventory open
            let entity = if super::vanilla::screen_open(&client) {
                None
            } else {
                target.as_ref().and_then(|t| ecs_entity(&client, t.id))
            };
            if entity != current {
                current = entity;
                match entity {
                    Some(e) if stealth.human_aim => {
                        let _ = super::stealth::start_aim(&client, AimAt::entity(e), true);
                        // reaction time before the first hit on a new target
                        next_hit = Instant::now() + super::stealth::random_between(120, 260);
                    }
                    _ => super::stealth::stop_aim(&client),
                }
            }
            if let Some(e) = entity {
                let cooled = guard(|| !client.has_attack_cooldown()).unwrap_or(false);
                if !stealth.human_aim {
                    if cooled {
                        let _ = super::stealth::start_aim(&client, AimAt::entity(e), false);
                        let _ = guard(|| client.attack(e));
                    }
                } else {
                    let ready = if stealth.respect_attack_cooldown {
                        cooled
                    } else {
                        true
                    };
                    let on_target = super::stealth::crosshair_entity(&client) == Some(e);
                    if ready && on_target && Instant::now() >= next_hit {
                        let _ = guard(|| client.attack(e));
                        // 6-11 clicks a second at most, like fast clicking
                        next_hit = Instant::now() + super::stealth::random_between(90, 165);
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        super::stealth::stop_aim(&client);
    });
    bot.tasks.lock().killaura = Some(handle.abort_handle());
    Ok(())
}

// ---------------------------------------------------------------------------
// Blocks
// ---------------------------------------------------------------------------

pub fn block_at(client: &Client, pos: BlockPos) -> anyhow::Result<Option<String>> {
    guard(|| {
        client
            .world()
            .read()
            .get_block_state(pos)
            .map(|state| BlockKind::from(state).to_str().to_owned())
    })
}

/// Find up to `max` blocks of a type within `radius` blocks.
pub fn find_blocks(
    client: &Client,
    name: &str,
    max: usize,
    radius: f64,
) -> anyhow::Result<Vec<BlockPos>> {
    let kind: BlockKind = name
        .trim()
        .parse()
        .map_err(|_| anyhow!("unknown block `{name}` (use ids like `diamond_ore`)"))?;
    let me = my_position(client).context("the bot isn't in a world")?;
    let states = BlockStates::from(kind);
    guard(|| {
        let world = client.world();
        let world = world.read();
        let center = BlockPos::from(me);
        let mut found: Vec<BlockPos> = world
            .find_blocks(center, &states)
            .filter(|p| p.center().distance_to(me) <= radius)
            .take(max.saturating_mul(4).max(max))
            .collect();
        found.sort_by(|a, b| {
            a.center()
                .distance_to(me)
                .total_cmp(&b.center().distance_to(me))
        });
        found.truncate(max);
        found
    })
}

/// How far a survival player can reach blocks.
const BLOCK_REACH: f64 = 4.5;

/// Distance from the bot's eyes to the closest point of a block (what
/// servers check reach against).
fn reach_distance(client: &Client, pos: BlockPos) -> Option<f64> {
    let p = my_position(client)?;
    let eye = [p.x, p.y + 1.62, p.z];
    let corner = [pos.x as f64, pos.y as f64, pos.z as f64];
    let sq: f64 = (0..3)
        .map(|i| {
            let nearest = eye[i].clamp(corner[i], corner[i] + 1.0);
            (eye[i] - nearest).powi(2)
        })
        .sum();
    Some(sq.sqrt())
}

/// Walk into reach of a block first if it's too far away.
pub async fn ensure_reach(client: &Client, pos: BlockPos, cancel: &Cancel) -> anyhow::Result<()> {
    match reach_distance(client, pos) {
        Some(d) if d <= BLOCK_REACH => return Ok(()),
        Some(_) => {}
        None => bail!("the bot isn't in a world"),
    }
    let (x, y, z) = (pos.x, pos.y, pos.z);
    goto(
        client,
        &GoalSpec::Reach(pos),
        cancel,
        Duration::from_secs(60),
    )
    .await
    .with_context(|| format!("{x} {y} {z} is out of reach"))?;
    match reach_distance(client, pos) {
        // servers accept up to a block past the client's reach
        Some(d) if d < BLOCK_REACH + 0.9 => Ok(()),
        Some(d) => bail!("{x} {y} {z} is out of reach ({d:.1} blocks) and there's no path closer"),
        None => bail!("the bot isn't in a world"),
    }
}

fn in_creative(client: &Client) -> bool {
    let ecs = client.ecs.read();
    ecs.get::<azalea::local_player::LocalGameMode>(client.entity)
        .is_some_and(|gm| gm.current == azalea::core::game_type::GameMode::Creative)
}

fn block_state(client: &Client, pos: BlockPos) -> Option<BlockState> {
    guard(|| client.world().read().get_block_state(pos))
        .ok()
        .flatten()
}

/// Mine a block (walking into reach first) and check that it broke.
pub async fn mine(
    client: &Client,
    pos: BlockPos,
    cancel: &Cancel,
    timeout: Duration,
) -> anyhow::Result<()> {
    let (x, y, z) = (pos.x, pos.y, pos.z);
    let before = block_state(client, pos).with_context(|| format!("{x} {y} {z} isn't loaded"))?;
    if before.is_air() {
        bail!("there's no block at {x} {y} {z}");
    }
    let unbreakable = Box::<dyn azalea::block::BlockTrait>::from(before)
        .behavior()
        .destroy_time
        < 0.0;
    if unbreakable && !in_creative(client) {
        bail!(
            "{} can't be broken in survival",
            BlockKind::from(before).to_str()
        );
    }
    ensure_reach(client, pos, cancel).await?;
    let result = mine_reached(client, pos, cancel, timeout).await;
    result?;
    // the server confirms (or reverts) the break within a few ticks
    if let Some(mut rx) = ticks(client) {
        for _ in 0..4 {
            if block_state(client, pos) != Some(before) {
                break;
            }
            let _ = rx.recv().await;
        }
    }
    if block_state(client, pos) == Some(before) {
        bail!(
            "the {} at {x} {y} {z} didn't break (the server refused, e.g. a protected area)",
            BlockKind::from(before).to_str()
        );
    }
    Ok(())
}

/// Turn to a block like a player: towards a visible face, then wait a tick
/// so the crosshair is on it. Returns whether the crosshair is on it.
async fn aim_at_block(client: &Client, pos: BlockPos, cancel: &Cancel) -> anyhow::Result<bool> {
    if !super::stealth::settings_of(client).human_aim {
        look_at(client, pos.center())?;
        return Ok(false);
    }
    let point = super::stealth::block_aim_point(client, pos);
    look_wait(client, AimAt::Point(point), cancel).await?;
    wait_ticks(client, 1, cancel).await?;
    Ok(super::stealth::crosshair_block(client) == Some(pos))
}

async fn mine_reached(
    client: &Client,
    pos: BlockPos,
    cancel: &Cancel,
    timeout: Duration,
) -> anyhow::Result<()> {
    let human = super::stealth::settings_of(client).human_aim;
    let mut on_target = aim_at_block(client, pos, cancel).await?;
    if human {
        // the crosshair has to be on the block, like for a player
        for _ in 0..2 {
            if on_target {
                break;
            }
            on_target = aim_at_block(client, pos, cancel).await?;
        }
        if !on_target {
            bail!(
                "can't see {} {} {} from here (something is in the way)",
                pos.x,
                pos.y,
                pos.z
            );
        }
        return hold_attack_on(client, pos, cancel, timeout).await;
    }
    guard(|| client.start_mining(pos))?;
    let mut rx = ticks(client).context("the bot isn't connected")?;
    let deadline = Instant::now() + timeout;
    let _ = rx.recv().await;
    loop {
        tokio::select! {
            r = rx.recv() => {
                if let Err(broadcast::error::RecvError::Closed) = r {
                    bail!("the bot disconnected");
                }
            }
            _ = cancel.cancelled() => {
                let _ = guard(|| client.left_click_mine(false));
                bail!("cancelled");
            }
        }
        if !guard(|| client.is_mining())? {
            return Ok(());
        }
        if Instant::now() > deadline {
            bail!("mining timed out");
        }
    }
}

/// Click and hold the attack key on a block until it breaks, following it
/// with the crosshair, then let go (the vanilla attack key does the rest).
async fn hold_attack_on(
    client: &Client,
    pos: BlockPos,
    cancel: &Cancel,
    timeout: Duration,
) -> anyhow::Result<()> {
    let before = block_state(client, pos);
    let release = || {
        let _ = guard(|| super::vanilla::set_attack_held(client, false));
    };
    guard(|| super::vanilla::press_attack(client))?;
    let mut rx = ticks(client).context("the bot isn't connected")?;
    let deadline = Instant::now() + timeout;
    let mut off_target = 0;
    loop {
        tokio::select! {
            r = rx.recv() => {
                if let Err(broadcast::error::RecvError::Closed) = r {
                    release();
                    bail!("the bot disconnected");
                }
            }
            _ = cancel.cancelled() => {
                release();
                bail!("cancelled");
            }
        }
        if block_state(client, pos) != before {
            release();
            return Ok(());
        }
        if super::stealth::crosshair_block(client) != Some(pos) {
            off_target += 1;
            if off_target > 10 {
                release();
                bail!("lost sight of the block");
            }
            let point = super::stealth::block_aim_point(client, pos);
            let _ = super::stealth::start_aim(client, AimAt::Point(point), false);
        } else {
            off_target = 0;
        }
        if Instant::now() > deadline {
            release();
            bail!("mining timed out");
        }
    }
}

/// Right click a block, walking into reach first if needed.
pub async fn interact_block(client: &Client, pos: BlockPos, cancel: &Cancel) -> anyhow::Result<()> {
    ensure_reach(client, pos, cancel).await?;
    if aim_at_block(client, pos, cancel).await? {
        // a normal right click on what the crosshair is on (the server gets
        // the real face and spot that was clicked)
        use_item(client)
    } else {
        guard(|| client.block_interact(pos))
    }
}

pub fn use_item(client: &Client) -> anyhow::Result<()> {
    close_gui_for_movement(client);
    guard(|| client.start_use_item())
}

// ---------------------------------------------------------------------------
// Inventory and GUIs
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClickMode {
    Left,
    Right,
    Shift,
    Middle,
    Drop,
    DropAll,
    Double,
    /// Swap with a hotbar slot (0-8) or the offhand (40).
    Swap(u8),
}

impl ClickMode {
    pub fn parse(s: &str, extra: Option<&str>) -> anyhow::Result<Self> {
        Ok(match s.to_ascii_lowercase().as_str() {
            "left" | "l" | "click" => ClickMode::Left,
            "right" | "r" => ClickMode::Right,
            "shift" | "s" | "quick" => ClickMode::Shift,
            "middle" | "m" | "clone" => ClickMode::Middle,
            "drop" | "q" => ClickMode::Drop,
            "dropall" | "dropstack" => ClickMode::DropAll,
            "double" | "dbl" | "collect" => ClickMode::Double,
            "swap" | "hotbar" => {
                let n: u8 = extra
                    .context("swap needs a hotbar slot, e.g. `swap 1` (1-9) or `swap offhand`")?
                    .parse()
                    .ok()
                    .filter(|n| (1..=9).contains(n))
                    .or_else(|| {
                        extra
                            .filter(|e| e.eq_ignore_ascii_case("offhand"))
                            .map(|_| 41)
                    })
                    .context("hotbar slot must be 1-9 or `offhand`")?;
                ClickMode::Swap(n - 1)
            }
            other => bail!(
                "unknown click type `{other}` (left, right, shift, middle, drop, dropall, double, swap N)"
            ),
        })
    }
}

fn menu_info(client: &Client) -> anyhow::Result<(i32, usize)> {
    let ecs = client.ecs.read();
    let inv = ecs
        .get::<Inventory>(client.entity)
        .context("the bot isn't in a world")?;
    Ok((inv.id, inv.menu().len()))
}

/// Click a slot in the open menu (or the player inventory if none is open).
pub fn click(client: &Client, slot: usize, mode: ClickMode) -> anyhow::Result<()> {
    let (window_id, len) = menu_info(client)?;
    if slot >= len {
        bail!(
            "slot {slot} is out of range (this menu has slots 0-{})",
            len.saturating_sub(1)
        );
    }
    let s = slot as u16;
    let op: ClickOperation = match mode {
        ClickMode::Left => PickupClick::Left { slot: Some(s) }.into(),
        ClickMode::Right => PickupClick::Right { slot: Some(s) }.into(),
        ClickMode::Shift => QuickMoveClick::Left { slot: s }.into(),
        ClickMode::Middle => CloneClick { slot: s }.into(),
        ClickMode::Drop => ThrowClick::Single { slot: s }.into(),
        ClickMode::DropAll => ThrowClick::All { slot: s }.into(),
        ClickMode::Double => PickupAllClick {
            slot: s,
            reversed: false,
        }
        .into(),
        ClickMode::Swap(target) => SwapClick {
            source_slot: s,
            target_slot: target,
        }
        .into(),
    };
    if window_id == 0 && !super::vanilla::screen_open(client) {
        // the inventory opens first, which releases every key
        release_keys_for_screen(client);
    }
    guard(|| {
        azalea::container::ContainerHandleRef::new(window_id, client.clone()).click(op);
    })?;
    if window_id == 0 {
        let _ = guard(|| super::vanilla::note_inventory_click(client));
    }
    Ok(())
}

/// Click a slot after waiting the human-like pause between clicks (for
/// scripts, macros and commands; clicks made by hand aren't delayed).
pub async fn click_paced(
    bot: &Bot,
    client: &Client,
    slot: usize,
    mode: ClickMode,
    cancel: &Cancel,
) -> anyhow::Result<()> {
    super::stealth::pace_click(bot, cancel).await?;
    // a person needs a moment to look at a new screen (or to open the
    // inventory) before the first click
    let paced = bot.store.read().settings.stealth.click_delay_max_ms > 0;
    if paced {
        if window_is_player_inventory(client) && !super::vanilla::screen_open(client) {
            release_keys_for_screen(client);
        }
        let wait = guard(|| super::vanilla::click_reaction_wait(client)).unwrap_or_default();
        if !wait.is_zero() && !cancel.sleep(wait).await {
            bail!("cancelled");
        }
    }
    click(client, slot, mode)
}

fn window_is_player_inventory(client: &Client) -> bool {
    menu_info(client).is_ok_and(|(id, _)| id == 0)
}

/// Drop whatever is held on the cursor.
pub fn drop_cursor(client: &Client) -> anyhow::Result<()> {
    let (window_id, _) = menu_info(client)?;
    guard(|| {
        azalea::container::ContainerHandleRef::new(window_id, client.clone())
            .click(PickupClick::LeftOutside);
    })
}

/// Find the first slot whose item matches `needle` (name, id or lore text).
/// In a container, the container's own slots are searched first.
pub fn find_slot(view: &WorldView, needle: &str) -> Option<usize> {
    view.active_slots()
        .iter()
        .flatten()
        .find(|item| item.matches(needle))
        .map(|item| item.slot)
}

/// Find a slot in the player's own inventory (slots 9-44 and 45 offhand of
/// the player menu) holding a matching item.
pub fn find_inventory_slot(view: &WorldView, needle: &str) -> Option<usize> {
    // prefer the hotbar
    let order = (36..=44).chain(9..=35).chain(std::iter::once(45));
    for slot in order {
        if let Some(Some(item)) = view.inventory.get(slot)
            && item.matches(needle)
        {
            return Some(slot);
        }
    }
    None
}

pub fn close_container(client: &Client) -> anyhow::Result<bool> {
    let (window_id, _) = menu_info(client)?;
    if window_id == 0 {
        return Ok(false);
    }
    guard(|| azalea::container::ContainerHandleRef::new(window_id, client.clone()).close())?;
    Ok(true)
}

pub fn select_hotbar(client: &Client, index: u8) -> anyhow::Result<()> {
    if index > 8 {
        bail!("hotbar slots are 1-9");
    }
    // the number keys pick a hotbar slot only when no screen is open
    close_gui_for_movement(client);
    guard(|| client.set_selected_hotbar_slot(index))
}

/// Put an item matching `needle` into the main hand.
pub fn equip(bot: &Bot, needle: &str) -> anyhow::Result<String> {
    let client = bot.require_client()?;
    let view = bot.live_view();
    let slot = find_inventory_slot(&view, needle)
        .with_context(|| format!("no `{needle}` in the inventory"))?;
    let name = view.inventory[slot]
        .as_ref()
        .map(|i| i.plain_name())
        .unwrap_or_default();
    if (36..=44).contains(&slot) {
        select_hotbar(&client, (slot - 36) as u8)?;
        return Ok(format!("Holding {name} (hotbar {})", slot - 35));
    }
    if view.container.is_some() {
        bail!("close the open GUI first");
    }
    click(&client, slot, ClickMode::Swap(view.selected_slot))?;
    Ok(format!("Moved {name} to hotbar {}", view.selected_slot + 1))
}

/// Open a container block (chest, furnace, ...) and wait for it to appear.
pub async fn open_container(
    bot: &Bot,
    pos: BlockPos,
    timeout: Duration,
    cancel: &Cancel,
) -> anyhow::Result<String> {
    let client = bot.require_client()?;
    ensure_reach(&client, pos, cancel).await?;
    let mut events = bot.subscribe();
    interact_block(&client, pos, cancel).await?;
    wait_gui_event(&mut events, timeout, cancel)
        .await?
        .ok_or_else(|| anyhow!("no GUI opened within {}s", timeout.as_secs()))
}

/// Wait for any GUI to open. Returns its title, or `None` on timeout.
pub async fn wait_for_gui(
    bot: &Bot,
    timeout: Duration,
    cancel: &Cancel,
) -> anyhow::Result<Option<String>> {
    let mut events = bot.subscribe();
    // a GUI that is already open counts
    if let Some(title) = bot.with_live_view(|v| v.container.as_ref().map(|c| c.title.to_plain())) {
        return Ok(Some(title));
    }
    wait_gui_event(&mut events, timeout, cancel).await
}

async fn wait_gui_event(
    events: &mut broadcast::Receiver<super::BotEvent>,
    timeout: Duration,
    cancel: &Cancel,
) -> anyhow::Result<Option<String>> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        tokio::select! {
            ev = events.recv() => match ev {
                Ok(super::BotEvent::GuiOpen { title, .. }) => {
                    // GuiOpen is sent once the contents arrived; give the
                    // game loop a moment to apply them before reading
                    tokio::time::sleep(Duration::from_millis(60)).await;
                    return Ok(Some(title));
                }
                Ok(super::BotEvent::Disconnected(_)) => bail!("the bot disconnected"),
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => bail!("the bot was removed"),
            },
            _ = tokio::time::sleep_until(deadline) => return Ok(None),
            _ = cancel.cancelled() => bail!("cancelled"),
        }
    }
}

pub fn respawn(client: &Client) -> anyhow::Result<()> {
    guard(|| super::respawn(client))
}
