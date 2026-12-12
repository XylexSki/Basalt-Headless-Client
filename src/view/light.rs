//! Working out light again after blocks change, like the vanilla client.
//!
//! Servers send light with each chunk, but afterwards only for chunks at the
//! edge of the view: the game's client keeps its own light engine running
//! for block changes. This is a port of `BlockLightEngine`,
//! `SkyLightEngine` and `ChunkSkyLightSources` (1.21.11) over the view's
//! light storage, so torches light up, opened caves get daylight and roofs
//! cast shade.
//!
//! The light properties of every block state (`light_states.bin`) were read
//! out of the game with `tools/light-data`.

use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, LazyLock},
};

use azalea::{
    BlockPos,
    core::position::{ChunkPos, ChunkSectionBlockPos},
    world::{Chunk, World},
};
use parking_lot::RwLock;

use super::world::{LightLayer, ViewData};

struct Table {
    /// emission << 4 | light block, per block state.
    light: Vec<u8>,
    /// Occlusion shape per block state (0: none).
    shape: Vec<u8>,
    /// Per shape, six faces of 16 rows.
    faces: Vec<[[u16; 16]; 6]>,
}

static TABLE: LazyLock<Table> = LazyLock::new(|| {
    let b: &[u8] = include_bytes!("light_states.bin");
    assert_eq!(&b[..4], b"BLT1", "bad light table");
    let n = u32::from_le_bytes(b[4..8].try_into().unwrap()) as usize;
    let shapes = u16::from_le_bytes(b[8..10].try_into().unwrap()) as usize;
    let states = &b[10..10 + n * 2];
    let mut faces = vec![[[0u16; 16]; 6]];
    let mut at = 10 + n * 2;
    for _ in 0..shapes {
        let mut f = [[0u16; 16]; 6];
        for face in &mut f {
            for row in face.iter_mut() {
                *row = u16::from_le_bytes([b[at], b[at + 1]]);
                at += 2;
            }
        }
        faces.push(f);
    }
    Table {
        light: states.iter().step_by(2).copied().collect(),
        shape: states.iter().skip(1).step_by(2).copied().collect(),
        faces,
    }
});

const AIR: u16 = 0;
/// What the game reads for blocks in chunks it doesn't have.
const BEDROCK: u16 = 85;

pub fn emission(state: u16) -> u8 {
    TABLE.light.get(state as usize).map(|v| v >> 4).unwrap_or(0)
}

pub fn light_block(state: u16) -> u8 {
    TABLE
        .light
        .get(state as usize)
        .map(|v| v & 15)
        .unwrap_or(15)
}

/// `LightEngine.isEmptyShape`: the block's shape doesn't block light.
fn empty_shape(state: u16) -> bool {
    TABLE.shape.get(state as usize).is_none_or(|&s| s == 0)
}

fn face(state: u16, dir: usize) -> Option<&'static [u16; 16]> {
    let s = *TABLE.shape.get(state as usize)?;
    (s != 0).then(|| &TABLE.faces[s as usize][dir])
}

/// `Shapes.faceShapeOccludes` for light going from `from` to `to` in `dir`:
/// together their faces cover the whole side.
fn shape_occludes(from: u16, to: u16, dir: usize) -> bool {
    let (a, b) = (face(from, dir), face(to, opposite(dir)));
    if a.is_none() && b.is_none() {
        return false;
    }
    (0..16).all(|r| a.map_or(0, |f| f[r]) | b.map_or(0, |f| f[r]) == 0xFFFF)
}

/// `ChunkSkyLightSources.isEdgeOccluded`: sky light can't go down from
/// `above` into `below`.
fn edge_occluded(above: u16, below: u16) -> bool {
    light_block(below) != 0 || shape_occludes(above, below, DOWN)
}

fn opacity(state: u16) -> i32 {
    light_block(state).max(1) as i32
}

// directions in the game's order
const DOWN: usize = 0;
const UP: usize = 1;
const DIRS: [(i32, i32, i32); 6] = [
    (0, -1, 0),
    (0, 1, 0),
    (0, 0, -1),
    (0, 0, 1),
    (-1, 0, 0),
    (1, 0, 0),
];

fn opposite(d: usize) -> usize {
    d ^ 1
}

/// `LightEngine.QueueEntry`: the level, the directions to go, and flags.
mod entry {
    pub const LEVEL: u32 = 15;
    pub const ALL_DIRECTIONS: u32 = 1008;
    pub const FROM_EMPTY_SHAPE: u32 = 1024;
    pub const FROM_EMISSION: u32 = 2048;

    fn dir_bit(d: usize) -> u32 {
        1 << (d + 4)
    }

    fn with_level(e: u32, level: i32) -> u32 {
        (e & !LEVEL) | (level as u32 & LEVEL)
    }

    pub fn level(e: u32) -> i32 {
        (e & LEVEL) as i32
    }

    pub fn goes(e: u32, d: usize) -> bool {
        e & dir_bit(d) != 0
    }

    pub fn decrease_all(level: i32) -> u32 {
        with_level(ALL_DIRECTIONS, level)
    }

    pub fn decrease_skip(level: i32, d: usize) -> u32 {
        with_level(ALL_DIRECTIONS & !dir_bit(d), level)
    }

    pub fn increase_from_emission(level: i32, empty: bool) -> u32 {
        let e = ALL_DIRECTIONS | FROM_EMISSION | if empty { FROM_EMPTY_SHAPE } else { 0 };
        with_level(e, level)
    }

    pub fn increase_skip(level: i32, empty: bool, d: usize) -> u32 {
        let e = (ALL_DIRECTIONS & !dir_bit(d)) | if empty { FROM_EMPTY_SHAPE } else { 0 };
        with_level(e, level)
    }

    pub fn increase_only(level: i32, empty: bool, d: usize) -> u32 {
        let e = dir_bit(d) | if empty { FROM_EMPTY_SHAPE } else { 0 };
        with_level(e, level)
    }
}

/// Where the engine reads blocks from.
pub trait BlockSource {
    /// The block state id at a position (bedrock where the chunk isn't
    /// loaded, air above and below the world).
    fn state(&self, x: i32, y: i32, z: i32) -> u16;
    fn loaded(&self, cx: i32, cz: i32) -> bool;
    fn min_y(&self) -> i32;
    fn height(&self) -> i32;

    /// `ChunkSkyLightSources.getLowestSourceY` worked out from the blocks:
    /// the lowest y that sees the sky straight up (`i32::MIN` when the whole
    /// column does), or `missing` for a column that isn't loaded.
    fn lowest_sky_source(&self, x: i32, z: i32, missing: i32) -> i32 {
        if !self.loaded(x >> 4, z >> 4) {
            return missing;
        }
        let mut above = AIR;
        for y in (self.min_y()..self.min_y() + self.height()).rev() {
            let state = self.state(x, y, z);
            if edge_occluded(above, state) {
                return y + 1;
            }
            above = state;
        }
        i32::MIN
    }
}

/// Block states around the changes, read straight from the chunks.
pub struct Blocks {
    chunks: HashMap<(i32, i32), Arc<RwLock<Chunk>>>,
    min_y: i32,
    height: i32,
}

impl Blocks {
    /// The chunks within one chunk of the changed blocks (light can't travel
    /// further than that). Takes the world lock only briefly.
    pub fn around(world: &RwLock<World>, changed: &[BlockPos]) -> Blocks {
        let w = world.read();
        let mut chunks = HashMap::new();
        for p in changed {
            let (cx, cz) = (p.x >> 4, p.z >> 4);
            for dz in -1..=1 {
                for dx in -1..=1 {
                    let key = (cx + dx, cz + dz);
                    if let std::collections::hash_map::Entry::Vacant(e) = chunks.entry(key)
                        && let Some(c) = w.chunks.get(&ChunkPos::new(key.0, key.1))
                    {
                        e.insert(c);
                    }
                }
            }
        }
        Blocks {
            chunks,
            min_y: w.chunks.min_y(),
            height: w.chunks.height() as i32,
        }
    }
}

impl BlockSource for Blocks {
    fn loaded(&self, cx: i32, cz: i32) -> bool {
        self.chunks.contains_key(&(cx, cz))
    }

    fn min_y(&self) -> i32 {
        self.min_y
    }

    fn height(&self) -> i32 {
        self.height
    }

    fn state(&self, x: i32, y: i32, z: i32) -> u16 {
        let Some(chunk) = self.chunks.get(&(x >> 4, z >> 4)) else {
            return BEDROCK;
        };
        if y < self.min_y || y >= self.min_y + self.height {
            return AIR;
        }
        let chunk = chunk.read();
        let Some(section) = chunk.sections.get(((y - self.min_y) >> 4) as usize) else {
            return AIR;
        };
        if section.block_count == 0 {
            return AIR;
        }
        section
            .get_block_state(ChunkSectionBlockPos {
                x: (x & 15) as u8,
                y: (y & 15) as u8,
                z: (z & 15) as u8,
            })
            .id()
    }

    /// The same, skipping sections that are all air.
    fn lowest_sky_source(&self, x: i32, z: i32, missing: i32) -> i32 {
        let Some(chunk) = self.chunks.get(&(x >> 4, z >> 4)) else {
            return missing;
        };
        let chunk = chunk.read();
        let mut above = AIR;
        let sections = (self.height >> 4) as usize;
        for si in (0..sections.min(chunk.sections.len())).rev() {
            let base = self.min_y + si as i32 * 16;
            let section = &chunk.sections[si];
            if section.block_count == 0 {
                // the step from the block above into this air
                if edge_occluded(above, AIR) {
                    return base + 16;
                }
                above = AIR;
                continue;
            }
            for ly in (0..16).rev() {
                let state = section
                    .get_block_state(ChunkSectionBlockPos {
                        x: (x & 15) as u8,
                        y: ly as u8,
                        z: (z & 15) as u8,
                    })
                    .id();
                if edge_occluded(above, state) {
                    return base + ly + 1;
                }
                above = state;
            }
        }
        i32::MIN
    }
}

/// One light layer being brought up to date.
struct Engine<'a, B: BlockSource> {
    view: &'a mut ViewData,
    blocks: &'a B,
    layer: LightLayer,
    decrease: VecDeque<([i32; 3], u32)>,
    increase: VecDeque<([i32; 3], u32)>,
    sources: HashMap<(i32, i32), i32>,
    /// Stop after this many steps (a safety net, never reached in practice).
    budget: usize,
}

impl<B: BlockSource> Engine<'_, B> {
    fn storing(&self, p: [i32; 3]) -> bool {
        self.view
            .light_storing(self.layer, p[0] >> 4, p[1] >> 4, p[2] >> 4)
    }

    fn get(&self, p: [i32; 3]) -> i32 {
        self.view.light_stored(self.layer, p[0], p[1], p[2]) as i32
    }

    fn set(&mut self, p: [i32; 3], v: i32) {
        self.view.light_set(self.layer, p[0], p[1], p[2], v as u8);
    }

    fn state(&self, p: [i32; 3]) -> u16 {
        self.blocks.state(p[0], p[1], p[2])
    }

    fn lowest_source(&mut self, x: i32, z: i32, missing: i32) -> i32 {
        if !self.blocks.loaded(x >> 4, z >> 4) {
            return missing;
        }
        let blocks = self.blocks;
        *self
            .sources
            .entry((x, z))
            .or_insert_with(|| blocks.lowest_sky_source(x, z, missing))
    }

    fn check(&mut self, p: [i32; 3]) {
        match self.layer {
            LightLayer::Block => self.check_block(p),
            LightLayer::Sky => self.check_sky(p),
        }
    }

    /// `BlockLightEngine.checkNode`.
    fn check_block(&mut self, p: [i32; 3]) {
        if !self.storing(p) {
            return;
        }
        let state = self.state(p);
        let em = emission(state) as i32;
        let stored = self.get(p);
        if em < stored {
            self.set(p, 0);
            self.decrease.push_back((p, entry::decrease_all(stored)));
        } else {
            self.decrease.push_back((p, entry::decrease_all(1)));
        }
        if em > 0 {
            self.increase
                .push_back((p, entry::increase_from_emission(em, empty_shape(state))));
        }
    }

    /// `SkyLightEngine.checkNode`.
    fn check_sky(&mut self, p: [i32; 3]) {
        let [x, y, z] = p;
        let lowest = self.lowest_source(x, z, i32::MAX);
        if lowest != i32::MAX {
            self.update_sources_in_column(x, z, lowest);
        }
        if !self.storing(p) {
            return;
        }
        if y >= lowest {
            self.decrease.push_back((p, entry::decrease_skip(15, UP)));
            self.increase
                .push_back((p, entry::increase_skip(15, false, UP)));
        } else {
            let stored = self.get(p);
            if stored > 0 {
                self.set(p, 0);
                self.decrease.push_back((p, entry::decrease_all(stored)));
            } else {
                self.decrease.push_back((p, entry::decrease_all(1)));
            }
        }
    }

    fn update_sources_in_column(&mut self, x: i32, z: i32, lowest: i32) {
        let bottom = self.view.light_bottom_section() * 16;
        self.remove_sources_below(x, z, lowest, bottom);
        self.add_sources_above(x, z, lowest, bottom);
    }

    fn remove_sources_below(&mut self, x: i32, z: i32, lowest: i32, bottom: i32) {
        if lowest <= bottom {
            return;
        }
        let start = lowest - 1;
        let mut sy = start >> 4;
        while sy >= self.view.light_bottom_section() {
            if self.view.light_storing(self.layer, x >> 4, sy, z >> 4) {
                let base = sy * 16;
                let mut y = (base + 15).min(start);
                while y >= base {
                    let p = [x, y, z];
                    if self.get(p) != 15 {
                        return;
                    }
                    self.set(p, 0);
                    let e = if y == lowest - 1 {
                        entry::decrease_all(15)
                    } else {
                        entry::decrease_skip(15, UP)
                    };
                    self.decrease.push_back((p, e));
                    y -= 1;
                }
            }
            sy -= 1;
        }
    }

    fn add_sources_above(&mut self, x: i32, z: i32, lowest: i32, bottom: i32) {
        let neighbors = [(x - 1, z), (x + 1, z), (x, z - 1), (x, z + 1)]
            .into_iter()
            .map(|(nx, nz)| self.lowest_source(nx, nz, i32::MIN))
            .max()
            .unwrap_or(i32::MIN);
        let start = lowest.max(bottom);
        let mut sy = start >> 4;
        while sy <= self.view.light_top_section() {
            if self.view.light_storing(self.layer, x >> 4, sy, z >> 4) {
                let base = sy * 16;
                for y in base.max(start)..=base + 15 {
                    let p = [x, y, z];
                    if self.get(p) == 15 {
                        return;
                    }
                    self.set(p, 15);
                    if y < neighbors || y == lowest {
                        self.increase
                            .push_back((p, entry::increase_skip(15, false, UP)));
                    }
                }
            }
            sy += 1;
        }
    }

    fn emission_at(&self, state: u16) -> i32 {
        emission(state) as i32
    }

    fn propagate_increase(&mut self, p: [i32; 3], e: u32, level: i32) {
        let mut from: Option<u16> = None;
        for (d, off) in DIRS.iter().enumerate() {
            if !entry::goes(e, d) {
                continue;
            }
            let q = [p[0] + off.0, p[1] + off.1, p[2] + off.2];
            if !self.storing(q) {
                continue;
            }
            let current = self.get(q);
            if level - 1 <= current {
                continue;
            }
            let state = self.state(q);
            let new = level - opacity(state);
            if new <= current {
                continue;
            }
            let from_state = *from.get_or_insert_with(|| {
                if e & entry::FROM_EMPTY_SHAPE != 0 {
                    AIR
                } else {
                    self.state(p)
                }
            });
            if shape_occludes(from_state, state, d) {
                continue;
            }
            self.set(q, new);
            if new > 1 {
                self.increase.push_back((
                    q,
                    entry::increase_skip(new, empty_shape(state), opposite(d)),
                ));
            }
        }
    }

    fn propagate_decrease(&mut self, p: [i32; 3], e: u32) {
        let from = entry::level(e);
        for (d, off) in DIRS.iter().enumerate() {
            if !entry::goes(e, d) {
                continue;
            }
            let q = [p[0] + off.0, p[1] + off.1, p[2] + off.2];
            if !self.storing(q) {
                continue;
            }
            let current = self.get(q);
            if current == 0 {
                continue;
            }
            if current < from {
                match self.layer {
                    LightLayer::Block => {
                        let state = self.state(q);
                        let em = self.emission_at(state);
                        self.set(q, 0);
                        if em < current {
                            self.decrease
                                .push_back((q, entry::decrease_skip(current, opposite(d))));
                        }
                        if em > 0 {
                            self.increase.push_back((
                                q,
                                entry::increase_from_emission(em, empty_shape(state)),
                            ));
                        }
                    }
                    LightLayer::Sky => {
                        self.set(q, 0);
                        self.decrease
                            .push_back((q, entry::decrease_skip(current, opposite(d))));
                    }
                }
            } else {
                self.increase
                    .push_back((q, entry::increase_only(current, false, opposite(d))));
            }
        }
    }

    /// `LightEngine.runLightUpdates`: decreases first, then increases.
    fn run(&mut self) {
        while let Some((p, e)) = self.decrease.pop_front() {
            if self.budget == 0 {
                return;
            }
            self.budget -= 1;
            self.propagate_decrease(p, e);
        }
        while let Some((p, e)) = self.increase.pop_front() {
            if self.budget == 0 {
                return;
            }
            self.budget -= 1;
            let mut level = self.get(p);
            let from = entry::level(e);
            if e & entry::FROM_EMISSION != 0 && level < from {
                self.set(p, from);
                level = from;
            }
            if level == from {
                self.propagate_increase(p, e, level);
            }
        }
    }
}

/// Bring the light up to date after `changed` blocks changed in the world.
/// Sections whose light changed are marked for meshing.
pub fn relight(view: &mut ViewData, blocks: &impl BlockSource, changed: &[BlockPos]) {
    if !view.has_light() || changed.is_empty() {
        return;
    }
    for layer in [LightLayer::Block, LightLayer::Sky] {
        if layer == LightLayer::Sky && !view.has_sky {
            continue;
        }
        let mut engine = Engine {
            view: &mut *view,
            blocks,
            layer,
            decrease: VecDeque::new(),
            increase: VecDeque::new(),
            sources: HashMap::new(),
            budget: 4_000_000,
        };
        for p in changed {
            engine.check([p.x, p.y, p.z]);
        }
        engine.run();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use azalea::{
        block::{BlockState, BlockTrait},
        registry::builtin::BlockKind,
    };

    fn id(kind: BlockKind) -> u16 {
        BlockState::from(kind).id()
    }

    /// A state of `kind` with the given properties.
    fn with(kind: BlockKind, props: &[(&str, &str)]) -> u16 {
        let name = BlockState::from(kind);
        let block_name = Box::<dyn BlockTrait>::from(name).id().to_owned();
        (0..=BlockState::MAX_STATE)
            .filter_map(|i| BlockState::try_from(i).ok())
            .find(|s| {
                let b = Box::<dyn BlockTrait>::from(*s);
                let map = b.property_map();
                b.id() == block_name && props.iter().all(|(k, v)| map.get(k) == Some(v))
            })
            .map(|s| s.id())
            .expect("no such state")
    }

    #[test]
    fn table_matches_the_block_ids() {
        assert_eq!(TABLE.light.len(), BlockState::MAX_STATE as usize + 1);
        assert_eq!(emission(id(BlockKind::Torch)), 14);
        assert_eq!(emission(id(BlockKind::Glowstone)), 15);
        assert_eq!(emission(id(BlockKind::Lava)), 15);
        assert_eq!(emission(id(BlockKind::Stone)), 0);
        assert_eq!(light_block(id(BlockKind::Stone)), 15);
        assert_eq!(light_block(AIR), 0);
        assert_eq!(light_block(id(BlockKind::Glass)), 0);
        assert_eq!(light_block(id(BlockKind::Water)), 1);
        assert_eq!(id(BlockKind::Bedrock), BEDROCK);
        assert_eq!(light_block(BEDROCK), 15);
        // full blocks stop light by opacity, not shape
        assert!(empty_shape(id(BlockKind::Stone)));
        // a lit furnace glows, an unlit one doesn't
        assert_eq!(emission(with(BlockKind::Furnace, &[("lit", "true")])), 13);
        assert_eq!(emission(with(BlockKind::Furnace, &[("lit", "false")])), 0);
    }

    /// A little world: a stone floor at y = 63 over 3×3 chunks, air above.
    struct TestWorld {
        blocks: HashMap<(i32, i32, i32), u16>,
    }

    impl TestWorld {
        fn new() -> TestWorld {
            TestWorld {
                blocks: HashMap::new(),
            }
        }
        fn set(&mut self, x: i32, y: i32, z: i32, state: u16) {
            self.blocks.insert((x, y, z), state);
        }
    }

    impl BlockSource for TestWorld {
        fn state(&self, x: i32, y: i32, z: i32) -> u16 {
            if !self.loaded(x >> 4, z >> 4) {
                return BEDROCK;
            }
            if let Some(s) = self.blocks.get(&(x, y, z)) {
                return *s;
            }
            if (0..=63).contains(&y) {
                id(BlockKind::Stone)
            } else {
                AIR
            }
        }
        fn loaded(&self, cx: i32, cz: i32) -> bool {
            (-1..=1).contains(&cx) && (-1..=1).contains(&cz)
        }
        fn min_y(&self) -> i32 {
            0
        }
        fn height(&self) -> i32 {
            128
        }
    }

    /// Light as the server would send it for the floor world: daylight above
    /// the floor, dark in the stone.
    fn view() -> ViewData {
        let mut v = ViewData::new();
        v.set_world_height(0, 128);
        v.light_radius = 4;
        for cz in -1..=1 {
            for cx in -1..=1 {
                v.test_fill_column(cx, cz, |_, y, _| if y >= 64 { (15, 0) } else { (0, 0) });
            }
        }
        v.dirty.clear();
        v
    }

    fn block(v: &ViewData, x: i32, y: i32, z: i32) -> u8 {
        v.light_stored(LightLayer::Block, x, y, z)
    }

    fn sky(v: &ViewData, x: i32, y: i32, z: i32) -> u8 {
        v.light_stored(LightLayer::Sky, x, y, z)
    }

    #[test]
    fn a_torch_lights_up_its_surroundings() {
        let mut w = TestWorld::new();
        let mut v = view();
        let torch = id(BlockKind::Torch);
        w.set(4, 64, 4, torch);
        relight(&mut v, &w, &[BlockPos::new(4, 64, 4)]);
        assert_eq!(block(&v, 4, 64, 4), 14);
        assert_eq!(block(&v, 5, 64, 4), 13);
        assert_eq!(block(&v, 4, 65, 6), 11);
        // into the next chunk, losing one a block
        assert_eq!(block(&v, -3, 64, 4), 7);
        // not into the stone floor
        assert_eq!(block(&v, 4, 63, 4), 0);
        assert!(!v.dirty.is_empty());
        // sky light didn't change
        assert_eq!(sky(&v, 4, 70, 4), 15);

        // and goes dark again when it's broken
        w.set(4, 64, 4, AIR);
        relight(&mut v, &w, &[BlockPos::new(4, 64, 4)]);
        for (x, y, z) in [(4, 64, 4), (5, 64, 4), (4, 65, 6), (-3, 64, 4)] {
            assert_eq!(block(&v, x, y, z), 0, "{x} {y} {z}");
        }
    }

    #[test]
    fn walls_stop_light_and_glass_doesnt() {
        let mut w = TestWorld::new();
        let mut v = view();
        // a stone wall at x = 6 from the floor up, glass in it at z = 4
        for y in 64..72 {
            for z in -16..32 {
                w.set(6, y, z, id(BlockKind::Stone));
            }
        }
        w.set(6, 64, 4, id(BlockKind::Glass));
        let mut changed: Vec<BlockPos> = (64..72)
            .flat_map(|y| (-16..32).map(move |z| BlockPos::new(6, y, z)))
            .collect();
        w.set(4, 64, 4, id(BlockKind::Torch));
        changed.push(BlockPos::new(4, 64, 4));
        relight(&mut v, &w, &changed);
        // through the glass, one less for each block
        assert_eq!(block(&v, 6, 64, 4), 12);
        assert_eq!(block(&v, 7, 64, 4), 11);
        // stone has none, and round the side it's further
        assert_eq!(block(&v, 6, 65, 4), 0);
        assert_eq!(block(&v, 7, 65, 4), 10);
    }

    #[test]
    fn roofs_cast_shade_and_holes_let_daylight_in() {
        let mut w = TestWorld::new();
        let mut v = view();
        // a 5×5 stone roof at y = 70 over (0..5, 0..5)
        let mut changed = Vec::new();
        for x in 0..5 {
            for z in 0..5 {
                w.set(x, 70, z, id(BlockKind::Stone));
                changed.push(BlockPos::new(x, 70, z));
            }
        }
        relight(&mut v, &w, &changed);
        // under the middle: three blocks in from the edge
        assert_eq!(sky(&v, 2, 69, 2), 12);
        assert_eq!(sky(&v, 2, 64, 2), 12);
        assert_eq!(sky(&v, 0, 69, 0), 14);
        assert_eq!(sky(&v, 2, 70, 2), 0);
        assert_eq!(sky(&v, 2, 71, 2), 15);
        // outside the roof, daylight
        assert_eq!(sky(&v, 6, 69, 2), 15);

        // a hole in the middle
        w.set(2, 70, 2, AIR);
        relight(&mut v, &w, &[BlockPos::new(2, 70, 2)]);
        assert_eq!(sky(&v, 2, 70, 2), 15);
        assert_eq!(sky(&v, 2, 64, 2), 15);
        assert_eq!(sky(&v, 1, 69, 2), 14);

        // and taking the roof away brings it all back
        let all: Vec<BlockPos> = changed.clone();
        for p in &all {
            w.set(p.x, p.y, p.z, AIR);
        }
        relight(&mut v, &w, &all);
        for x in 0..5 {
            for z in 0..5 {
                for y in 64..72 {
                    assert_eq!(sky(&v, x, y, z), 15, "{x} {y} {z}");
                }
            }
        }
    }

    #[test]
    fn a_tunnel_dug_into_a_hill() {
        let mut w = TestWorld::new();
        let mut v = view();
        // dig a shaft down from the surface into the stone
        let mut changed = Vec::new();
        for y in 55..=63 {
            w.set(0, y, 0, AIR);
            changed.push(BlockPos::new(0, y, 0));
        }
        relight(&mut v, &w, &changed);
        // straight down the shaft daylight doesn't fade
        assert_eq!(sky(&v, 0, 55, 0), 15);
        // nothing leaks into the stone
        assert_eq!(sky(&v, 1, 60, 0), 0);
        // and a side tunnel at the bottom gets dimmer
        let side: Vec<BlockPos> = (1..6).map(|x| BlockPos::new(x, 55, 0)).collect();
        for p in &side {
            w.set(p.x, p.y, p.z, AIR);
        }
        relight(&mut v, &w, &side);
        assert_eq!(sky(&v, 1, 55, 0), 14);
        assert_eq!(sky(&v, 5, 55, 0), 10);
    }

    #[test]
    fn slabs_block_light_through_their_full_side() {
        let bottom = with(
            BlockKind::OakSlab,
            &[("type", "bottom"), ("waterlogged", "false")],
        );
        let top = with(
            BlockKind::OakSlab,
            &[("type", "top"), ("waterlogged", "false")],
        );
        assert!(!empty_shape(bottom));
        // the bottom face of a bottom slab is whole, its top is open
        assert!(edge_occluded(bottom, AIR));
        assert!(!shape_occludes(AIR, bottom, DOWN));
        // a bottom slab over a top slab closes the side between them; the
        // other way round there's a gap
        assert!(shape_occludes(bottom, top, DOWN));
        assert!(!shape_occludes(top, bottom, DOWN));
        // side by side, a bottom and a top slab together fill the side
        assert!(shape_occludes(bottom, top, 5));
        assert!(!shape_occludes(bottom, bottom, 5));
    }
}
