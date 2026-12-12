//! Behaviour of the vanilla client that Azalea doesn't have (or does
//! differently), so servers see what a real client would send:
//!
//! - movement input: strafing in the direction the input packet says, and
//!   the slowdown while using an item
//! - the attack key: clicking and holding to mine exactly like
//!   `Minecraft.startAttack/continueAttack` and `MultiPlayerGameMode`
//!   (release aborts, 5-tick pause between blocks, miss cooldown)
//! - sign editing: the edit screen a server opens, closed and answered when
//!   vanilla would close it, with the text resolved like vanilla
//! - anvils: the rename packet vanilla sends when an item is put in
//! - chat acknowledgements for signed chat
//! - the item on the cursor: set when the server says so and emptied when a
//!   screen closes or another one opens (Azalea predicts clicks, but ignores
//!   the server's corrections, which left items stuck to the cursor)

use std::collections::HashMap;

use azalea::app::{App, Plugin, Update};
use azalea::ecs as bevy_ecs;
use azalea::{
    BlockPos, FormattedText,
    attack::{AttackQueued, TicksSinceLastAttack},
    block::{BlockState, BlockTrait},
    core::{
        direction::Direction,
        game_type::GameMode,
        hit_result::HitResult,
        position::{ChunkPos, Vec2},
        tick::GameTick,
    },
    ecs::prelude::*,
    entity::{
        ActiveEffects, Attributes, Crouching, FluidOnEyes, LocalEntity, Physics, PlayerAbilities,
        Position, dimensions::EntityDimensions, inventory::Inventory,
        metadata::AbstractLivingUsingItem, mining::get_mine_progress,
    },
    interact::{
        BlockStatePredictionHandler, SwingArmEvent, check_is_interaction_restricted,
        pick::HitResultComponent,
    },
    inventory::ItemStack,
    local_player::{LocalGameMode, WorldHolder},
    mining::FinishMiningBlockEvent,
    packet::game::{ReceiveGamePacketEvent, SendGamePacketEvent},
    physics::{PhysicsSystems, local_player::PhysicsState},
    protocol::packets::game::{
        ClientboundGamePacket, ServerboundChatAck, ServerboundPlayerAction, ServerboundRenameItem,
        ServerboundSignUpdate, s_player_action::Action,
    },
    registry::builtin::{BlockEntityKind, BlockKind},
};
use parking_lot::Mutex;

use super::lang::{PackTranslations, plain_string};

pub struct VanillaPlugin;

impl Plugin for VanillaPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ServerLanguage>()
            .init_resource::<VanillaState>()
            .init_resource::<Screens>()
            .add_systems(
                GameTick,
                vanilla_movement_input
                    .after(azalea::movement::local_player_ai_step)
                    .before(azalea::physics::ai_step)
                    .in_set(PhysicsSystems),
            )
            .add_systems(
                GameTick,
                (
                    attack_key_tick,
                    sign_editor_tick,
                    anvil_tick,
                    inventory_screen_tick,
                )
                    .chain()
                    .before(PhysicsSystems)
                    .before(azalea::movement::send_position)
                    .before(azalea::attack::handle_attack_queued)
                    .before(azalea::mining::MiningSystems),
            )
            .add_systems(Update, read_game_packets)
            .add_observer(clear_cursor_on_close);
    }
}

/// Translations from the server resource packs this bot loaded.
#[derive(Default, Resource)]
pub struct ServerLanguage(pub Mutex<PackTranslations>);

impl ServerLanguage {
    pub fn snapshot(&self) -> PackTranslations {
        self.0.lock().clone()
    }
}

// ---------------------------------------------------------------------------
// Movement input
// ---------------------------------------------------------------------------

/// Azalea turns `WalkDirection::Left` into a rightward impulse while its
/// input packet says "left" (vanilla: left is +x of the move vector). This
/// redoes `LocalPlayer.modifyInput` with vanilla's sign, and slows the
/// player to 20% while using an item, like vanilla.
#[allow(clippy::type_complexity)]
fn vanilla_movement_input(
    mut query: Query<
        (
            &PhysicsState,
            &mut Physics,
            &Crouching,
            &Attributes,
            Option<&AbstractLivingUsingItem>,
        ),
        (With<LocalEntity>, With<azalea::entity::HasClientLoaded>),
    >,
) {
    for (state, mut physics, crouching, attributes, using) in &mut query {
        let input = Vec2::new(-state.move_vector.x, state.move_vector.y);
        let using = using.is_some_and(|u| **u);
        let v = modify_input(input, using, **crouching, attributes);
        physics.x_acceleration = v.x;
        physics.z_acceleration = v.y;
    }
}

/// `LocalPlayer.modifyInput` (1.21.11).
fn modify_input(v: Vec2, using_item: bool, moving_slowly: bool, attributes: &Attributes) -> Vec2 {
    if v.length_squared() == 0.0 {
        return v;
    }
    let mut v = v * 0.98;
    if using_item {
        // UseEffects.DEFAULT.speedMultiplier
        v *= 0.2;
    }
    if moving_slowly {
        v *= attributes.sneaking_speed.calculate() as f32;
    }
    // modifyInputSpeedForSquareMovement
    let length = v.length();
    if length <= 0.0 {
        return v;
    }
    let unit = v * (1.0 / length);
    let (x, y) = (unit.x.abs(), unit.y.abs());
    let ratio = if y > x { x / y } else { y / x };
    let to_square = (1.0 + ratio * ratio).sqrt();
    unit * (length * to_square).min(1.0)
}

// ---------------------------------------------------------------------------
// The attack key
// ---------------------------------------------------------------------------

/// The attack (left mouse) key of a bot that's played by hand or by a
/// script, handled like the vanilla client each tick. Insert it with
/// [`press_attack`] / [`set_attack_held`].
#[derive(Component, Debug, Default)]
pub struct AttackKey {
    /// Held down (and the game has the mouse, no screen open).
    pub held: bool,
    /// Presses since the last tick; each one is a `startAttack`.
    pub presses: u32,
    miss_time: u32,
    // MultiPlayerGameMode
    destroying: bool,
    pos: BlockPos,
    item: ItemStack,
    progress: f32,
    ticks: f32,
    destroy_delay: u32,
}

impl AttackKey {
    /// The block being broken and how far along (0..1), for the view.
    pub fn breaking(&self) -> Option<(BlockPos, f32)> {
        self.destroying.then_some((self.pos, self.progress))
    }

    pub fn is_destroying(&self) -> bool {
        self.destroying
    }
}

/// Press the attack key once (it stays held until [`set_attack_held`]).
pub fn press_attack(client: &azalea::Client) {
    let mut ecs = client.ecs.write();
    let mut e = ecs.entity_mut(client.entity);
    match e.get_mut::<AttackKey>() {
        Some(mut k) => {
            k.presses += 1;
            k.held = true;
        }
        None => {
            e.insert(AttackKey {
                held: true,
                presses: 1,
                ..Default::default()
            });
        }
    }
}

pub fn set_attack_held(client: &azalea::Client, held: bool) {
    let mut ecs = client.ecs.write();
    let mut e = ecs.entity_mut(client.entity);
    match e.get_mut::<AttackKey>() {
        Some(mut k) => k.held = held,
        None if held => {
            e.insert(AttackKey {
                held: true,
                ..Default::default()
            });
        }
        None => {}
    }
}

/// The block the bot is breaking with the attack key, and the progress.
pub fn breaking(client: &azalea::Client) -> Option<(BlockPos, f32)> {
    let ecs = client.ecs.read();
    ecs.get::<AttackKey>(client.entity)
        .and_then(|k| k.breaking())
}

fn same_item(a: &ItemStack, b: &ItemStack) -> bool {
    // ItemStack.isSameItemSameComponents: the count doesn't matter
    match (a, b) {
        (ItemStack::Empty, ItemStack::Empty) => true,
        (ItemStack::Present(a), ItemStack::Present(b)) => {
            a.kind == b.kind && a.component_patch == b.component_patch
        }
        _ => false,
    }
}

struct Ctx<'a, 'w, 's> {
    entity: Entity,
    commands: &'a mut Commands<'w, 's>,
    world: &'a azalea::world::World,
    creative: bool,
    game_mode: GameMode,
    inventory: &'a Inventory,
    prediction: &'a mut BlockStatePredictionHandler,
    fluid_on_eyes: &'a FluidOnEyes,
    physics: &'a Physics,
    attributes: &'a Attributes,
    effects: &'a ActiveEffects,
}

impl Ctx<'_, '_, '_> {
    fn send(
        &mut self,
        packet: impl azalea::protocol::packets::Packet<
            azalea::protocol::packets::game::ServerboundGamePacket,
        >,
    ) {
        self.commands
            .trigger(SendGamePacketEvent::new(self.entity, packet.into_variant()));
    }

    fn swing(&mut self) {
        self.commands.trigger(SwingArmEvent {
            entity: self.entity,
        });
    }

    fn state(&self, pos: BlockPos) -> BlockState {
        self.world.get_block_state(pos).unwrap_or_default()
    }

    fn progress_of(&self, state: BlockState) -> f32 {
        let block = Box::<dyn BlockTrait>::from(state);
        get_mine_progress(
            block.as_ref(),
            self.inventory.held_item(),
            self.fluid_on_eyes,
            self.physics,
            self.attributes,
            self.effects,
        )
    }

    /// `startPrediction` + `destroyBlock`: send the packet with a new
    /// sequence number and break the block locally.
    fn predict_break(&mut self, action: Action, pos: BlockPos, dir: Direction) {
        let seq = self.prediction.start_predicting();
        self.commands.trigger(FinishMiningBlockEvent {
            entity: self.entity,
            position: pos,
        });
        self.send(ServerboundPlayerAction {
            action,
            pos,
            direction: dir,
            seq,
        });
    }
}

/// What `startDestroyBlock` did.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Started {
    /// Not allowed here (adventure/spectator mode): nothing was sent.
    Refused,
    /// Breaking (or already breaking this block).
    Breaking,
    /// Broken right away (creative, or a block that breaks instantly).
    Broken,
}

/// `MultiPlayerGameMode.startDestroyBlock`.
fn start_destroy_block(
    key: &mut AttackKey,
    cx: &mut Ctx,
    pos: BlockPos,
    dir: Direction,
) -> Started {
    if check_is_interaction_restricted(cx.world, pos, &cx.game_mode, cx.inventory) {
        return Started::Refused;
    }
    if cx.creative {
        cx.predict_break(Action::StartDestroyBlock, pos, dir);
        key.destroy_delay = 5;
        return Started::Broken;
    }
    if key.destroying && key.pos == pos && same_item(&key.item, cx.inventory.held_item()) {
        return Started::Breaking;
    }
    if key.destroying {
        cx.send(ServerboundPlayerAction {
            action: Action::AbortDestroyBlock,
            pos: key.pos,
            direction: dir,
            seq: 0,
        });
    }
    let state = cx.state(pos);
    let seq = cx.prediction.start_predicting();
    let broken = !state.is_air() && cx.progress_of(state) >= 1.0;
    if broken {
        cx.commands.trigger(FinishMiningBlockEvent {
            entity: cx.entity,
            position: pos,
        });
        key.destroying = false;
    } else {
        key.destroying = true;
        key.pos = pos;
        key.item = cx.inventory.held_item().clone();
        key.progress = 0.0;
        key.ticks = 0.0;
    }
    cx.send(ServerboundPlayerAction {
        action: Action::StartDestroyBlock,
        pos,
        direction: dir,
        seq,
    });
    if broken {
        Started::Broken
    } else {
        Started::Breaking
    }
}

/// `MultiPlayerGameMode.stopDestroyBlock`.
fn stop_destroy_block(
    key: &mut AttackKey,
    cx: &mut Ctx,
    ticks_since_attack: &mut TicksSinceLastAttack,
) {
    if key.destroying {
        cx.send(ServerboundPlayerAction {
            action: Action::AbortDestroyBlock,
            pos: key.pos,
            direction: Direction::Down,
            seq: 0,
        });
        key.destroying = false;
        key.progress = 0.0;
        **ticks_since_attack = 0;
    }
}

/// `MultiPlayerGameMode.continueDestroyBlock`.
fn continue_destroy_block(
    key: &mut AttackKey,
    cx: &mut Ctx,
    pos: BlockPos,
    dir: Direction,
) -> bool {
    if key.destroy_delay > 0 {
        key.destroy_delay -= 1;
        return true;
    }
    if cx.creative {
        key.destroy_delay = 5;
        cx.predict_break(Action::StartDestroyBlock, pos, dir);
        return true;
    }
    if key.destroying && key.pos == pos && same_item(&key.item, cx.inventory.held_item()) {
        let state = cx.state(pos);
        if state.is_air() {
            key.destroying = false;
            return false;
        }
        key.progress += cx.progress_of(state);
        key.ticks += 1.0;
        if key.progress >= 1.0 {
            key.destroying = false;
            cx.predict_break(Action::StopDestroyBlock, pos, dir);
            key.progress = 0.0;
            key.ticks = 0.0;
            key.destroy_delay = 5;
        }
        true
    } else {
        start_destroy_block(key, cx, pos, dir) != Started::Refused
    }
}

/// `Minecraft.startAttack`. Returns whether a block broke at once.
fn start_attack(
    key: &mut AttackKey,
    cx: &mut Ctx,
    hit: &HitResult,
    ticks_since_attack: &mut TicksSinceLastAttack,
) -> bool {
    if key.miss_time > 0 {
        return false;
    }
    let mut broke = false;
    match hit {
        HitResult::Entity(e) => {
            // the attack packet, then the swing (Azalea sends both this tick)
            cx.commands
                .entity(cx.entity)
                .insert(AttackQueued { target: e.entity });
            return false;
        }
        HitResult::Block(b) if !b.miss && !cx.state(b.block_pos).is_air() => {
            broke = start_destroy_block(key, cx, b.block_pos, b.direction) == Started::Broken;
        }
        _ => {
            if !cx.creative {
                key.miss_time = 10;
            }
            **ticks_since_attack = 0;
        }
    }
    if cx.game_mode != GameMode::Spectator {
        cx.swing();
    }
    broke
}

#[allow(clippy::type_complexity)]
fn attack_key_tick(
    mut commands: Commands,
    mut query: Query<(
        Entity,
        &mut AttackKey,
        &HitResultComponent,
        &WorldHolder,
        &LocalGameMode,
        &PlayerAbilities,
        &Inventory,
        &mut BlockStatePredictionHandler,
        &FluidOnEyes,
        &Physics,
        &Attributes,
        &ActiveEffects,
        &mut TicksSinceLastAttack,
        Option<&AbstractLivingUsingItem>,
    )>,
) {
    for (
        entity,
        mut key,
        hit,
        world_holder,
        game_mode,
        abilities,
        inventory,
        mut prediction,
        fluid_on_eyes,
        physics,
        attributes,
        effects,
        mut ticks_since_attack,
        using,
    ) in &mut query
    {
        let world = world_holder.shared.read();
        let mut cx = Ctx {
            entity,
            commands: &mut commands,
            world: &world,
            creative: abilities.instant_break,
            game_mode: game_mode.current,
            inventory,
            prediction: &mut prediction,
            fluid_on_eyes,
            physics,
            attributes,
            effects,
        };
        let key = &mut *key;
        let presses = std::mem::take(&mut key.presses);
        let using_item = using.is_some_and(|u| **u);
        let hit: &HitResult = hit;
        // handleKeybinds: clicks while using an item are thrown away
        let mut broke = false;
        if !using_item {
            for _ in 0..presses {
                broke |= start_attack(key, &mut cx, hit, &mut ticks_since_attack);
            }
        }
        // continueAttack
        let held = key.held && !broke;
        if !held {
            key.miss_time = 0;
        }
        if key.miss_time == 0 && !using_item {
            match hit {
                HitResult::Block(b) if held && !b.miss && !cx.state(b.block_pos).is_air() => {
                    if continue_destroy_block(key, &mut cx, b.block_pos, b.direction) {
                        cx.swing();
                    }
                }
                _ => stop_destroy_block(key, &mut cx, &mut ticks_since_attack),
            }
        }
        if key.miss_time > 0 {
            key.miss_time -= 1;
        }
    }
}

// ---------------------------------------------------------------------------
// Signs
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct SignEntry {
    /// Which block entity this is (it's removed and re-created when the
    /// block changes into another kind of block).
    generation: u64,
    hanging: bool,
    block: Option<BlockKind>,
    front: Vec<FormattedText>,
    back: Vec<FormattedText>,
}

/// An open sign edit screen.
#[derive(Clone, Debug)]
pub struct SignEditor {
    pub pos: BlockPos,
    pub front: bool,
    /// A hanging sign (its lines are narrower).
    pub hanging: bool,
    /// The four lines, as they'll be sent.
    pub lines: [String; 4],
    generation: u64,
}

/// What the client knows that Azalea doesn't keep: the sign block entities
/// (tracked in packet order) and the open edit screen, and the signed chat
/// messages seen since the last acknowledgement.
#[derive(Default, Resource)]
pub struct VanillaState {
    signs: HashMap<BlockPos, SignEntry>,
    next_generation: u64,
    pub editor: Option<SignEditor>,
    /// `LastSeenMessagesTracker` (every message counts as not shown).
    chat_offset: u32,
    last_signature: Option<Box<[u8; 256]>>,
}

fn sign_kind(state: BlockState) -> Option<(BlockKind, bool)> {
    let kind = BlockKind::from(state);
    let name = kind.to_str();
    if name.ends_with("hanging_sign") {
        Some((kind, true))
    } else if name.ends_with("_sign") {
        Some((kind, false))
    } else {
        None
    }
}

impl VanillaState {
    fn new_sign(&mut self, hanging: bool, block: Option<BlockKind>) -> SignEntry {
        self.next_generation += 1;
        SignEntry {
            generation: self.next_generation,
            hanging,
            block,
            front: Vec::new(),
            back: Vec::new(),
        }
    }

    /// A block changed: a sign's block entity goes away when the block isn't
    /// the same sign any more, and a new one appears when a sign is placed.
    fn block_changed(&mut self, pos: BlockPos, state: BlockState) {
        let new = sign_kind(state);
        if let Some(entry) = self.signs.get_mut(&pos) {
            let same = match (entry.block, new) {
                (Some(old), Some((kind, _))) => old == kind,
                // from chunk data: all we know is the block entity's type
                (None, Some((_, hanging))) => hanging == entry.hanging,
                _ => false,
            };
            if same {
                entry.block = new.map(|(k, _)| k);
                return;
            }
            self.signs.remove(&pos);
        }
        if let Some((kind, hanging)) = new {
            let entry = self.new_sign(hanging, Some(kind));
            self.signs.insert(pos, entry);
        }
    }

    fn forget_chunk(&mut self, chunk: ChunkPos) {
        self.signs
            .retain(|p, _| (p.x >> 4, p.z >> 4) != (chunk.x, chunk.z));
    }

    fn close_editor(&mut self, commands: &mut Commands, entity: Entity) {
        if let Some(editor) = self.editor.take() {
            commands.trigger(SendGamePacketEvent::new(
                entity,
                ServerboundSignUpdate {
                    pos: editor.pos,
                    is_front_text: editor.front,
                    lines: editor.lines.map(|l| limit_line(&l)),
                },
            ));
        }
    }
}

/// Read the four lines of one side of a sign from its block entity data.
fn sign_lines(nbt: &simdnbt::owned::Nbt, side: &str) -> Option<Vec<FormattedText>> {
    let mut buf = Vec::new();
    nbt.write_unnamed(&mut buf);
    let borrowed = simdnbt::borrow::read_unnamed(&mut std::io::Cursor::new(&buf[..])).ok()?;
    let simdnbt::borrow::Nbt::Some(base) = borrowed else {
        return None;
    };
    let root = base.as_compound();
    let messages = root.compound(side)?.list("messages")?;
    let mut out = Vec::new();
    if let Some(strings) = messages.strings() {
        out.extend(strings.iter().map(|s| FormattedText::from(*s)));
    } else if let Some(compounds) = messages.compounds() {
        for c in compounds {
            out.push(FormattedText::from_nbt_compound(c)?);
        }
    } else if let Some(lists) = messages.lists() {
        for l in lists {
            out.push(FormattedText::from_nbt_list(l)?);
        }
    } else if !messages.empty() {
        return None;
    }
    Some(out)
}

fn resolve_lines(lines: &[FormattedText], lang: &PackTranslations) -> [String; 4] {
    std::array::from_fn(|i| {
        lines
            .get(i)
            .map(|l| plain_string(l, lang))
            .unwrap_or_default()
    })
}

/// `ServerboundSignUpdatePacket` writes each line with a 384-character
/// limit (counted in UTF-16 units).
fn limit_line(s: &str) -> String {
    let mut units = 0;
    let mut out = String::new();
    for c in s.chars() {
        units += c.len_utf16();
        if units > 384 {
            break;
        }
        out.push(c);
    }
    out
}

/// Width of text in Minecraft's default font (GUI pixels, each glyph plus
/// its 1-pixel gap), close enough to limit sign lines like the game does.
pub fn mc_text_width(text: &str) -> f32 {
    text.chars()
        .map(|c| match c {
            '!' | '\'' | ',' | '.' | ':' | ';' | '|' | 'i' => 2.0,
            '`' | 'l' => 3.0,
            ' ' | '"' | '(' | ')' | '*' | 'I' | '[' | ']' | 't' | '{' | '}' => 4.0,
            '<' | '>' | 'f' | 'k' => 5.0,
            '@' | '~' => 7.0,
            c if c.is_ascii() => 6.0,
            _ => 8.0,
        })
        .sum()
}

/// What typing a line on a sign gives: only characters the game lets you
/// type (`isAllowedChatCharacter`), and no more than fits on the sign.
pub fn typed_sign_line(text: &str, hanging: bool) -> String {
    let max = if hanging { 60.0 } else { 90.0 };
    let mut out = String::new();
    for c in text.chars() {
        if c == '\u{a7}' || c < ' ' || c == '\u{7f}' {
            continue;
        }
        out.push(c);
        if mc_text_width(&out) > max {
            out.pop();
            break;
        }
    }
    out
}

/// Close the sign edit screen like pressing "Done" (optionally with lines
/// typed by a person or a script). Returns `false` if no sign editor is open.
pub fn finish_sign(client: &azalea::Client, lines: Option<[String; 4]>) -> bool {
    let editor = {
        let mut ecs = client.ecs.write();
        let Some(mut state) = ecs.get_resource_mut::<VanillaState>() else {
            return false;
        };
        let Some(mut editor) = state.editor.take() else {
            return false;
        };
        if let Some(lines) = lines {
            // lines that weren't changed stay exactly as the sign had them
            let hanging = editor.hanging;
            editor.lines = std::array::from_fn(|i| {
                if lines[i] == editor.lines[i] {
                    lines[i].clone()
                } else {
                    typed_sign_line(&lines[i], hanging)
                }
            });
        }
        editor
    };
    client.write_packet(ServerboundSignUpdate {
        pos: editor.pos,
        is_front_text: editor.front,
        lines: editor.lines.map(|l| limit_line(&l)),
    });
    true
}

/// Change the text in the open sign editor (without closing it).
pub fn set_sign_lines(client: &azalea::Client, lines: [String; 4]) -> bool {
    let mut ecs = client.ecs.write();
    let Some(mut state) = ecs.get_resource_mut::<VanillaState>() else {
        return false;
    };
    match state.editor.as_mut() {
        Some(editor) => {
            let hanging = editor.hanging;
            editor.lines = std::array::from_fn(|i| {
                if lines[i] == editor.lines[i] {
                    lines[i].clone()
                } else {
                    typed_sign_line(&lines[i], hanging)
                }
            });
            true
        }
        None => false,
    }
}

pub fn sign_editor(client: &azalea::Client) -> Option<SignEditor> {
    let ecs = client.ecs.read();
    ecs.get_resource::<VanillaState>()
        .and_then(|s| s.editor.clone())
}

/// The edit screen closes by itself when the sign is gone or the player is
/// too far away (`AbstractSignEditScreen.tick`).
#[allow(clippy::type_complexity)]
fn sign_editor_tick(
    mut commands: Commands,
    mut state: ResMut<VanillaState>,
    query: Query<(Entity, &Position, &EntityDimensions, &Attributes), With<LocalEntity>>,
) {
    let Some(editor) = &state.editor else {
        return;
    };
    let Ok((entity, pos, dims, attributes)) = query.single() else {
        return;
    };
    let removed = state
        .signs
        .get(&editor.pos)
        .is_none_or(|e| e.generation != editor.generation);
    // Player.isWithinBlockInteractionRange(pos, 4.0): eyes to the block's box
    let eye = [pos.x, pos.y + dims.eye_height as f64, pos.z];
    let p = editor.pos;
    let axis = |v: f64, lo: i32| (lo as f64 - v).max(0.0).max(v - (lo as f64 + 1.0));
    let dist_sq = axis(eye[0], p.x).powi(2) + axis(eye[1], p.y).powi(2) + axis(eye[2], p.z).powi(2);
    let range = attributes.block_interaction_range.calculate() + 4.0;
    if removed || dist_sq >= range * range {
        state.close_editor(&mut commands, entity);
    }
}

// ---------------------------------------------------------------------------
// Anvils
// ---------------------------------------------------------------------------

/// What the anvil screen knows: the last item seen in its first slot and
/// the name last sent (`AnvilMenu.itemName`).
#[derive(Clone, Component, Default)]
pub struct AnvilScreen {
    container: i32,
    last_first: ItemStack,
    item_name: Option<String>,
}

/// `StringUtil.filterText` and `AnvilMenu.validateName`.
fn validate_name(name: &str) -> Option<String> {
    let s: String = name
        .chars()
        .filter(|&c| c != '\u{a7}' && c >= ' ' && c != '\u{7f}')
        .collect();
    (s.encode_utf16().count() <= 50).then_some(s)
}

/// The name vanilla puts in the anvil's text box for an item
/// (`getHoverName().getString()`), and whether it has a custom name.
fn hover_name(item: &ItemStack, lang: &PackTranslations) -> (String, bool) {
    use azalea::inventory::components::{CustomName, ItemName};
    if let Some(name) = item.get_component::<CustomName>() {
        return (plain_string(&name.name, lang), true);
    }
    if let Some(name) = item.get_component::<ItemName>() {
        return (plain_string(&name.name, lang), false);
    }
    let id = item.kind().to_str();
    let id = id.strip_prefix("minecraft:").unwrap_or(id);
    for key in [
        format!("block.minecraft.{id}"),
        format!("item.minecraft.{id}"),
    ] {
        if let Some(name) = lang.get(&key) {
            return (name, false);
        }
    }
    (format!("item.minecraft.{id}"), false)
}

/// `AnvilScreen.onNameChanged`: what to send for the text in the box
/// (`None`: nothing, there's no item or the name is too long).
fn anvil_name_for(text: &str, item: &ItemStack, lang: &PackTranslations) -> Option<String> {
    if item.is_empty() {
        return None;
    }
    let (hover, custom) = hover_name(item, lang);
    let s = if !custom && text == hover { "" } else { text };
    validate_name(s)
}

#[allow(clippy::type_complexity)]
fn anvil_tick(
    mut commands: Commands,
    mut query: Query<(Entity, &Inventory, Option<&mut AnvilScreen>), With<LocalEntity>>,
    language: Res<ServerLanguage>,
) {
    for (entity, inventory, screen) in &mut query {
        let is_anvil = matches!(
            inventory.container_menu,
            Some(azalea::inventory::Menu::Anvil { .. })
        );
        if !is_anvil {
            if screen.is_some() {
                commands.entity(entity).remove::<AnvilScreen>();
            }
            continue;
        }
        let first = inventory
            .menu()
            .slot(0)
            .cloned()
            .unwrap_or(ItemStack::Empty);
        let mut current = screen
            .as_deref()
            .filter(|s| s.container == inventory.id)
            .cloned()
            .unwrap_or(AnvilScreen {
                container: inventory.id,
                ..Default::default()
            });
        if first == current.last_first && screen.is_some() {
            continue;
        }
        current.last_first = first.clone();
        // slotChanged: the box gets the item's name, then onNameChanged
        if !first.is_empty() {
            let lang = language.0.lock();
            let (text, _) = hover_name(&first, &lang);
            if let Some(name) = anvil_name_for(&text, &first, &lang)
                && current.item_name.as_deref() != Some(name.as_str())
            {
                current.item_name = Some(name.clone());
                commands.trigger(SendGamePacketEvent::new(
                    entity,
                    ServerboundRenameItem { name },
                ));
            }
        }
        match screen {
            Some(mut s) => *s = current,
            None => {
                commands.entity(entity).insert(current);
            }
        }
    }
}

/// The text the anvil's box shows for the item in its first slot (`None`
/// when no anvil is open or the slot is empty).
pub fn anvil_item_name(client: &azalea::Client) -> Option<String> {
    let ecs = client.ecs.read();
    let lang = ecs
        .get_resource::<ServerLanguage>()
        .map(|l| l.snapshot())
        .unwrap_or_default();
    let inv = ecs.get::<Inventory>(client.entity)?;
    if !matches!(
        inv.container_menu,
        Some(azalea::inventory::Menu::Anvil { .. })
    ) {
        return None;
    }
    let first = inv.menu().slot(0).cloned().unwrap_or(ItemStack::Empty);
    (!first.is_empty()).then(|| hover_name(&first, &lang).0)
}

/// The text in the open anvil's box changed (typed by a person or a
/// script): send the rename like `AnvilScreen.onNameChanged`.
pub fn anvil_set_text(client: &azalea::Client, text: &str) -> anyhow::Result<()> {
    use anyhow::bail;
    let packet = {
        let mut ecs = client.ecs.write();
        let lang = ecs
            .get_resource::<ServerLanguage>()
            .map(|l| l.snapshot())
            .unwrap_or_default();
        let Some(inv) = ecs.get::<Inventory>(client.entity) else {
            bail!("the bot isn't in a world");
        };
        if !matches!(
            inv.container_menu,
            Some(azalea::inventory::Menu::Anvil { .. })
        ) {
            bail!("no anvil is open");
        }
        let first = inv.menu().slot(0).cloned().unwrap_or(ItemStack::Empty);
        let id = inv.id;
        match anvil_name_for(text, &first, &lang) {
            // no item, or too long: vanilla sends nothing
            None => None,
            Some(name) => {
                let mut e = ecs.entity_mut(client.entity);
                match e.get_mut::<AnvilScreen>() {
                    Some(mut s) if s.container == id => {
                        if s.item_name.as_deref() == Some(name.as_str()) {
                            None
                        } else {
                            s.item_name = Some(name.clone());
                            Some(name)
                        }
                    }
                    _ => Some(name),
                }
            }
        }
    };
    if let Some(name) = packet {
        client.write_packet(ServerboundRenameItem { name });
    }
    Ok(())
}

/// Type a name into the open anvil like a person would (select all, then
/// one character at a time); vanilla sends a rename for every change.
pub async fn type_anvil_name(
    client: &azalea::Client,
    name: &str,
    cancel: &crate::cancel::Cancel,
) -> anyhow::Result<()> {
    use anyhow::bail;
    let chars: Vec<char> = name.chars().collect();
    // an empty name: select all and delete
    let steps: Vec<String> = if chars.is_empty() {
        vec![String::new()]
    } else {
        (1..=chars.len())
            .map(|n| chars[..n].iter().collect())
            .collect()
    };
    for step in steps {
        anvil_set_text(client, &step)?;
        // typing speed
        if !cancel.sleep(super::stealth::random_between(70, 160)).await {
            bail!("cancelled");
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Screens (for scripted clicks)
// ---------------------------------------------------------------------------

/// Which screen the player would have open. Vanilla only clicks slots in a
/// screen, opening the inventory doesn't tell the server anything but
/// closing it does, and nothing moves, turns or attacks while a screen is
/// open. Scripts and macros get the same: their first inventory click
/// "opens" the inventory and it's closed (`ContainerClose(0)`) when they're
/// done with it or want to do something else.
#[derive(Resource)]
pub struct Screens {
    /// The container the server opened, when, and how long a person takes
    /// to look at it before the first click.
    container: Option<(i32, std::time::Instant, std::time::Duration)>,
    inventory_open: bool,
    inventory_opened: std::time::Instant,
    inventory_reaction: std::time::Duration,
    last_click: std::time::Instant,
    idle: std::time::Duration,
    /// The 3D view has the inventory open; it closes it itself.
    pub view_has_inventory: bool,
}

impl Default for Screens {
    fn default() -> Self {
        let now = std::time::Instant::now();
        Screens {
            container: None,
            inventory_open: false,
            inventory_opened: now,
            inventory_reaction: std::time::Duration::ZERO,
            last_click: now,
            idle: std::time::Duration::from_millis(900),
            view_has_inventory: false,
        }
    }
}

/// Before a scripted click: how long a person would still need before
/// clicking (seeing a new GUI, or opening the inventory first).
pub fn click_reaction_wait(client: &azalea::Client) -> std::time::Duration {
    use std::time::Duration;
    let mut ecs = client.ecs.write();
    let container = ecs
        .get::<Inventory>(client.entity)
        .map(|i| i.id)
        .unwrap_or(0);
    let Some(mut screens) = ecs.get_resource_mut::<Screens>() else {
        return Duration::ZERO;
    };
    if container != 0 {
        return match screens.container {
            Some((id, at, reaction)) if id == container => reaction.saturating_sub(at.elapsed()),
            _ => Duration::ZERO,
        };
    }
    if screens.view_has_inventory {
        return Duration::ZERO;
    }
    if !screens.inventory_open {
        // press E, then find the slot
        screens.inventory_open = true;
        screens.inventory_opened = std::time::Instant::now();
        screens.inventory_reaction = super::stealth::random_between(220, 480);
        screens.idle = super::stealth::random_between(700, 1600);
    }
    screens
        .inventory_reaction
        .saturating_sub(screens.inventory_opened.elapsed())
}

/// A click in the player's own inventory (container 0) was sent.
pub fn note_inventory_click(client: &azalea::Client) {
    let mut ecs = client.ecs.write();
    if let Some(mut screens) = ecs.get_resource_mut::<Screens>()
        && !screens.view_has_inventory
    {
        if !screens.inventory_open {
            screens.inventory_open = true;
            screens.inventory_opened = std::time::Instant::now();
            screens.idle = super::stealth::random_between(700, 1600);
        }
        screens.last_click = std::time::Instant::now();
    }
}

/// Whether the player would have a screen open (a container, the
/// inventory, or a sign editor).
pub fn screen_open(client: &azalea::Client) -> bool {
    let ecs = client.ecs.read();
    let container = ecs
        .get::<Inventory>(client.entity)
        .is_some_and(|i| i.id != 0);
    let inventory = ecs
        .get_resource::<Screens>()
        .is_some_and(|s| s.inventory_open || s.view_has_inventory);
    let sign = ecs
        .get_resource::<VanillaState>()
        .is_some_and(|s| s.editor.is_some());
    container || inventory || sign
}

/// Close the inventory a script "opened" (sends `ContainerClose(0)`).
pub fn close_inventory_screen(client: &azalea::Client) -> bool {
    let was_open = {
        let mut ecs = client.ecs.write();
        match ecs.get_resource_mut::<Screens>() {
            Some(mut s) if s.inventory_open && !s.view_has_inventory => {
                s.inventory_open = false;
                true
            }
            _ => false,
        }
    };
    if was_open {
        client.write_packet(azalea::protocol::packets::game::ServerboundContainerClose {
            container_id: 0,
        });
    }
    was_open
}

pub fn set_view_inventory(client: &azalea::Client, open: bool) {
    let mut ecs = client.ecs.write();
    if let Some(mut s) = ecs.get_resource_mut::<Screens>() {
        s.view_has_inventory = open;
        if open {
            s.inventory_open = false;
        }
    }
}

/// The inventory a script opened is closed again once it's been idle for a
/// moment (never with an item still on the cursor).
fn inventory_screen_tick(
    mut commands: Commands,
    mut screens: ResMut<Screens>,
    query: Query<(Entity, &Inventory), With<LocalEntity>>,
) {
    if !screens.inventory_open || screens.view_has_inventory {
        return;
    }
    let Ok((entity, inventory)) = query.single() else {
        return;
    };
    if inventory.id != 0 {
        // a container replaced it
        screens.inventory_open = false;
        return;
    }
    if screens.last_click.elapsed() >= screens.idle && inventory.carried.is_empty() {
        screens.inventory_open = false;
        commands.trigger(SendGamePacketEvent::new(
            entity,
            azalea::protocol::packets::game::ServerboundContainerClose { container_id: 0 },
        ));
    }
}

// ---------------------------------------------------------------------------
// Packets
// ---------------------------------------------------------------------------

/// What a packet from the server does to the item held on the cursor:
/// `Some(stack)` replaces it (an empty stack clears it), `None` leaves it.
///
/// Like the vanilla client: `SetCursorItem` sets it, the contents of the open
/// menu come with its cursor item, and a menu that closes or is replaced takes
/// its cursor item with it (every vanilla menu has its own, starting empty).
/// `open_container` is the id of the menu that's open (0: the inventory).
pub(crate) fn cursor_after_packet(
    packet: &ClientboundGamePacket,
    open_container: i32,
) -> Option<ItemStack> {
    match packet {
        ClientboundGamePacket::SetCursorItem(p) => Some(p.contents.clone()),
        ClientboundGamePacket::ContainerSetContent(p) if p.container_id == open_container => {
            Some(p.carried_item.clone())
        }
        ClientboundGamePacket::OpenScreen(_)
        | ClientboundGamePacket::ContainerClose(_)
        | ClientboundGamePacket::Respawn(_)
        | ClientboundGamePacket::Login(_) => Some(ItemStack::Empty),
        _ => None,
    }
}

/// A menu closed (by the server, the view, a script...): nothing stays on the
/// cursor. The server puts the item back or drops it, and says so itself.
fn clear_cursor_on_close(
    event: On<azalea::inventory::ClientsideCloseContainerEvent>,
    mut query: Query<&mut Inventory>,
) {
    if let Ok(mut inventory) = query.get_mut(event.entity)
        && !inventory.carried.is_empty()
    {
        inventory.carried = ItemStack::Empty;
    }
}

fn read_game_packets(
    mut commands: Commands,
    mut events: MessageReader<ReceiveGamePacketEvent>,
    mut state: ResMut<VanillaState>,
    mut screens: ResMut<Screens>,
    language: Res<ServerLanguage>,
    mut inventories: Query<&mut Inventory>,
) {
    for ev in events.read() {
        let entity = ev.entity;
        let state = &mut *state;
        if let Ok(mut inventory) = inventories.get_mut(entity)
            && let Some(cursor) = cursor_after_packet(&ev.packet, inventory.id)
            && inventory.carried != cursor
        {
            inventory.carried = cursor;
        }
        match &*ev.packet {
            ClientboundGamePacket::PlayerChat(p) => {
                // ClientPacketListener.markMessageAsProcessed
                if let Some(sig) = &p.signature
                    && state.last_signature.as_deref() != Some(&sig.bytes)
                {
                    state.last_signature = Some(Box::new(sig.bytes));
                    state.chat_offset += 1;
                    if state.chat_offset > 64 {
                        commands.trigger(SendGamePacketEvent::new(
                            entity,
                            ServerboundChatAck {
                                messages: state.chat_offset,
                            },
                        ));
                        state.chat_offset = 0;
                    }
                }
            }
            ClientboundGamePacket::StartConfiguration(_) => {
                state.close_editor(&mut commands, entity);
                if state.chat_offset > 0 {
                    commands.trigger(SendGamePacketEvent::new(
                        entity,
                        ServerboundChatAck {
                            messages: state.chat_offset,
                        },
                    ));
                    state.chat_offset = 0;
                }
            }
            ClientboundGamePacket::Login(_) => {
                *state = VanillaState::default();
            }
            ClientboundGamePacket::ResourcePackPop(p) => language.0.lock().remove(p.id),
            ClientboundGamePacket::BlockUpdate(p) => state.block_changed(p.pos, p.block_state),
            ClientboundGamePacket::SectionBlocksUpdate(p) => {
                for s in &p.states {
                    let pos = BlockPos::new(
                        p.section_pos.x * 16 + s.pos.x as i32,
                        p.section_pos.y * 16 + s.pos.y as i32,
                        p.section_pos.z * 16 + s.pos.z as i32,
                    );
                    state.block_changed(pos, s.state);
                }
            }
            ClientboundGamePacket::LevelChunkWithLight(p) => {
                state.forget_chunk(ChunkPos::new(p.x, p.z));
                for be in &p.chunk_data.block_entities {
                    let hanging = match be.kind {
                        BlockEntityKind::Sign => false,
                        BlockEntityKind::HangingSign => true,
                        _ => continue,
                    };
                    let pos = BlockPos::new(
                        p.x * 16 + (be.packed_xz >> 4) as i32,
                        be.y as i16 as i32,
                        p.z * 16 + (be.packed_xz & 15) as i32,
                    );
                    let mut entry = state.new_sign(hanging, None);
                    entry.front = sign_lines(&be.data, "front_text").unwrap_or_default();
                    entry.back = sign_lines(&be.data, "back_text").unwrap_or_default();
                    state.signs.insert(pos, entry);
                }
            }
            ClientboundGamePacket::ForgetLevelChunk(p) => state.forget_chunk(p.pos),
            ClientboundGamePacket::BlockEntityData(p) => {
                let hanging = match p.block_entity_type {
                    BlockEntityKind::Sign => false,
                    BlockEntityKind::HangingSign => true,
                    _ => continue,
                };
                // only updates a block entity of that type that's there
                if let Some(entry) = state.signs.get_mut(&p.pos)
                    && entry.hanging == hanging
                {
                    if let Some(front) = sign_lines(&p.tag, "front_text") {
                        entry.front = front;
                    }
                    if let Some(back) = sign_lines(&p.tag, "back_text") {
                        entry.back = back;
                    }
                }
            }
            ClientboundGamePacket::OpenSignEditor(p) => {
                // an edit screen that was open closes first
                state.close_editor(&mut commands, entity);
                match state.signs.get(&p.pos) {
                    Some(entry) => {
                        let side = if p.is_front_text {
                            &entry.front
                        } else {
                            &entry.back
                        };
                        let lines = resolve_lines(side, &language.0.lock());
                        state.editor = Some(SignEditor {
                            pos: p.pos,
                            front: p.is_front_text,
                            hanging: entry.hanging,
                            lines,
                            generation: entry.generation,
                        });
                    }
                    None => {
                        tracing::debug!("ignoring a sign editor for {:?}: no sign there", p.pos)
                    }
                }
            }
            ClientboundGamePacket::OpenScreen(p) => {
                // another screen replaces the sign editor, which sends its text
                state.close_editor(&mut commands, entity);
                screens.container = Some((
                    p.container_id,
                    std::time::Instant::now(),
                    super::stealth::random_between(300, 700),
                ));
                screens.inventory_open = false;
            }
            ClientboundGamePacket::ContainerClose(_) => {
                state.close_editor(&mut commands, entity);
                screens.container = None;
            }
            ClientboundGamePacket::PlayerCombatKill(_) => {
                state.close_editor(&mut commands, entity);
            }
            ClientboundGamePacket::Respawn(_) => {
                state.close_editor(&mut commands, entity);
                // a new level: no block entities yet
                state.signs.clear();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strafing_matches_vanilla() {
        let attributes = Attributes::new(azalea::registry::builtin::EntityKind::Player);
        // pressing A: vanilla's move vector x is +1 (left)
        let v = modify_input(Vec2::new(1.0, 0.0), false, false, &attributes);
        assert!((v.x - 0.98).abs() < 1e-6 && v.y == 0.0, "{v:?}");
        // diagonal: normalized, then stretched to the square (length 1)
        let d = Vec2::new(1.0, 1.0).normalized();
        let v = modify_input(d, false, false, &attributes);
        assert!((v.length() - 1.0).abs() < 1e-4, "{v:?}");
        // using an item: 20% before the square correction
        let v = modify_input(d, true, false, &attributes);
        assert!(
            (v.length() - 0.98 * 0.2 * 2f32.sqrt()).abs() < 1e-4,
            "{v:?}"
        );
    }

    /// The cursor bug: an item picked up in a screen stayed on the cursor
    /// after the server took it back, the screen closed or another opened.
    #[test]
    fn cursor_item_follows_the_server() {
        use azalea::protocol::packets::game::{
            ClientboundContainerClose, ClientboundContainerSetContent, ClientboundOpenScreen,
            ClientboundSetCursorItem,
        };
        use azalea::registry::builtin::{ItemKind, MenuKind};

        let diamond = ItemStack::new(ItemKind::Diamond, 3);
        let mut inventory = Inventory {
            id: 7,
            carried: diamond.clone(),
            ..Default::default()
        };
        let apply = |inventory: &mut Inventory, packet: ClientboundGamePacket| {
            if let Some(cursor) = cursor_after_packet(&packet, inventory.id) {
                inventory.carried = cursor;
            }
        };

        // the server cancels the click (menu GUIs): the cursor is emptied
        apply(
            &mut inventory,
            ClientboundGamePacket::SetCursorItem(ClientboundSetCursorItem {
                contents: ItemStack::Empty,
            }),
        );
        assert!(inventory.carried.is_empty(), "SetCursorItem must be applied");

        // ...and it can put something on the cursor too
        apply(
            &mut inventory,
            ClientboundGamePacket::SetCursorItem(ClientboundSetCursorItem {
                contents: diamond.clone(),
            }),
        );
        assert_eq!(inventory.carried, diamond, "normal selection keeps working");

        // the open menu's contents carry its cursor item; another menu's don't
        let content = |container_id: i32| {
            ClientboundGamePacket::ContainerSetContent(ClientboundContainerSetContent {
                container_id,
                state_id: 1,
                items: Vec::new(),
                carried_item: ItemStack::Empty,
            })
        };
        apply(&mut inventory, content(3));
        assert_eq!(inventory.carried, diamond, "contents of a menu that isn't open");
        apply(&mut inventory, content(7));
        assert!(inventory.carried.is_empty(), "contents of the open menu");

        // closing the menu or opening another one empties the cursor
        inventory.carried = diamond.clone();
        apply(
            &mut inventory,
            ClientboundGamePacket::ContainerClose(ClientboundContainerClose { container_id: 7 }),
        );
        assert!(inventory.carried.is_empty(), "the menu closed");
        inventory.carried = diamond.clone();
        apply(
            &mut inventory,
            ClientboundGamePacket::OpenScreen(ClientboundOpenScreen {
                container_id: 8,
                menu_type: MenuKind::Generic9x3,
                title: FormattedText::from("Menu"),
            }),
        );
        assert!(inventory.carried.is_empty(), "another menu opened");

        // unrelated packets leave it alone
        inventory.carried = diamond.clone();
        assert!(
            cursor_after_packet(
                &ClientboundGamePacket::ContainerClose(ClientboundContainerClose {
                    container_id: 0
                }),
                0
            )
            .is_some()
        );
        apply(
            &mut inventory,
            ClientboundGamePacket::SetHeldSlot(
                azalea::protocol::packets::game::ClientboundSetHeldSlot { slot: 2 },
            ),
        );
        assert_eq!(inventory.carried, diamond);
    }

    /// The same for a menu closed from this side (Esc, a script, the view).
    #[test]
    fn cursor_item_is_cleared_when_a_menu_closes() {
        use azalea::registry::builtin::ItemKind;

        let mut world = World::new();
        world.add_observer(clear_cursor_on_close);
        let entity = world
            .spawn(Inventory {
                id: 4,
                carried: ItemStack::new(ItemKind::Stone, 1),
                ..Default::default()
            })
            .id();
        world.trigger(azalea::inventory::ClientsideCloseContainerEvent { entity });
        world.flush();
        assert!(world.get::<Inventory>(entity).unwrap().carried.is_empty());
    }

    #[test]
    fn anvil_names_like_vanilla() {
        assert_eq!(validate_name("a§b\u{7}c").as_deref(), Some("abc"));
        assert_eq!(validate_name(&"x".repeat(50)).map(|s| s.len()), Some(50));
        assert_eq!(validate_name(&"x".repeat(51)), None);
    }

    #[test]
    fn sign_lines_are_limited() {
        assert_eq!(limit_line(&"a".repeat(400)).len(), 384);
        assert_eq!(limit_line("hi"), "hi");
    }
}
