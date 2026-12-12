//! Reading the bot's state out of Azalea's ECS into plain [`WorldView`] data.

use azalea::{
    Client,
    core::entity_id::MinecraftEntityId,
    entity::{
        Crouching, Dead, EntityKindComponent, EntityUuid, LocalEntity, LookDirection, Physics,
        Position, inventory::Inventory, metadata::Health,
    },
    local_player::{Experience, Hunger, LocalGameMode, TabList},
    pathfinder::PathfinderClientExt,
    world::WorldName,
};
use azalea_inventory::{
    ItemStack,
    components::{CustomName, Damage, Enchantments, ItemName, Lore, MaxDamage},
};

use super::state::{ContainerView, EntityView, ItemView, PlayerView, WorldView};
use crate::chat::{self, StyledText};

/// Maximum number of nearby entities kept in a snapshot.
const MAX_ENTITIES: usize = 80;
/// Entities further away than this aren't included.
const ENTITY_RADIUS: f64 = 96.0;

/// Convert an item stack to a view. Returns `None` for empty slots.
pub fn item_view(slot: usize, stack: &ItemStack) -> Option<ItemView> {
    let data = stack.as_present()?;
    let id = data.kind.to_str().to_owned();
    let custom = stack.get_component::<CustomName>();
    let name = match &custom {
        Some(c) => chat::from_formatted(&c.name),
        None => match stack.get_component::<ItemName>() {
            Some(n) => chat::from_formatted(&n.name),
            None => StyledText::plain(crate::util::pretty_id(&id), chat::WHITE),
        },
    };
    // A translation key that couldn't be resolved shows up as the raw key.
    let name = if name.to_plain().starts_with("item.minecraft.")
        || name.to_plain().starts_with("block.minecraft.")
    {
        StyledText::plain(crate::util::pretty_id(&id), chat::WHITE)
    } else {
        name
    };
    let lore = stack
        .get_component::<Lore>()
        .map(|l| l.lines.iter().map(chat::from_formatted).collect())
        .unwrap_or_default();
    let damage = match (
        stack.get_component::<Damage>(),
        stack.get_component::<MaxDamage>(),
    ) {
        (Some(d), Some(m)) if m.amount > 0 => Some((d.amount, m.amount)),
        _ => None,
    };
    let enchanted = stack
        .get_component::<Enchantments>()
        .map(|e| !e.levels.is_empty())
        .unwrap_or(false);
    Some(ItemView {
        slot,
        id,
        name,
        count: data.count,
        lore,
        custom_name: custom.is_some(),
        damage,
        enchanted,
    })
}

fn slots_view(slots: &[ItemStack]) -> Vec<Option<ItemView>> {
    slots
        .iter()
        .enumerate()
        .map(|(i, s)| item_view(i, s))
        .collect()
}

/// How many columns to draw a container with.
fn columns_for(kind: &str, container_slots: usize) -> usize {
    match kind {
        k if k.starts_with("minecraft:generic_9x") => 9,
        "minecraft:generic_3x3" | "minecraft:crafter_3x3" => 3,
        "minecraft:hopper" => 5,
        "minecraft:shulker_box" => 9,
        _ if container_slots <= 9 => container_slots.max(1),
        _ => 9,
    }
}

/// Take a snapshot. `container_kind` is the menu type from the last
/// OpenScreen packet (Azalea doesn't keep it), and `with_entities` controls
/// whether the (more expensive) nearby entity scan runs.
pub fn take(
    client: &Client,
    container_kind: &str,
    with_entities: bool,
    previous: &WorldView,
) -> WorldView {
    let pathfinding = !client.is_goto_target_reached();
    let mut view = WorldView {
        pathfinding,
        ..Default::default()
    };
    let me = client.entity;

    let my_pos;
    let world_name;
    {
        let ecs = client.ecs.read();
        let Ok(_) = ecs.get_entity(me) else {
            return view;
        };
        if let Some(pos) = ecs.get::<Position>(me) {
            view.position = [pos.x, pos.y, pos.z];
        }
        my_pos = ecs.get::<Position>(me).map(|p| **p);
        world_name = ecs.get::<WorldName>(me).cloned();
        view.in_world = world_name.is_some() && ecs.get::<MinecraftEntityId>(me).is_some();
        if let Some(name) = &world_name {
            view.dimension = name.0.to_string();
        }
        if let Some(look) = ecs.get::<LookDirection>(me) {
            view.yaw = look.y_rot();
            view.pitch = look.x_rot();
        }
        if let Some(physics) = ecs.get::<Physics>(me) {
            view.on_ground = physics.on_ground();
        }
        if let Some(h) = ecs.get::<Health>(me) {
            view.health = h.0;
        }
        if let Some(h) = ecs.get::<Hunger>(me) {
            view.food = h.food;
            view.saturation = h.saturation;
        }
        if let Some(xp) = ecs.get::<Experience>(me) {
            view.xp_level = xp.level;
            view.xp_progress = xp.progress;
        }
        if let Some(gm) = ecs.get::<LocalGameMode>(me) {
            view.gamemode = format!("{:?}", gm.current);
        }
        if let Some(c) = ecs.get::<Crouching>(me) {
            view.crouching = **c;
        }
        view.dead = ecs.get::<Dead>(me).is_some();

        if let Some(inv) = ecs.get::<Inventory>(me) {
            view.selected_slot = inv.selected_hotbar_slot;
            view.inventory = slots_view(&inv.inventory_menu.slots());
            view.carried = item_view(usize::MAX, &inv.carried);
            if inv.id != 0
                && let Some(menu) = &inv.container_menu
            {
                let slots = menu.slots();
                let container_slots = menu.contents().len();
                let kind = container_kind.to_owned();
                view.container = Some(ContainerView {
                    window_id: inv.id,
                    columns: columns_for(&kind, container_slots),
                    kind,
                    title: inv
                        .container_menu_title
                        .as_ref()
                        .map(chat::from_formatted)
                        .unwrap_or_default(),
                    slots: slots_view(&slots),
                    container_slots,
                });
            }
        }

        if let Some(tab) = ecs.get::<TabList>(me) {
            let mut players: Vec<PlayerView> = tab
                .values()
                .map(|p| PlayerView {
                    uuid: p.uuid,
                    name: p.profile.name.clone(),
                    display: p.display_name.as_deref().map(chat::from_formatted),
                    latency: p.latency,
                    gamemode: format!("{:?}", p.gamemode),
                })
                .collect();
            players.sort_by_key(|p| p.name.to_lowercase());
            if let Some(uuid) = ecs.get::<EntityUuid>(me) {
                view.ping = players.iter().find(|p| p.uuid == **uuid).map(|p| p.latency);
            }
            view.players = players;
        }
    }

    if with_entities {
        if let (Some(my_pos), Some(world_name)) = (my_pos, world_name) {
            view.entities = scan_entities(client, my_pos, &world_name, &view.players);
        }
    } else {
        view.entities = previous.entities.clone();
    }
    view
}

fn scan_entities(
    client: &Client,
    my_pos: azalea::Vec3,
    world_name: &WorldName,
    players: &[PlayerView],
) -> Vec<EntityView> {
    let mut ecs = client.ecs.write();
    let mut query = ecs.query_filtered::<(
        &MinecraftEntityId,
        &Position,
        &EntityKindComponent,
        &WorldName,
        Option<&EntityUuid>,
        Option<&azalea::entity::metadata::CustomName>,
        Option<&azalea::entity::metadata::Player>,
    ), (
        bevy_ecs_filter::Without<LocalEntity>,
        bevy_ecs_filter::Without<Dead>,
    )>();
    let mut out: Vec<EntityView> = query
        .iter(&ecs)
        .filter(|(_, _, _, w, ..)| *w == world_name)
        .filter_map(|(id, pos, kind, _, uuid, custom_name, player)| {
            let p = **pos;
            let distance = p.distance_to(my_pos);
            if distance > ENTITY_RADIUS {
                return None;
            }
            let kind_str = kind.0.to_str().to_owned();
            let is_player = player.is_some();
            let name = if is_player {
                uuid.and_then(|u| players.iter().find(|pl| pl.uuid == **u))
                    .map(|pl| pl.name.clone())
                    .unwrap_or_else(|| "Player".into())
            } else if let Some(Some(n)) = custom_name.map(|c| c.0.as_ref()) {
                chat::plain(n)
            } else {
                crate::util::pretty_id(&kind_str)
            };
            Some(EntityView {
                id: id.0,
                kind: kind_str,
                name,
                pos: [p.x, p.y, p.z],
                distance,
                is_player,
            })
        })
        .collect();
    out.sort_by(|a, b| a.distance.total_cmp(&b.distance));
    out.truncate(MAX_ENTITIES);
    out
}

// The ECS query filter types live in bevy_ecs, which Azalea re-exports.
mod bevy_ecs_filter {
    pub use azalea::ecs::query::Without;
}
