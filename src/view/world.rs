//! Data the 3D view keeps per bot (light, which sections changed) and
//! reading blocks out of Azalea's world for meshing.

use std::collections::{HashMap, HashSet};

use azalea::{
    core::position::{ChunkPos, ChunkSectionBlockPos},
    protocol::packets::game::{
        ClientboundGamePacket, c_light_update::ClientboundLightUpdatePacketData,
    },
};

use super::mesh::{SectionInput, VOLUME, idx};

/// Light of one 16×16×16 section, as sent by the server.
#[derive(Clone, Debug)]
pub enum LightSection {
    Uniform(u8),
    Data(Box<[u8]>),
}

impl LightSection {
    fn from_bytes(bytes: &[u8]) -> LightSection {
        if bytes.len() != 2048 {
            return LightSection::Uniform(0);
        }
        let first = bytes[0];
        if bytes.iter().all(|&b| b == first) && (first & 15) == (first >> 4) {
            LightSection::Uniform(first & 15)
        } else {
            LightSection::Data(bytes.into())
        }
    }

    #[inline]
    pub(super) fn get(&self, x: i32, y: i32, z: i32) -> u8 {
        match self {
            LightSection::Uniform(v) => *v,
            LightSection::Data(d) => {
                let i = ((y << 8) | (z << 4) | x) as usize;
                (d[i >> 1] >> ((i & 1) * 4)) & 15
            }
        }
    }

    /// Change one value (a uniform section becomes a full one).
    pub(super) fn set(&mut self, x: i32, y: i32, z: i32, v: u8) {
        if let LightSection::Uniform(u) = *self {
            if u == v {
                return;
            }
            *self = LightSection::Data(vec![u | (u << 4); 2048].into());
        }
        if let LightSection::Data(d) = self {
            let i = ((y << 8) | (z << 4) | x) as usize;
            let shift = (i & 1) * 4;
            d[i >> 1] = (d[i >> 1] & !(15 << shift)) | ((v & 15) << shift);
        }
    }
}

/// Which light a value is for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LightLayer {
    Sky,
    Block,
}

/// Sky and block light for one chunk column. Index 0 is the section below
/// the world.
#[derive(Clone, Debug, Default)]
struct ChunkLight {
    sky: Vec<Option<LightSection>>,
    block: Vec<Option<LightSection>>,
}

impl ChunkLight {
    fn layer(&self, layer: LightLayer) -> &Vec<Option<LightSection>> {
        match layer {
            LightLayer::Sky => &self.sky,
            LightLayer::Block => &self.block,
        }
    }

    /// Sky light where no data was sent: the bottom row of the next section
    /// up that has data, or full daylight above them all (as
    /// `SkyLightSectionStorage.getLightValue` does).
    fn implicit_sky(&self, i: usize, x: i32, z: i32) -> u8 {
        self.sky[i + 1..]
            .iter()
            .flatten()
            .next()
            .map(|s| s.get(x, 0, z))
            .unwrap_or(15)
    }
}

/// Per-bot state for the 3D view, updated from game packets.
#[derive(Default)]
pub struct ViewData {
    light: HashMap<(i32, i32), ChunkLight>,
    /// Sections (x, y, z in section coordinates) whose blocks or light
    /// changed since the view last looked.
    pub dirty: HashSet<[i32; 3]>,
    /// Bumped on respawn and dimension changes: everything must be rebuilt.
    pub epoch: u64,
    /// Day time in ticks as last sent (the day count matters for the moon).
    pub day_time: u64,
    pub game_time: u64,
    /// The server advances the day time (the daylight cycle is on).
    pub day_ticking: bool,
    /// When the time arrived; the view counts on from there like the game.
    pub time_at: Option<std::time::Instant>,
    /// Rain and thunder levels (0-1), as the server sends them.
    pub rain: f32,
    pub thunder: f32,
    /// A superflat world (the horizon is at the bottom of the world).
    pub is_flat: bool,
    /// The dimension has sky light (not the Nether).
    pub has_sky: bool,
    /// Lowest section y of the current world (e.g. -4).
    pub min_section: i32,
    pub sections: i32,
    /// Chunk the server centers our view on.
    pub center: (i32, i32),
    /// Blocks being broken by other entities: entity id → (x, y, z, stage).
    pub breaking: HashMap<i32, ([i32; 3], u8)>,
    /// Keep light only this many chunks around the center (0 = off).
    pub light_radius: i32,
}

impl ViewData {
    pub fn new() -> Self {
        Self {
            min_section: -4,
            sections: 24,
            // Off until a 3D view is opened (or `keep_light_cache` turns it
            // on), so bots that are never viewed don't store any light data.
            // The viewer sets this while it is open.
            light_radius: 0,
            has_sky: true,
            ..Default::default()
        }
    }

    /// Drop the stored lighting and per-section bookkeeping, freeing its
    /// memory. Used when a bot's 3D view is closed and the cache isn't being
    /// kept.
    pub fn clear_light(&mut self) {
        self.light.clear();
        self.dirty.clear();
        self.breaking.clear();
        self.light = Default::default();
    }

    fn mark_chunk(&mut self, cx: i32, cz: i32) {
        for sy in self.min_section - 1..self.min_section + self.sections + 1 {
            self.dirty.insert([cx, sy, cz]);
        }
    }

    fn mark_block(&mut self, x: i32, y: i32, z: i32) {
        let s = [x >> 4, y >> 4, z >> 4];
        self.dirty.insert(s);
        // faces of neighbors in other sections may change too
        for (d, v) in [(0, x), (1, y), (2, z)] {
            let local = v & 15;
            if local == 0 || local == 15 {
                let mut n = s;
                n[d] += if local == 0 { -1 } else { 1 };
                self.dirty.insert(n);
            }
        }
    }

    fn store_light(
        &mut self,
        cx: i32,
        cz: i32,
        data: &ClientboundLightUpdatePacketData,
        replace: bool,
    ) {
        if self.light_radius <= 0 {
            return;
        }
        let (ccx, ccz) = self.center;
        if (cx - ccx).abs() > self.light_radius || (cz - ccz).abs() > self.light_radius {
            return;
        }
        let count = (self.sections + 2).max(0) as usize;
        let entry = self.light.entry((cx, cz)).or_default();
        if replace || entry.sky.len() != count {
            entry.sky = vec![None; count];
            entry.block = vec![None; count];
        }
        let apply = |target: &mut Vec<Option<LightSection>>,
                     mask: &azalea::core::bitset::BitSet,
                     empty: &azalea::core::bitset::BitSet,
                     updates: &[Box<[u8]>]| {
            let mut next = updates.iter();
            for (i, slot) in target.iter_mut().enumerate() {
                if mask.get(i).unwrap_or(false) {
                    if let Some(bytes) = next.next() {
                        *slot = Some(LightSection::from_bytes(bytes));
                    }
                } else if empty.get(i).unwrap_or(false) {
                    *slot = Some(LightSection::Uniform(0));
                }
            }
        };
        apply(
            &mut entry.sky,
            &data.sky_y_mask,
            &data.empty_sky_y_mask,
            &data.sky_updates,
        );
        apply(
            &mut entry.block,
            &data.block_y_mask,
            &data.empty_block_y_mask,
            &data.block_updates,
        );
    }

    /// Update from a game packet.
    pub fn on_packet(&mut self, packet: &ClientboundGamePacket) {
        match packet {
            ClientboundGamePacket::LevelChunkWithLight(p) => {
                self.store_light(p.x, p.z, &p.light_data, true);
                self.mark_chunk(p.x, p.z);
                for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    self.mark_chunk(p.x + dx, p.z + dz);
                }
            }
            ClientboundGamePacket::LightUpdate(p) => {
                self.store_light(p.x, p.z, &p.light_data, false);
                self.mark_chunk(p.x, p.z);
            }
            ClientboundGamePacket::BlockUpdate(p) => {
                self.mark_block(p.pos.x, p.pos.y, p.pos.z);
            }
            ClientboundGamePacket::SectionBlocksUpdate(p) => {
                let s = p.section_pos;
                for (dx, dy, dz) in [
                    (0, 0, 0),
                    (1, 0, 0),
                    (-1, 0, 0),
                    (0, 1, 0),
                    (0, -1, 0),
                    (0, 0, 1),
                    (0, 0, -1),
                ] {
                    self.dirty.insert([s.x + dx, s.y + dy, s.z + dz]);
                }
            }
            ClientboundGamePacket::ForgetLevelChunk(p) => {
                self.light.remove(&(p.pos.x, p.pos.z));
            }
            ClientboundGamePacket::SetChunkCacheCenter(p) => {
                self.center = (p.x, p.z);
                let r = self.light_radius + 1;
                self.light
                    .retain(|(x, z), _| (x - p.x).abs() <= r && (z - p.z).abs() <= r);
            }
            ClientboundGamePacket::SetTime(p) => {
                self.day_time = p.day_time;
                self.game_time = p.game_time;
                self.day_ticking = p.tick_day_time;
                self.time_at = Some(std::time::Instant::now());
            }
            ClientboundGamePacket::GameEvent(p) => {
                use azalea::protocol::packets::game::c_game_event::EventType;
                // as `ClientPacketListener.handleGameEvent` does
                match p.event {
                    EventType::StartRaining => self.rain = 0.0,
                    EventType::StopRaining => self.rain = 1.0,
                    EventType::RainLevelChange => self.rain = p.param.clamp(0.0, 1.0),
                    EventType::ThunderLevelChange => self.thunder = p.param.clamp(0.0, 1.0),
                    _ => {}
                }
            }
            ClientboundGamePacket::BlockDestruction(p) => {
                if p.progress <= 9 {
                    self.breaking
                        .insert(p.id.0, ([p.pos.x, p.pos.y, p.pos.z], p.progress));
                } else {
                    self.breaking.remove(&p.id.0);
                }
            }
            ClientboundGamePacket::Login(_) | ClientboundGamePacket::Respawn(_) => {
                self.light.clear();
                self.dirty.clear();
                self.breaking.clear();
                self.epoch += 1;
                // a new level starts without weather
                self.rain = 0.0;
                self.thunder = 0.0;
                self.is_flat = match packet {
                    ClientboundGamePacket::Login(p) => p.common.is_flat,
                    ClientboundGamePacket::Respawn(p) => p.common.is_flat,
                    _ => false,
                };
            }
            _ => {}
        }
    }

    /// Light is kept for this section (its column is loaded and in range).
    pub fn light_storing(&self, layer: LightLayer, sx: i32, sy: i32, sz: i32) -> bool {
        let Some(chunk) = self.light.get(&(sx, sz)) else {
            return false;
        };
        if layer == LightLayer::Sky && !self.has_sky {
            return false;
        }
        let i = sy - self.min_section + 1;
        i >= 0 && (i as usize) < chunk.layer(layer).len()
    }

    /// The light value stored for a position (in a section that's
    /// [`light_storing`](Self::light_storing)).
    pub fn light_stored(&self, layer: LightLayer, x: i32, y: i32, z: i32) -> u8 {
        let Some(chunk) = self.light.get(&(x >> 4, z >> 4)) else {
            return 0;
        };
        let i = (y >> 4) - self.min_section + 1;
        if i < 0 || i as usize >= chunk.layer(layer).len() {
            return if layer == LightLayer::Sky && i >= 0 {
                15
            } else {
                0
            };
        }
        match (&chunk.layer(layer)[i as usize], layer) {
            (Some(s), _) => s.get(x & 15, y & 15, z & 15),
            (None, LightLayer::Sky) => chunk.implicit_sky(i as usize, x & 15, z & 15),
            (None, LightLayer::Block) => 0,
        }
    }

    /// Change a stored light value; sections without data get it first
    /// (sky light copied down from above, like the game's storage).
    /// Returns whether the value changed.
    pub fn light_set(&mut self, layer: LightLayer, x: i32, y: i32, z: i32, v: u8) -> bool {
        let min_section = self.min_section;
        let Some(chunk) = self.light.get_mut(&(x >> 4, z >> 4)) else {
            return false;
        };
        let i = (y >> 4) - min_section + 1;
        if i < 0 || i as usize >= chunk.layer(layer).len() {
            return false;
        }
        let i = i as usize;
        let (lx, ly, lz) = (x & 15, y & 15, z & 15);
        if chunk.layer(layer)[i].is_none() {
            let fill = match layer {
                LightLayer::Block => LightSection::Uniform(0),
                LightLayer::Sky => match chunk.sky[i + 1..].iter().flatten().next() {
                    None => LightSection::Uniform(15),
                    Some(above) => {
                        let mut s = LightSection::Uniform(15);
                        for z in 0..16 {
                            for x in 0..16 {
                                let v = above.get(x, 0, z);
                                for y in 0..16 {
                                    s.set(x, y, z, v);
                                }
                            }
                        }
                        s
                    }
                },
            };
            match layer {
                LightLayer::Sky => chunk.sky[i] = Some(fill),
                LightLayer::Block => chunk.block[i] = Some(fill),
            }
        }
        let section = match layer {
            LightLayer::Sky => chunk.sky[i].as_mut(),
            LightLayer::Block => chunk.block[i].as_mut(),
        };
        let Some(section) = section else {
            return false;
        };
        if section.get(lx, ly, lz) == v {
            return false;
        }
        section.set(lx, ly, lz, v);
        // the meshes of this section and the neighbors sharing the border
        let range = |l: i32| match l {
            0 => -1..=0,
            15 => 0..=1,
            _ => 0..=0,
        };
        for dy in range(ly) {
            for dz in range(lz) {
                for dx in range(lx) {
                    self.dirty
                        .insert([(x >> 4) + dx, (y >> 4) + dy, (z >> 4) + dz]);
                }
            }
        }
        true
    }

    /// Light for a whole column from a function of (x, y, z) → (sky, block).
    #[cfg(test)]
    pub fn test_fill_column(&mut self, cx: i32, cz: i32, f: impl Fn(i32, i32, i32) -> (u8, u8)) {
        let count = (self.sections + 2) as usize;
        let mut chunk = ChunkLight {
            sky: vec![None; count],
            block: vec![None; count],
        };
        for i in 0..count {
            let sy = self.min_section - 1 + i as i32;
            let mut sky = LightSection::Uniform(0);
            let mut block = LightSection::Uniform(0);
            for y in 0..16 {
                for z in 0..16 {
                    for x in 0..16 {
                        let (s, b) = f(cx * 16 + x, sy * 16 + y, cz * 16 + z);
                        sky.set(x, y, z, s);
                        block.set(x, y, z, b);
                    }
                }
            }
            chunk.sky[i] = Some(sky);
            chunk.block[i] = Some(block);
        }
        self.light.insert((cx, cz), chunk);
    }

    /// The lowest section y light is kept for (one below the world).
    pub fn light_bottom_section(&self) -> i32 {
        self.min_section - 1
    }

    /// The highest section y light is kept for (one above the world).
    pub fn light_top_section(&self) -> i32 {
        self.min_section + self.sections
    }

    /// (day time, game time) now, counting on from the last update at 20
    /// ticks a second like the game does between updates.
    pub fn time_now(&self) -> (f64, f64) {
        // the server sends the time every second; don't run far ahead of it
        let ticks = self
            .time_at
            .map(|t| (t.elapsed().as_secs_f64() * 20.0).min(40.0))
            .unwrap_or(0.0);
        let day = self.day_time as f64 + if self.day_ticking { ticks } else { 0.0 };
        (day, self.game_time as f64 + ticks)
    }

    pub fn set_world_height(&mut self, min_y: i32, height: u32) {
        let min_section = min_y >> 4;
        let sections = (height >> 4) as i32;
        if min_section != self.min_section || sections != self.sections {
            self.min_section = min_section;
            self.sections = sections;
            self.light.clear();
        }
    }

    pub fn has_light(&self) -> bool {
        !self.light.is_empty()
    }

    /// Packed light (sky << 4 | block) at a world position.
    pub fn light_at(&self, x: i32, y: i32, z: i32) -> u8 {
        let Some(chunk) = self.light.get(&(x >> 4, z >> 4)) else {
            return 0xF0;
        };
        let i = (y >> 4) - self.min_section + 1;
        let (lx, ly, lz) = (x & 15, y & 15, z & 15);
        let sky = if i < 0 || !self.has_sky {
            0
        } else if i as usize >= chunk.sky.len() {
            15
        } else {
            match &chunk.sky[i as usize] {
                Some(s) => s.get(lx, ly, lz),
                None => chunk.implicit_sky(i as usize, lx, lz),
            }
        };
        let block = if i < 0 || i as usize >= chunk.block.len() {
            0
        } else {
            chunk.block[i as usize]
                .as_ref()
                .map(|s| s.get(lx, ly, lz))
                .unwrap_or(0)
        };
        (sky << 4) | block
    }
}

impl ViewData {
    /// Fill in light for a section read by [`extract_section`].
    pub fn fill_light(&self, input: &mut SectionInput) {
        if !self.has_light() || input.blocks.iter().all(|&b| b == 0) {
            return;
        }
        let o = input.origin;
        let mut l = vec![0u8; VOLUME];
        for y in -1..=16 {
            for z in -1..=16 {
                for x in -1..=16 {
                    l[idx(x, y, z)] = self.light_at(o[0] + x, o[1] + y, o[2] + z);
                }
            }
        }
        input.light = Some(l);
    }
}

/// Read a section and its one-block border out of the world for meshing.
/// Returns `None` if the section's own chunk isn't loaded.
pub fn extract_section(world: &azalea::world::World, section: [i32; 3]) -> Option<SectionInput> {
    let min_y = world.chunks.min_y();
    let height = world.chunks.height() as i32;
    let [sx, sy, sz] = section;
    let origin = [sx * 16, sy * 16, sz * 16];
    // the 3×3 chunk columns around the section
    let mut columns = Vec::with_capacity(9);
    for dz in -1..=1 {
        for dx in -1..=1 {
            columns.push(world.chunks.get(&ChunkPos::new(sx + dx, sz + dz)));
        }
    }
    columns[4].as_ref()?;
    let guards: Vec<_> = columns
        .iter()
        .map(|c| c.as_ref().map(|c| c.read()))
        .collect();
    let mut blocks = vec![0u16; VOLUME];
    let mut any = false;
    for y in -1..=16i32 {
        let wy = origin[1] + y;
        if wy < min_y || wy >= min_y + height {
            continue;
        }
        let section_index = ((wy - min_y) >> 4) as usize;
        for z in -1..=16i32 {
            let wz = origin[2] + z;
            let cz = (wz >> 4) - sz + 1;
            for x in -1..=16i32 {
                let wx = origin[0] + x;
                let cx = (wx >> 4) - sx + 1;
                let Some(chunk) = &guards[(cz * 3 + cx) as usize] else {
                    continue;
                };
                let Some(sec) = chunk.sections.get(section_index) else {
                    continue;
                };
                if sec.block_count == 0 {
                    continue;
                }
                let state = sec.get_block_state(ChunkSectionBlockPos {
                    x: (wx & 15) as u8,
                    y: (wy & 15) as u8,
                    z: (wz & 15) as u8,
                });
                let id = state.id();
                if id != 0 {
                    blocks[idx(x, y, z)] = id;
                    any = true;
                }
            }
        }
    }
    drop(guards);
    if !any {
        blocks.clear();
        blocks.resize(VOLUME, 0);
    }
    Some(SectionInput {
        origin,
        blocks,
        light: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_nibbles() {
        let mut bytes = vec![0u8; 2048];
        // x=1,y=0,z=0 → index 1 → high nibble of byte 0
        bytes[0] = 0xA0;
        let s = LightSection::from_bytes(&bytes);
        assert_eq!(s.get(1, 0, 0), 10);
        assert_eq!(s.get(0, 0, 0), 0);
        let full = LightSection::from_bytes(&[0xFF; 2048]);
        assert!(matches!(full, LightSection::Uniform(15)));
        let mut s = LightSection::Uniform(3);
        s.set(4, 5, 6, 12);
        assert_eq!(s.get(4, 5, 6), 12);
        assert_eq!(s.get(5, 5, 6), 3);
        let mut u = LightSection::Uniform(7);
        u.set(0, 0, 0, 7);
        assert!(matches!(u, LightSection::Uniform(7)));
    }
}
