//! How every block state is drawn: baked quads plus the facts the mesher
//! needs (does it hide its neighbors, which blend layer, fluids).

use std::{collections::HashMap, sync::Arc};

use azalea::{
    block::{
        BlockState, BlockTrait,
        fluid_state::{FluidKind, FluidState},
    },
    physics::collision::BlockWithShape,
};

use super::{
    assets::ResourcePack,
    colors,
    entity_models::EntityModels,
    model::{Baker, Dir, Layer, Quad, TextureSet, select_models},
    sky::SkyTextures,
};

/// Weighted alternatives; one is picked per block position.
pub type Alternatives = Vec<(u32, Arc<Vec<Quad>>)>;

#[derive(Clone, Debug, Default)]
pub struct Fluid {
    pub lava: bool,
    /// Surface height (0..1) when nothing of the same fluid is above.
    pub height: f32,
    pub texture: u32,
    pub color: u32,
}

#[derive(Clone, Debug)]
pub struct BlockInfo {
    /// Model parts that are all drawn; each has alternatives.
    pub parts: Vec<Alternatives>,
    pub layer: Layer,
    /// A full opaque cube: hides the faces of its neighbors.
    pub occludes: bool,
    /// Hides faces it shares with the same block (glass, ice).
    pub self_cull: bool,
    pub ao: bool,
    pub fluid: Option<Fluid>,
    /// The block kind, for same-block checks.
    pub kind: u32,
    /// Nothing to draw.
    pub empty: bool,
}

impl BlockInfo {
    fn air() -> Self {
        Self {
            parts: Vec::new(),
            layer: Layer::Solid,
            occludes: false,
            self_cull: false,
            ao: true,
            fluid: None,
            kind: 0,
            empty: true,
        }
    }
}

/// Render info for every block state, plus the textures they use.
pub struct BlockTable {
    pub infos: Vec<Arc<BlockInfo>>,
    pub textures: TextureSet,
    /// Built from a client jar (false: plain colors).
    pub textured: bool,
    /// The jar it came from (for the UI).
    pub source: String,
    /// Textured player and mob models (empty without a jar).
    pub entities: EntityModels,
    /// Sun, moon, end sky and clouds.
    pub sky: SkyTextures,
}

impl BlockTable {
    pub fn get(&self, state: BlockState) -> &BlockInfo {
        &self.infos[state.id() as usize]
    }

    pub fn get_id(&self, id: u16) -> &BlockInfo {
        self.infos
            .get(id as usize)
            .map(|a| a.as_ref())
            .unwrap_or_else(|| &self.infos[0])
    }

    /// Build from a client jar's models and textures.
    pub fn from_pack(pack: &ResourcePack) -> BlockTable {
        let mut baker = Baker::new(pack);
        let water_tex = baker
            .textures
            .get_or_load(pack, "block/water_still")
            .unwrap_or(0);
        let lava_tex = baker
            .textures
            .get_or_load(pack, "block/lava_still")
            .unwrap_or(0);
        let air = Arc::new(BlockInfo::air());
        let mut infos = Vec::with_capacity(BlockState::MAX_STATE as usize + 1);
        let mut shared: HashMap<String, Arc<BlockInfo>> = HashMap::new();
        for id in 0..=BlockState::MAX_STATE {
            let Ok(state) = BlockState::try_from(id) else {
                infos.push(air.clone());
                continue;
            };
            let block = Box::<dyn BlockTrait>::from(state);
            let name = block.id();
            let props = block.property_map();
            let kind = azalea::registry::builtin::BlockKind::from(state) as u32;
            let fluid = fluid_of(state, name).map(|(lava, height)| Fluid {
                lava,
                height,
                texture: if lava { lava_tex } else { water_tex },
                color: if lava { 0xFFFFFF } else { WATER },
            });
            if is_invisible(name) {
                if fluid.is_none() {
                    infos.push(air.clone());
                } else {
                    let key = format!(
                        "fluid:{:?}",
                        fluid.as_ref().map(|f| (f.lava, (f.height * 100.0) as i32))
                    );
                    let info = shared
                        .entry(key)
                        .or_insert_with(|| {
                            Arc::new(BlockInfo {
                                fluid: fluid.clone(),
                                layer: if fluid.as_ref().is_some_and(|f| f.lava) {
                                    Layer::Solid
                                } else {
                                    Layer::Translucent
                                },
                                kind,
                                empty: false,
                                ..BlockInfo::air()
                            })
                        })
                        .clone();
                    infos.push(info);
                }
                continue;
            }
            let tint = tint_for(name, &props);
            let mut parts: Vec<Alternatives> = Vec::new();
            let mut ao = true;
            let mut first_model = None;
            if let Some(bs) = pack.blockstates.get(name) {
                for group in select_models(bs, &props) {
                    let mut alts: Alternatives = Vec::new();
                    for r in &group {
                        first_model.get_or_insert_with(|| r.model.clone());
                        ao &= baker.ambient_occlusion(&r.model);
                        let quads = baker.bake(r, tint);
                        if !quads.is_empty() {
                            alts.push((r.weight, quads));
                        }
                    }
                    if !alts.is_empty() {
                        parts.push(alts);
                    }
                }
            }
            if parts.is_empty()
                && super::chest::is_chest(name)
                && let Some(quads) = super::chest::chest_quads(
                    pack,
                    &mut baker.textures,
                    name,
                    props.get("facing").copied().unwrap_or("south"),
                    props.get("type").copied().unwrap_or("single"),
                )
            {
                parts.push(vec![(1, Arc::new(quads))]);
            }
            if parts.is_empty() {
                // drawn by code in vanilla (signs, beds, heads...):
                // use the outline shape with the particle texture
                let tex = first_model
                    .as_deref()
                    .and_then(|m| baker.particle(m))
                    .unwrap_or(0);
                let color = if tex == 0 {
                    colors::block_colors(name).map(|c| c.1).unwrap_or(0xA0A0A0)
                } else {
                    0xFFFFFF
                };
                let quads = shape_quads(state, tex, color, color);
                if !quads.is_empty() {
                    parts.push(vec![(1, Arc::new(quads))]);
                }
            }
            let layer = parts
                .iter()
                .flat_map(|alts| alts.iter())
                .flat_map(|(_, q)| q.iter())
                .map(|q| baker.textures.kind[q.tex as usize])
                .max()
                .unwrap_or(Layer::Solid);
            let layer = layer_override(name).unwrap_or(layer);
            let occludes = layer == Layer::Solid
                && parts.len() == 1
                && parts[0].iter().all(|(_, q)| is_full_cube(q))
                && !parts.is_empty();
            infos.push(Arc::new(BlockInfo {
                empty: parts.is_empty() && fluid.is_none(),
                parts,
                layer,
                occludes,
                self_cull: self_culls(name),
                ao,
                fluid,
                kind,
            }));
        }
        let mut textures = baker.textures;
        let entities = EntityModels::build(pack, &mut textures);
        BlockTable {
            infos,
            textures,
            textured: true,
            source: format!("{} ({})", pack.source.display(), pack.version),
            entities,
            sky: SkyTextures::from_pack(pack),
        }
    }

    /// Plain colored blocks from their shapes, when no textures are
    /// available.
    pub fn colors_only() -> BlockTable {
        let air = Arc::new(BlockInfo::air());
        let mut infos = Vec::with_capacity(BlockState::MAX_STATE as usize + 1);
        for id in 0..=BlockState::MAX_STATE {
            let Ok(state) = BlockState::try_from(id) else {
                infos.push(air.clone());
                continue;
            };
            let block = Box::<dyn BlockTrait>::from(state);
            let name = block.id();
            let kind = azalea::registry::builtin::BlockKind::from(state) as u32;
            let fluid = fluid_of(state, name).map(|(lava, height)| Fluid {
                lava,
                height,
                texture: 0,
                color: if lava { 0xD4600E } else { 0x3A6BD6 },
            });
            if is_invisible(name) && fluid.is_none() {
                infos.push(air.clone());
                continue;
            }
            let (top, side) = colors::block_colors(name)
                .unwrap_or_else(|| (colors::name_color(name), colors::name_color(name)));
            let quads = if is_invisible(name) {
                Vec::new()
            } else {
                shape_quads(state, 0, top, side)
            };
            let translucent = layer_override(name) == Some(Layer::Translucent)
                || name.contains("glass")
                || name == "ice"
                || name == "slime_block"
                || name == "honey_block";
            let layer = if translucent {
                Layer::Translucent
            } else {
                Layer::Solid
            };
            let occludes = !translucent && state.is_collision_shape_full() && quads.len() == 6;
            let parts = if quads.is_empty() {
                Vec::new()
            } else {
                vec![vec![(1, Arc::new(quads))]]
            };
            infos.push(Arc::new(BlockInfo {
                empty: parts.is_empty() && fluid.is_none(),
                parts,
                layer: if fluid.as_ref().is_some_and(|f| !f.lava)
                    && layer == Layer::Solid
                    && is_invisible(name)
                {
                    Layer::Translucent
                } else {
                    layer
                },
                occludes,
                self_cull: self_culls(name),
                ao: true,
                fluid,
                kind,
            }));
        }
        BlockTable {
            infos,
            textures: TextureSet::default(),
            textured: false,
            source: "plain colors".into(),
            entities: EntityModels::default(),
            sky: SkyTextures::procedural(),
        }
    }
}

const WATER: u32 = 0x3F76E4;
const GRASS: u32 = 0x91BD59;
const FOLIAGE: u32 = 0x77AB2F;

/// Blocks with no geometry of their own.
fn is_invisible(name: &str) -> bool {
    matches!(
        name,
        "air"
            | "cave_air"
            | "void_air"
            | "barrier"
            | "light"
            | "structure_void"
            | "water"
            | "lava"
            | "bubble_column"
            | "moving_piston"
    )
}

/// (is lava, surface height) for blocks that contain a fluid.
fn fluid_of(state: BlockState, name: &str) -> Option<(bool, f32)> {
    let f = FluidState::from(state);
    let lava = match f.kind {
        FluidKind::Water => false,
        FluidKind::Lava => true,
        FluidKind::Empty => {
            // underwater plants are always in water
            if matches!(name, "seagrass" | "tall_seagrass" | "kelp" | "kelp_plant") {
                return Some((false, 8.0 / 9.0));
            }
            return None;
        }
    };
    let height = if f.amount == 0 {
        8.0 / 9.0
    } else {
        (f.amount.min(8) as f32) / 9.0
    };
    Some((lava, height))
}

fn self_culls(name: &str) -> bool {
    (name.contains("glass") && !name.contains("pane"))
        || matches!(name, "ice" | "slime_block" | "honey_block")
}

fn layer_override(name: &str) -> Option<Layer> {
    match name {
        "ice" | "frosted_ice" | "slime_block" | "honey_block" => Some(Layer::Translucent),
        _ if name.ends_with("stained_glass") || name.ends_with("stained_glass_pane") => {
            Some(Layer::Translucent)
        }
        _ => None,
    }
}

fn is_full_cube(quads: &[Quad]) -> bool {
    Dir::ALL.iter().all(|&d| {
        quads
            .iter()
            .any(|q| q.cull == Some(d) && q.face == d && q.covers_full_face())
    })
}

/// The tint for faces with a tint index.
fn tint_for(name: &str, props: &HashMap<&'static str, &'static str>) -> u32 {
    match name {
        "grass_block" | "short_grass" | "tall_grass" | "fern" | "large_fern" | "potted_fern"
        | "sugar_cane" | "bush" => GRASS,
        "birch_leaves" => 0x80A755,
        "spruce_leaves" => 0x619961,
        "lily_pad" => 0x208030,
        "water_cauldron" => WATER,
        "attached_melon_stem" | "attached_pumpkin_stem" => 0xE0C71C,
        "melon_stem" | "pumpkin_stem" => {
            let age: u32 = props.get("age").and_then(|a| a.parse().ok()).unwrap_or(0);
            ((age * 32) << 16) | ((255 - age * 8) << 8) | (age * 4)
        }
        "redstone_wire" => {
            let power: f32 = props
                .get("power")
                .and_then(|p| p.parse().ok())
                .unwrap_or(0.0);
            let f = power / 15.0;
            let r = f * 0.6 + if f > 0.0 { 0.4 } else { 0.3 };
            let g = (f * f * 0.7 - 0.5).clamp(0.0, 1.0);
            let b = (f * f * 0.6 - 0.7).clamp(0.0, 1.0);
            ((r * 255.0) as u32) << 16 | ((g * 255.0) as u32) << 8 | (b * 255.0) as u32
        }
        _ if name.ends_with("_leaves") || name == "vine" => FOLIAGE,
        _ => 0xFFFFFF,
    }
}

/// Quads for the boxes of a block's outline shape.
fn shape_quads(state: BlockState, tex: u32, top: u32, side: u32) -> Vec<Quad> {
    let shape = state.outline_shape();
    let mut out = Vec::new();
    for b in shape.to_aabbs() {
        let from = [b.min.x as f32, b.min.y as f32, b.min.z as f32];
        let to = [b.max.x as f32, b.max.y as f32, b.max.z as f32];
        out.extend(box_quads(from, to, tex, top, side, true));
    }
    out
}

/// Six quads of an axis-aligned box in block space. Faces on the block
/// boundary get cull directions.
pub fn box_quads(
    from: [f32; 3],
    to: [f32; 3],
    tex: u32,
    top: u32,
    side: u32,
    cull: bool,
) -> Vec<Quad> {
    let (x0, y0, z0) = (from[0], from[1], from[2]);
    let (x1, y1, z1) = (to[0], to[1], to[2]);
    let mut out = Vec::with_capacity(6);
    for dir in Dir::ALL {
        let pos = match dir {
            Dir::Down => [[x0, y0, z1], [x0, y0, z0], [x1, y0, z0], [x1, y0, z1]],
            Dir::Up => [[x0, y1, z0], [x0, y1, z1], [x1, y1, z1], [x1, y1, z0]],
            Dir::North => [[x1, y1, z0], [x1, y0, z0], [x0, y0, z0], [x0, y1, z0]],
            Dir::South => [[x0, y1, z1], [x0, y0, z1], [x1, y0, z1], [x1, y1, z1]],
            Dir::West => [[x0, y1, z0], [x0, y0, z0], [x0, y0, z1], [x0, y1, z1]],
            Dir::East => [[x1, y1, z1], [x1, y0, z1], [x1, y0, z0], [x1, y1, z0]],
        };
        // texture coordinates from the face's position, like vanilla's
        // default UVs
        let uv = pos.map(|p| match dir {
            Dir::Down => [p[0], 1.0 - p[2]],
            Dir::Up => [p[0], p[2]],
            Dir::North => [1.0 - p[0], 1.0 - p[1]],
            Dir::South => [p[0], 1.0 - p[1]],
            Dir::West => [p[2], 1.0 - p[1]],
            Dir::East => [1.0 - p[2], 1.0 - p[1]],
        });
        let on_edge = match dir {
            Dir::Down => y0 <= 1e-4,
            Dir::Up => y1 >= 1.0 - 1e-4,
            Dir::North => z0 <= 1e-4,
            Dir::South => z1 >= 1.0 - 1e-4,
            Dir::West => x0 <= 1e-4,
            Dir::East => x1 >= 1.0 - 1e-4,
        };
        out.push(Quad {
            pos,
            uv,
            tex,
            color: if dir == Dir::Up { top } else { side },
            cull: (cull && on_edge).then_some(dir),
            face: dir,
            shade: true,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(name: &str, props: &[(&str, &str)]) -> BlockState {
        let kind: azalea::registry::builtin::BlockKind = name.parse().unwrap();
        let mut block = Box::<dyn BlockTrait>::from(BlockState::from(kind));
        for (k, v) in props {
            block.set_property(k, v).unwrap();
        }
        block.as_block_state()
    }

    #[test]
    fn colors_only_table() {
        let t = BlockTable::colors_only();
        let stone = t.get(state("stone", &[]));
        assert!(stone.occludes && !stone.empty);
        assert!(t.get(BlockState::AIR).empty);
        let water = t.get(state("water", &[]));
        assert!(water.fluid.is_some() && water.parts.is_empty());
        let slab = t.get(state("oak_slab", &[]));
        assert!(!slab.occludes && !slab.empty);
        let glass = t.get(state("glass", &[]));
        assert!(!glass.occludes && glass.self_cull);
    }

    #[test]
    fn textured_table() {
        let Some(jar) = super::super::assets::tests::test_jar() else {
            return;
        };
        let pack = ResourcePack::load(&jar).unwrap();
        let t = BlockTable::from_pack(&pack);
        let stone = t.get(state("stone", &[]));
        assert!(stone.occludes);
        assert_eq!(stone.parts.len(), 1);
        assert_eq!(stone.parts[0].len(), 4, "stone has 4 random variants");
        let leaves = t.get(state("oak_leaves", &[]));
        assert_eq!(leaves.layer, Layer::Cutout);
        assert!(!leaves.occludes);
        let glass = t.get(state("red_stained_glass", &[]));
        assert_eq!(glass.layer, Layer::Translucent);
        let fence = t.get(state("oak_fence", &[("north", "true"), ("east", "true")]));
        assert_eq!(fence.parts.len(), 3, "post + two sides");
        let chest = t.get(state("chest", &[]));
        assert!(!chest.empty, "chests are drawn from their outline shape");
        let water = t.get(state("water", &[]));
        assert!(
            water
                .fluid
                .as_ref()
                .is_some_and(|f| !f.lava && f.texture != 0)
        );
        let waterlogged = t.get(state("oak_stairs", &[("waterlogged", "true")]));
        assert!(waterlogged.fluid.is_some() && !waterlogged.parts.is_empty());
        let air = t.get(BlockState::AIR);
        assert!(air.empty);
        // every state has an entry
        assert_eq!(t.infos.len(), BlockState::MAX_STATE as usize + 1);
    }
}
