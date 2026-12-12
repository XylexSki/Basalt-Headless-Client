//! Making bots behave like a vanilla client operated by a person.
//!
//! - paced inventory clicks and chat (people can't click or type instantly)
//! - human-like head movement: turning over a few ticks, in whole mouse
//!   steps, aiming at a point on the target instead of its exact center
//! - arm swings after using items on blocks, like the vanilla client
//! - resource packs downloaded and reported like the vanilla client does
//! - small random variation in timings

use std::{
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};

use anyhow::{Context, bail};
use azalea::{
    BlockPos, Client, InConfigState, Vec3,
    app::{App, Plugin, Update},
    core::tick::GameTick,
    ecs::prelude::*,
    entity::{
        Crouching, LookDirection, Position, dimensions::EntityDimensions, inventory::Inventory,
    },
    interact::SwingArmEvent,
    local_player::WorldHolder,
    packet::{
        config::SendConfigPacketEvent,
        game::{ResourcePackEvent, SendGamePacketEvent},
    },
    physics::PhysicsSystems,
    protocol::packets::{
        config::s_resource_pack as config_pack,
        game::{ServerboundGamePacket, s_resource_pack as game_pack},
    },
    registry::builtin::BlockKind,
};
// the ECS derive macros refer to the `bevy_ecs` crate by name
use azalea::ecs as bevy_ecs;
use parking_lot::Mutex;
use rand::Rng;

use super::Bot;
use crate::{
    cancel::Cancel,
    config::{ResourcePackPolicy, StealthSettings},
};

/// The smallest head rotation a mouse makes at the default sensitivity
/// (vanilla: `(0.5 * 0.6 + 0.2)^3 * 8 * 0.15`). Every rotation the bot makes
/// is a whole number of these steps, like real mouse input. Azalea's own
/// rotations (the pathfinder) use the same step.
pub const ROTATION_STEP: f32 = 0.15;

/// The longest a chat message may wait in the queue before sending fails.
const MAX_CHAT_QUEUE: Duration = Duration::from_secs(20);

// ---------------------------------------------------------------------------
// Pacing
// ---------------------------------------------------------------------------

/// Per-bot timing state.
#[derive(Default)]
pub struct Pacer {
    next_click: Mutex<Option<Instant>>,
    next_chat: Mutex<Option<Instant>>,
}

impl Pacer {
    /// Take the next free time slot, `gap` after the previous one. Returns
    /// how long to wait for it.
    fn reserve(
        slot: &Mutex<Option<Instant>>,
        gap: Duration,
        max_wait: Option<Duration>,
    ) -> Option<Duration> {
        let now = Instant::now();
        let mut next = slot.lock();
        let at = next.map_or(now, |t| t.max(now));
        let wait = at - now;
        if max_wait.is_some_and(|m| wait > m) {
            return None;
        }
        *next = Some(at + gap);
        Some(wait)
    }
}

/// A random duration between two millisecond values (in either order).
pub fn random_between(a: u32, b: u32) -> Duration {
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    Duration::from_millis(rand::rng().random_range(lo..=hi) as u64)
}

/// `base` with random variation of `-down%..+up%`.
pub fn vary(base: Duration, down: u32, up: u32) -> Duration {
    if base.is_zero() {
        return base;
    }
    let lo = 1.0 - down.min(90) as f64 / 100.0;
    let hi = 1.0 + up as f64 / 100.0;
    base.mul_f64(rand::rng().random_range(lo..=hi))
}

/// `base` varied a little, when the timing jitter setting is on.
pub fn jitter(bot: &Bot, base: Duration, down: u32, up: u32) -> Duration {
    if bot.store.read().settings.stealth.timing_jitter {
        vary(base, down, up)
    } else {
        base
    }
}

/// Wait until this bot may click an inventory slot again (a person can't
/// click faster than a few times a second).
pub async fn pace_click(bot: &Bot, cancel: &Cancel) -> anyhow::Result<()> {
    let (min, max) = {
        let s = &bot.store.read().settings.stealth;
        (s.click_delay_min_ms, s.click_delay_max_ms)
    };
    let gap = random_between(min, max);
    let wait = Pacer::reserve(&bot.pacer.next_click, gap, None).unwrap_or_default();
    if !wait.is_zero() && !cancel.sleep(wait).await {
        bail!("cancelled");
    }
    Ok(())
}

/// Reserve a slot for a chat message. Returns how long the message has to
/// wait, or an error when too many messages are already queued.
pub fn reserve_chat(bot: &Bot) -> anyhow::Result<Duration> {
    let interval = bot.store.read().settings.stealth.chat_interval_ms;
    if interval == 0 {
        return Ok(Duration::ZERO);
    }
    let gap = Duration::from_millis(interval as u64);
    match Pacer::reserve(&bot.pacer.next_chat, gap, Some(MAX_CHAT_QUEUE)) {
        Some(wait) => Ok(wait),
        None => bail!(
            "too many chat messages queued (one is sent every {:.1}s to avoid spam kicks; see Settings → Behavior)",
            gap.as_secs_f32()
        ),
    }
}

/// Whether a disconnect reason means "you're reconnecting too fast".
pub fn is_throttle_message(reason: &str) -> bool {
    let r = reason.to_lowercase();
    [
        "throttle",
        "too fast",
        "wait before reconnecting",
        "too many connections",
        "try again later",
        "please wait",
        "rate limit",
    ]
    .iter()
    .any(|p| r.contains(p))
}

// ---------------------------------------------------------------------------
// Per-bot configuration inside the bot's ECS
// ---------------------------------------------------------------------------

/// The settings and identity a bot's ECS plugins need.
#[derive(Clone, Resource)]
pub struct StealthConfig {
    pub settings: StealthSettings,
    pub view_distance: u8,
    pub username: String,
    pub uuid: uuid::Uuid,
    /// The bot's proxy as a URL for HTTP (resource pack downloads).
    pub http_proxy: Option<String>,
    /// Where downloaded server resource packs are kept (one folder per
    /// account, so servers can't link accounts by what's cached).
    pub pack_dir: PathBuf,
    /// The server is on this computer or the local network (then packs may
    /// come from there too).
    pub server_is_local: bool,
}

impl StealthConfig {
    /// The client settings a vanilla client sends.
    pub fn client_information(&self) -> azalea::ClientInformation {
        use azalea::{
            entity::HumanoidArm,
            protocol::common::client_information::{
                ChatVisibility, ModelCustomization, ParticleStatus,
            },
        };
        let locale = self.settings.locale.trim().to_lowercase();
        azalea::ClientInformation {
            language: if locale.is_empty() {
                "en_us".into()
            } else {
                locale
            },
            view_distance: self.view_distance.clamp(2, 32),
            chat_visibility: ChatVisibility::Full,
            chat_colors: true,
            model_customization: ModelCustomization {
                cape: true,
                jacket: true,
                left_sleeve: true,
                right_sleeve: true,
                left_pants: true,
                right_pants: true,
                hat: true,
            },
            main_hand: if self.settings.left_handed {
                HumanoidArm::Left
            } else {
                HumanoidArm::Right
            },
            text_filtering_enabled: false,
            allows_listing: self.settings.allow_server_listing,
            particle_status: ParticleStatus::All,
        }
    }
}

/// The stealth settings of a connected client (defaults when unknown).
pub fn settings_of(client: &Client) -> StealthSettings {
    client
        .ecs
        .read()
        .get_resource::<StealthConfig>()
        .map(|c| c.settings.clone())
        .unwrap_or_default()
}

/// Replace the settings inside a running bot (after they're edited).
pub fn update_settings(client: &Client, settings: &StealthSettings) {
    let mut ecs = client.ecs.write();
    if let Some(mut c) = ecs.get_resource_mut::<StealthConfig>()
        && c.settings != *settings
    {
        c.settings = settings.clone();
    }
}

pub struct StealthPlugin;

impl Plugin for StealthPlugin {
    fn build(&self, app: &mut App) {
        let (tx, rx) = mpsc::channel();
        app.insert_resource(PackReplies {
            tx: Mutex::new(tx),
            rx: Mutex::new(rx),
        })
        .add_systems(
            GameTick,
            aim_tick
                .before(PhysicsSystems)
                .before(azalea::interact::handle_start_use_item_queued),
        )
        .add_systems(Update, (start_pack_requests, send_pack_replies).chain())
        .add_observer(swing_after_use);
    }
}

// ---------------------------------------------------------------------------
// Human-like aiming
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub enum AimAt {
    Angles {
        yaw: f32,
        pitch: f32,
    },
    Point(Vec3),
    /// A point on an entity: `offset` is a fraction of its width (x, z) and
    /// height (y) from its center.
    Entity {
        entity: Entity,
        offset: [f64; 3],
    },
}

impl AimAt {
    /// Somewhere around the middle of an entity's hitbox, like a person
    /// would aim (not exactly at the center or the eyes).
    pub fn entity(entity: Entity) -> Self {
        let mut rng = rand::rng();
        AimAt::Entity {
            entity,
            offset: [
                rng.random_range(-0.22..0.22),
                rng.random_range(-0.05..0.28),
                rng.random_range(-0.22..0.22),
            ],
        }
    }
}

/// Turns the head towards a target a little every tick. Removed once
/// reached, unless `track` is set (then it keeps following the target).
#[derive(Component, Debug)]
pub struct Aim {
    pub at: AimAt,
    pub track: bool,
    pub reached: bool,
    ticks: u32,
}

fn wrap_degrees(d: f32) -> f32 {
    let d = d.rem_euclid(360.0);
    if d > 180.0 { d - 360.0 } else { d }
}

fn aim_point(
    at: &AimAt,
    targets: &Query<(&Position, &EntityDimensions)>,
) -> Option<Result<(f32, f32), Vec3>> {
    Some(match *at {
        AimAt::Angles { yaw, pitch } => Ok((yaw, pitch)),
        AimAt::Point(p) => Err(p),
        AimAt::Entity { entity, offset } => {
            let (pos, dims) = targets.get(entity).ok()?;
            let w = dims.width as f64;
            let h = dims.height as f64;
            Err(Vec3::new(
                pos.x + offset[0] * w,
                pos.y + (0.5 + offset[1]) * h,
                pos.z + offset[2] * w,
            ))
        }
    })
}

#[allow(clippy::type_complexity)]
fn aim_tick(
    mut commands: Commands,
    mut aiming: Query<(
        Entity,
        &mut Aim,
        &mut LookDirection,
        &Position,
        &EntityDimensions,
    )>,
    targets: Query<(&Position, &EntityDimensions)>,
) {
    let mut rng = rand::rng();
    for (me, mut aim, mut look, pos, dims) in &mut aiming {
        aim.ticks += 1;
        let eye = pos.up(dims.eye_height as f64);
        let (yaw, pitch) = match aim_point(&aim.at, &targets) {
            Some(Ok(angles)) => angles,
            Some(Err(point)) => {
                let d = azalea::bot::direction_looking_at(eye, point);
                (d.y_rot(), d.x_rot())
            }
            None => {
                // the target is gone
                commands.entity(me).remove::<Aim>();
                continue;
            }
        };
        let dy = wrap_degrees(yaw - look.y_rot());
        let dp = pitch.clamp(-90.0, 90.0) - look.x_rot();
        let dist = (dy * dy + dp * dp).sqrt();
        if dist <= ROTATION_STEP * 1.01 || (!aim.track && aim.ticks > 40) {
            if !aim.reached {
                tracing::debug!(
                    "aim reached in {} ticks (yaw {:.2}, pitch {:.2})",
                    aim.ticks,
                    look.y_rot(),
                    look.x_rot()
                );
            }
            aim.reached = true;
            if !aim.track {
                commands.entity(me).remove::<Aim>();
            }
            continue;
        }
        aim.reached = false;
        // a quick flick that slows down near the target, like a hand
        let fraction = if dist < 3.0 {
            1.0
        } else {
            rng.random_range(0.5..0.8)
        };
        let step = (dist * fraction).min(65.0);
        let mut sy = dy / dist * step;
        let mut sp = dp / dist * step;
        if dist > 6.0 {
            // the hand doesn't move in a perfectly straight line
            let wobble = (step * 0.04).min(1.2);
            sy += rng.random_range(-wobble..=wobble);
            sp += rng.random_range(-wobble..=wobble) * 0.6;
        }
        let before = (look.y_rot(), look.x_rot());
        // `update` rounds the change to whole mouse steps
        look.update(LookDirection::new(before.0 + sy, before.1 + sp));
        if (look.y_rot(), look.x_rot()) == before {
            // too small to round to a step: move one step
            let one = |d: f32| {
                if d.abs() >= ROTATION_STEP / 2.0 {
                    d.signum() * ROTATION_STEP
                } else {
                    0.0
                }
            };
            look.update(LookDirection::new(before.0 + one(dy), before.1 + one(dp)));
        }
    }
}

/// Where an entity's eyes are.
fn eye_of(world: &World, entity: Entity) -> Option<Vec3> {
    let pos = world.get::<Position>(entity)?;
    let h = world
        .get::<EntityDimensions>(entity)
        .map(|d| d.eye_height as f64)
        .unwrap_or(1.62);
    Some(pos.up(h))
}

/// Start turning towards something. Returns at once; with human aim off the
/// head turns immediately (to the entity's eyes for entities).
pub fn start_aim(client: &Client, at: AimAt, track: bool) -> anyhow::Result<()> {
    let human = settings_of(client).human_aim;
    super::actions::guard(|| {
        let mut ecs = client.ecs.write();
        if human {
            ecs.entity_mut(client.entity).insert(Aim {
                at,
                track,
                reached: false,
                ticks: 0,
            });
            return;
        }
        let me = eye_of(&ecs, client.entity);
        let angles = |target: Option<Vec3>| {
            let (me, target) = (me?, target?);
            let d = azalea::bot::direction_looking_at(me, target);
            Some((d.y_rot(), d.x_rot()))
        };
        let target = match at {
            AimAt::Angles { yaw, pitch } => Some((yaw, pitch)),
            AimAt::Point(p) => angles(Some(p)),
            AimAt::Entity { entity, .. } => angles(eye_of(&ecs, entity)),
        };
        ecs.entity_mut(client.entity).remove::<Aim>();
        if let Some((yaw, pitch)) = target
            && let Some(mut look) = ecs.get_mut::<LookDirection>(client.entity)
        {
            look.update(LookDirection::new(yaw, pitch));
        }
    })
}

/// Stop turning (the user took over the mouse, or the target is done).
pub fn stop_aim(client: &Client) {
    let _ = super::actions::guard(|| {
        client.ecs.write().entity_mut(client.entity).remove::<Aim>();
    });
}

/// Whether the head has reached the target given to [`start_aim`].
fn aim_state(client: &Client) -> Option<bool> {
    let ecs = client.ecs.read();
    ecs.get::<Aim>(client.entity).map(|a| a.reached)
}

/// Turn towards something and wait until the head gets there.
pub async fn aim(client: &Client, at: AimAt, track: bool, cancel: &Cancel) -> anyhow::Result<()> {
    start_aim(client, at, track)?;
    let mut rx = super::actions::ticks(client).context("the bot isn't connected")?;
    for _ in 0..60 {
        match aim_state(client) {
            None | Some(true) => return Ok(()),
            Some(false) => {}
        }
        tokio::select! {
            r = rx.recv() => {
                if let Err(tokio::sync::broadcast::error::RecvError::Closed) = r {
                    bail!("the bot disconnected");
                }
            }
            _ = cancel.cancelled() => {
                stop_aim(client);
                bail!("cancelled");
            }
        }
    }
    Ok(())
}

/// A point on a block's face that's visible from the bot's eyes (with a
/// little randomness), for looking at a block like a person would.
pub fn block_aim_point(client: &Client, pos: BlockPos) -> Vec3 {
    use azalea::physics::collision::BlockWithShape;
    let center = pos.center();
    let Ok(Some((eye, world))) = super::actions::guard(|| {
        let ecs = client.ecs.read();
        let p = ecs.get::<Position>(client.entity)?;
        let h = ecs
            .get::<EntityDimensions>(client.entity)
            .map(|d| d.eye_height)
            .unwrap_or(1.62);
        let world = ecs.get::<WorldHolder>(client.entity)?.shared.clone();
        Some((p.up(h as f64), world))
    }) else {
        return center;
    };
    let world = world.read();
    let solid = |p: BlockPos| {
        world
            .get_block_state(p)
            .is_some_and(|s| s.is_collision_shape_full())
    };
    let e = [eye.x, eye.y, eye.z];
    let c = [center.x, center.y, center.z];
    let mut best: Option<(f64, Vec3)> = None;
    let mut rng = rand::rng();
    for axis in 0..3 {
        for sign in [-1.0f64, 1.0] {
            let plane = c[axis] + sign * 0.5;
            // the face must point towards the eyes
            if (e[axis] - plane) * sign <= 0.0 {
                continue;
            }
            let mut o = [0i32; 3];
            o[axis] = sign as i32;
            if solid(BlockPos::new(pos.x + o[0], pos.y + o[1], pos.z + o[2])) {
                continue;
            }
            let mut p = c;
            p[axis] = plane - sign * 0.02;
            for (other, value) in p.iter_mut().enumerate() {
                if other != axis {
                    *value += rng.random_range(-0.28..0.28);
                }
            }
            let point = Vec3::new(p[0], p[1], p[2]);
            let d = point.distance_to(eye);
            if best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, point));
            }
        }
    }
    best.map(|b| b.1).unwrap_or(center)
}

/// What the crosshair is on right now.
pub fn crosshair(client: &Client) -> Option<azalea::core::hit_result::HitResult> {
    super::actions::guard(|| client.hit_result()).ok()
}

pub fn crosshair_entity(client: &Client) -> Option<Entity> {
    match crosshair(client)? {
        azalea::core::hit_result::HitResult::Entity(e) => Some(e.entity),
        _ => None,
    }
}

pub fn crosshair_block(client: &Client) -> Option<BlockPos> {
    match crosshair(client)? {
        azalea::core::hit_result::HitResult::Block(b) if !b.miss => Some(b.block_pos),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Arm swings after using items
// ---------------------------------------------------------------------------

/// Blocks that do something when right clicked with an empty hand (the
/// vanilla client swings the arm for these).
fn is_interactive_block(name: &str) -> bool {
    const EXACT: &[&str] = &[
        "chest",
        "trapped_chest",
        "ender_chest",
        "barrel",
        "furnace",
        "blast_furnace",
        "smoker",
        "crafting_table",
        "crafter",
        "enchanting_table",
        "anvil",
        "chipped_anvil",
        "damaged_anvil",
        "brewing_stand",
        "hopper",
        "dispenser",
        "dropper",
        "loom",
        "stonecutter",
        "grindstone",
        "smithing_table",
        "cartography_table",
        "lectern",
        "note_block",
        "repeater",
        "comparator",
        "daylight_detector",
        "lever",
        "bell",
        "beacon",
        "cake",
        "respawn_anchor",
        "composter",
        "jukebox",
        "flower_pot",
        "decorated_pot",
        "chiseled_bookshelf",
        "vault",
        "command_block",
        "chain_command_block",
        "repeating_command_block",
        "structure_block",
        "jigsaw",
        "dragon_egg",
        "redstone_ore",
        "deepslate_redstone_ore",
    ];
    if EXACT.contains(&name) {
        return true;
    }
    if name == "iron_door" || name == "iron_trapdoor" {
        return false;
    }
    name.ends_with("_door")
        || name.ends_with("_trapdoor")
        || name.ends_with("_fence_gate")
        || name.ends_with("_button")
        || name.ends_with("_bed")
        || name.ends_with("shulker_box")
        || name.ends_with("_sign")
        || name.ends_with("_candle")
        || name == "candle"
        || name.ends_with("cake")
        || name.contains("cauldron")
        || name.ends_with("campfire")
        || name.ends_with("copper_golem_statue")
        || name.ends_with("_shelf")
}

/// Item ids that are placed as a block with a different name.
fn places_block(item: &str) -> bool {
    const PLACEABLE: &[&str] = &[
        "redstone",
        "string",
        "wheat_seeds",
        "beetroot_seeds",
        "melon_seeds",
        "pumpkin_seeds",
        "torchflower_seeds",
        "pitcher_pod",
        "carrot",
        "potato",
        "sweet_berries",
        "glow_berries",
        "cocoa_beans",
        "item_frame",
        "glow_item_frame",
        "painting",
        "armor_stand",
        "end_crystal",
        "minecart",
        "chest_minecart",
        "furnace_minecart",
        "hopper_minecart",
        "tnt_minecart",
        "bone_meal",
        "flint_and_steel",
        "fire_charge",
        "ender_eye",
        "honeycomb",
        "lead",
        "name_tag",
        "written_book",
        "writable_book",
        "brush",
    ];
    if PLACEABLE.contains(&item)
        || item.ends_with("_spawn_egg")
        || item.ends_with("_boat")
        || item.ends_with("_raft")
        || item.ends_with("_chest_boat")
        || item.ends_with("_chest_raft")
        || item.ends_with("_banner_pattern")
    {
        return true;
    }
    // block items share their block's name (stone, oak_planks, torch...)
    item.parse::<BlockKind>().is_ok()
}

/// Tools that change the block they're used on.
fn tool_works_on(item: &str, block: &str) -> bool {
    if item.ends_with("_hoe") {
        return matches!(
            block,
            "dirt" | "grass_block" | "dirt_path" | "coarse_dirt" | "rooted_dirt"
        );
    }
    if item.ends_with("_shovel") {
        return matches!(
            block,
            "grass_block" | "dirt" | "podzol" | "mycelium" | "coarse_dirt" | "rooted_dirt"
        ) || block.ends_with("campfire");
    }
    if item.ends_with("_axe") {
        return block.ends_with("_log")
            || block.ends_with("_wood")
            || block.ends_with("_stem")
            || block.ends_with("_hyphae")
            || block == "bamboo_block"
            || block.contains("copper");
    }
    if item == "shears" {
        return block == "pumpkin" || block.contains("beehive") || block == "bee_nest";
    }
    if item.ends_with("bucket") {
        return true;
    }
    false
}

/// Items whose right click (in the air) swings the arm.
fn use_swings(item: &str) -> bool {
    matches!(
        item,
        "ender_pearl"
            | "snowball"
            | "egg"
            | "blue_egg"
            | "brown_egg"
            | "experience_bottle"
            | "splash_potion"
            | "lingering_potion"
            | "fishing_rod"
            | "wind_charge"
            | "firework_rocket"
            | "ender_eye"
            | "saddle"
            | "lead"
    ) || item.ends_with("_helmet")
        || item.ends_with("_chestplate")
        || item.ends_with("_leggings")
        || item.ends_with("_boots")
        || item == "elytra"
        || item == "turtle_helmet"
        || item.ends_with("bucket")
}

/// Does the vanilla client swing its arm after this right click on a block?
pub fn use_on_swings(block: &str, item: Option<&str>, sneaking: bool) -> bool {
    let holding = item.filter(|i| *i != "air");
    // sneaking with an item in hand skips the block's own action
    if is_interactive_block(block) && !(sneaking && holding.is_some()) {
        return true;
    }
    match holding {
        Some(item) => places_block(item) || tool_works_on(item, block),
        None => false,
    }
}

fn strip_ns(s: &str) -> &str {
    s.strip_prefix("minecraft:").unwrap_or(s)
}

fn swing_after_use(
    event: On<SendGamePacketEvent>,
    mut commands: Commands,
    config: Option<Res<StealthConfig>>,
    query: Query<(&Inventory, Option<&Crouching>, &WorldHolder)>,
) {
    if !config.is_some_and(|c| c.settings.swing_on_use) {
        return;
    }
    let me = event.sent_by;
    let Ok((inventory, crouching, world)) = query.get(me) else {
        return;
    };
    let held = inventory.held_item();
    let item = (!held.is_empty()).then(|| held.kind().to_str().to_owned());
    let item = item.as_deref().map(strip_ns);
    let swing = match &event.packet {
        ServerboundGamePacket::UseItemOn(p) => {
            let block = world
                .shared
                .read()
                .get_block_state(p.block_hit.block_pos)
                .map(|s| BlockKind::from(s).to_str().to_owned())
                .unwrap_or_default();
            use_on_swings(strip_ns(&block), item, crouching.is_some_and(|c| **c))
        }
        ServerboundGamePacket::UseItem(_) => item.is_some_and(use_swings),
        _ => false,
    };
    if swing {
        commands.trigger(SwingArmEvent { entity: me });
    }
}

// ---------------------------------------------------------------------------
// Server resource packs
// ---------------------------------------------------------------------------

/// What we tell the server about a resource pack, in vanilla's numbering.
///
/// Azalea's packet enum lacks vanilla's `DOWNLOADED` (4), so its later
/// variants are off by one; [`PackStatus::wire`] picks the variant whose
/// number on the wire is the vanilla one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PackStatus {
    Loaded,
    Declined,
    FailedDownload,
    Accepted,
    Downloaded,
    InvalidUrl,
}

impl PackStatus {
    fn wire(self) -> config_pack::Action {
        use config_pack::Action as A;
        match self {
            PackStatus::Loaded => A::SuccessfullyLoaded,     // 0
            PackStatus::Declined => A::Declined,             // 1
            PackStatus::FailedDownload => A::FailedDownload, // 2
            PackStatus::Accepted => A::Accepted,             // 3
            PackStatus::Downloaded => A::InvalidUrl,         // 4 = vanilla DOWNLOADED
            PackStatus::InvalidUrl => A::FailedReload,       // 5 = vanilla INVALID_URL
        }
    }

    fn wire_game(self) -> game_pack::Action {
        use game_pack::Action as A;
        match self {
            PackStatus::Loaded => A::SuccessfullyLoaded,
            PackStatus::Declined => A::Declined,
            PackStatus::FailedDownload => A::FailedDownload,
            PackStatus::Accepted => A::Accepted,
            PackStatus::Downloaded => A::InvalidUrl,
            PackStatus::InvalidUrl => A::FailedReload,
        }
    }
}

struct PackReply {
    entity: Entity,
    id: uuid::Uuid,
    status: PackStatus,
    /// The pack's translations, sent with "loaded".
    translations: Option<std::collections::HashMap<String, String>>,
}

#[derive(Resource)]
struct PackReplies {
    tx: Mutex<mpsc::Sender<PackReply>>,
    rx: Mutex<mpsc::Receiver<PackReply>>,
}

fn start_pack_requests(
    mut events: MessageReader<ResourcePackEvent>,
    config: Option<Res<StealthConfig>>,
    replies: Res<PackReplies>,
) {
    for ev in events.read() {
        let config = config.as_deref().cloned();
        let tx = replies.tx.lock().clone();
        let (entity, id, url, hash) = (ev.entity, ev.id, ev.url.clone(), ev.hash.clone());
        crate::runtime::spawn(async move {
            let send = |status, translations| {
                let _ = tx.send(PackReply {
                    entity,
                    id,
                    status,
                    translations,
                });
            };
            handle_pack(config, &url, &hash, send).await;
        });
    }
}

async fn handle_pack(
    config: Option<StealthConfig>,
    url: &str,
    hash: &str,
    send_with: impl Fn(PackStatus, Option<std::collections::HashMap<String, String>>),
) {
    let send = |status| send_with(status, None);
    let Some(config) = config else {
        send(PackStatus::Accepted);
        send(PackStatus::Loaded);
        return;
    };
    let jitter = config.settings.timing_jitter;
    let pause = |lo: u32, hi: u32| {
        let d = if jitter {
            random_between(lo, hi)
        } else {
            Duration::from_millis(lo as u64)
        };
        tokio::time::sleep(d)
    };
    // the player reads the prompt and clicks "Proceed"
    pause(350, 1100).await;
    match config.settings.resource_packs {
        ResourcePackPolicy::Decline => send(PackStatus::Declined),
        ResourcePackPolicy::AcceptWithoutDownload => {
            send(PackStatus::Accepted);
            pause(500, 1600).await;
            send(PackStatus::Downloaded);
            pause(400, 1400).await;
            send(PackStatus::Loaded);
        }
        ResourcePackPolicy::Download => {
            let Ok(parsed) = reqwest::Url::parse(url) else {
                send(PackStatus::InvalidUrl);
                return;
            };
            if !matches!(parsed.scheme(), "http" | "https") {
                send(PackStatus::InvalidUrl);
                return;
            }
            send(PackStatus::Accepted);
            if !config.server_is_local && is_local_host(&parsed) {
                // a server probing this computer or its network through the
                // client: answer like a client that found nothing there
                tracing::warn!("refused a server resource pack from a local address: {url}");
                pause(30, 120).await;
                send(PackStatus::FailedDownload);
                return;
            }
            match download_pack(&config, url, hash).await {
                Ok((size, translations)) => {
                    tracing::info!("downloaded server resource pack ({size} bytes)");
                    send(PackStatus::Downloaded);
                    // reloading resources takes a moment, more for big packs
                    let ms = 250 + (size / 4096).min(5000) as u32;
                    pause(ms, ms + 700).await;
                    send_with(PackStatus::Loaded, Some(translations));
                }
                Err(e) => {
                    tracing::warn!("couldn't download the server resource pack: {e:#}");
                    send(PackStatus::FailedDownload);
                }
            }
        }
    }
}

/// Vanilla refuses packs bigger than this.
const MAX_PACK_BYTES: u64 = 250 * 1024 * 1024;

/// Whether a URL points at this computer or a private network.
fn is_local_host(url: &reqwest::Url) -> bool {
    use std::net::IpAddr;
    match url.host() {
        Some(url::Host::Domain(d)) => {
            let d = d.trim_end_matches('.').to_ascii_lowercase();
            d == "localhost" || d.ends_with(".localhost") || d.ends_with(".local")
        }
        Some(url::Host::Ipv4(ip)) => is_local_ip(IpAddr::V4(ip)),
        Some(url::Host::Ipv6(ip)) => is_local_ip(IpAddr::V6(ip)),
        None => false,
    }
}

pub fn is_local_ip(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.octets()[0] == 100 && (v4.octets()[1] & 0xC0) == 64 // 100.64/10
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_local_ip(IpAddr::V4(v4));
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || (v6.segments()[0] & 0xfe00) == 0xfc00 // unique local
                || (v6.segments()[0] & 0xffc0) == 0xfe80 // link local
        }
    }
}

/// Download a server resource pack like the vanilla client (same headers,
/// through the bot's proxy), check its SHA-1 and keep it in the cache.
/// Returns its size and translations.
async fn download_pack(
    config: &StealthConfig,
    url: &str,
    hash: &str,
) -> anyhow::Result<(u64, std::collections::HashMap<String, String>)> {
    let hash = hash.trim().to_lowercase();
    let valid_hash = hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit());
    let cached = valid_hash.then(|| config.pack_dir.join(format!("{hash}.zip")));
    if let Some(path) = &cached
        && let Ok(meta) = std::fs::metadata(path)
    {
        // vanilla checks the cached copy's hash before reusing it
        let bytes = std::fs::read(path)?;
        if sha1_smol::Sha1::from(&bytes).digest().to_string() == hash {
            return Ok((meta.len(), super::lang::read_pack_translations(&bytes)));
        }
    }
    let version = crate::MC_VERSION;
    let mut builder = reqwest::Client::builder()
        .user_agent(format!("Minecraft Java/{version}"))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(120));
    if let Some(p) = &config.http_proxy {
        builder = builder.proxy(reqwest::Proxy::all(p)?);
    }
    let http = builder.build()?;
    let mut res = http
        .get(url)
        .header("X-Minecraft-Username", &config.username)
        .header("X-Minecraft-UUID", config.uuid.simple().to_string())
        .header("X-Minecraft-Version", version)
        .header("X-Minecraft-Version-ID", version)
        .header(
            "X-Minecraft-Pack-Format",
            crate::RESOURCE_PACK_FORMAT.to_string(),
        )
        .send()
        .await?
        .error_for_status()?;
    if res.content_length().is_some_and(|l| l > MAX_PACK_BYTES) {
        bail!("the pack is too big");
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = res.chunk().await? {
        bytes.extend_from_slice(&chunk);
        if bytes.len() as u64 > MAX_PACK_BYTES {
            bail!("the pack is too big");
        }
    }
    let got = sha1_smol::Sha1::from(&bytes).digest().to_string();
    if valid_hash && got != hash {
        bail!("the pack's SHA-1 doesn't match ({got} instead of {hash})");
    }
    let path = config.pack_dir.join(format!("{got}.zip"));
    if std::fs::create_dir_all(&config.pack_dir).is_ok() {
        let _ = std::fs::write(&path, &bytes);
        prune_pack_cache(&config.pack_dir);
    }
    let translations = super::lang::read_pack_translations(&bytes);
    Ok((bytes.len() as u64, translations))
}

/// Keep the pack cache under ~1 GB, deleting the oldest packs first.
fn prune_pack_cache(dir: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            m.is_file().then(|| {
                (
                    m.modified().unwrap_or(std::time::UNIX_EPOCH),
                    m.len(),
                    e.path(),
                )
            })
        })
        .collect();
    files.sort();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    for (_, len, path) in files {
        if total <= 1024 * 1024 * 1024 {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total -= len;
        }
    }
}

fn send_pack_replies(
    replies: Res<PackReplies>,
    mut commands: Commands,
    states: Query<Option<&InConfigState>>,
    language: Option<Res<super::vanilla::ServerLanguage>>,
) {
    let rx = replies.rx.lock();
    while let Ok(reply) = rx.try_recv() {
        if let (Some(strings), Some(language)) = (reply.translations.clone(), language.as_ref()) {
            language.0.lock().add(reply.id, strings);
        }
        let Ok(config_state) = states.get(reply.entity) else {
            continue;
        };
        if config_state.is_some() {
            commands.trigger(SendConfigPacketEvent::new(
                reply.entity,
                config_pack::ServerboundResourcePack {
                    id: reply.id,
                    action: reply.status.wire(),
                },
            ));
        } else {
            commands.trigger(SendGamePacketEvent::new(
                reply.entity,
                game_pack::ServerboundResourcePack {
                    id: reply.id,
                    action: reply.status.wire_game(),
                },
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_pack_hosts() {
        let local = |u: &str| is_local_host(&reqwest::Url::parse(u).unwrap());
        for u in [
            "http://localhost/p.zip",
            "http://LOCALHOST./p.zip",
            "http://printer.local/p.zip",
            "http://127.0.0.1:8080/p.zip",
            "http://10.1.2.3/p.zip",
            "http://192.168.0.5/p.zip",
            "http://172.20.0.1/p.zip",
            "http://169.254.1.1/p.zip",
            "http://100.100.1.1/p.zip",
            "http://0.0.0.0/p.zip",
            "http://[::1]/p.zip",
            "http://[fd00::1]/p.zip",
            "http://[fe80::1]/p.zip",
            "http://[::ffff:192.168.1.1]/p.zip",
        ] {
            assert!(local(u), "{u}");
        }
        for u in [
            "https://example.com/p.zip",
            "http://8.8.8.8/p.zip",
            "http://172.32.0.1/p.zip",
            "http://100.128.0.1/p.zip",
            "http://[2606:4700::1]/p.zip",
            "http://localhost.example.com/p.zip",
        ] {
            assert!(!local(u), "{u}");
        }
    }

    #[test]
    fn reservations_are_spaced() {
        let slot = Mutex::new(None);
        let gap = Duration::from_millis(500);
        assert_eq!(Pacer::reserve(&slot, gap, None), Some(Duration::ZERO));
        let second = Pacer::reserve(&slot, gap, None).unwrap();
        assert!(
            second > Duration::from_millis(450) && second <= gap,
            "{second:?}"
        );
        let third = Pacer::reserve(&slot, gap, None).unwrap();
        assert!(third > Duration::from_millis(950), "{third:?}");
        // a full queue refuses without reserving
        assert_eq!(
            Pacer::reserve(&slot, gap, Some(Duration::from_millis(100))),
            None
        );
        let fourth = Pacer::reserve(&slot, gap, None).unwrap();
        assert!(fourth > Duration::from_millis(1450), "{fourth:?}");
    }

    #[test]
    fn random_between_is_in_range() {
        for _ in 0..200 {
            let d = random_between(240, 110).as_millis();
            assert!((110..=240).contains(&d));
        }
        assert_eq!(random_between(5, 5), Duration::from_millis(5));
    }

    #[test]
    fn pack_status_matches_vanilla_numbers() {
        use azalea::buf::AzBuf;
        // vanilla: SUCCESSFULLY_LOADED, DECLINED, FAILED_DOWNLOAD, ACCEPTED,
        // DOWNLOADED, INVALID_URL, FAILED_RELOAD, DISCARDED
        for (status, wire) in [
            (PackStatus::Loaded, 0u8),
            (PackStatus::Declined, 1),
            (PackStatus::FailedDownload, 2),
            (PackStatus::Accepted, 3),
            (PackStatus::Downloaded, 4),
            (PackStatus::InvalidUrl, 5),
        ] {
            let mut a = Vec::new();
            status.wire().azalea_write(&mut a).unwrap();
            assert_eq!(a, vec![wire], "{status:?}");
            let mut b = Vec::new();
            status.wire_game().azalea_write(&mut b).unwrap();
            assert_eq!(b, vec![wire], "{status:?}");
        }
    }

    #[test]
    fn predicts_arm_swings() {
        // opening a chest swings, even with an item in hand
        assert!(use_on_swings("chest", None, false));
        assert!(use_on_swings("chest", Some("diamond_sword"), false));
        // ...but not while sneaking with an item (that places/uses the item)
        assert!(!use_on_swings("chest", Some("diamond_sword"), true));
        // placing blocks swings
        assert!(use_on_swings("stone", Some("cobblestone"), false));
        assert!(use_on_swings("grass_block", Some("wheat_seeds"), false));
        assert!(use_on_swings("dirt", Some("iron_hoe"), false));
        // nothing happens: no swing
        assert!(!use_on_swings("stone", None, false));
        assert!(!use_on_swings("stone", Some("diamond_sword"), false));
        assert!(!use_on_swings("iron_door", None, false));
        assert!(use_on_swings("oak_door", None, false));
        assert!(use_swings("ender_pearl"));
        assert!(!use_swings("bow"));
        assert!(!use_swings("bread"));
    }

    #[test]
    fn throttle_messages() {
        assert!(is_throttle_message(
            "Connection throttled! Please wait before reconnecting."
        ));
        assert!(is_throttle_message(
            "You are logging in too fast, try again later."
        ));
        assert!(!is_throttle_message("You have been banned"));
    }

    #[test]
    fn wraps_degrees() {
        assert_eq!(wrap_degrees(190.0), -170.0);
        assert_eq!(wrap_degrees(-190.0), 170.0);
        assert_eq!(wrap_degrees(360.0 + 30.0), 30.0);
    }
}
