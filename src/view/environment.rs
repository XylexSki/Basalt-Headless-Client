//! What the sky needs that changes from frame to frame: the biome colors
//! around the camera, how long the camera has been underwater, the rain fog
//! and the cloud mesh.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use azalea::{BlockPos, Identifier, registry::DataRegistry, world::World};
use glam::Vec3;
use parking_lot::RwLock;

use super::{
    blocks::BlockTable,
    clouds::{self, CameraPos, CloudMesh},
    gl::CloudDraw,
    sky::{self, BiomeColors, BiomeVisual, CameraFluid, Dimension, Sky, SkyInput},
    world::ViewData,
};

/// What the sky needs from the view data (copied so no lock is held while
/// the world is read).
#[derive(Clone, Copy, Debug)]
pub struct ViewInfo {
    pub epoch: u64,
    pub day_time: f64,
    pub game_time: f64,
    pub rain: f32,
    pub thunder: f32,
    pub is_flat: bool,
}

impl ViewInfo {
    pub fn of(v: &ViewData) -> ViewInfo {
        let (day_time, game_time) = v.time_now();
        ViewInfo {
            epoch: v.epoch,
            day_time,
            game_time,
            rain: v.rain,
            thunder: v.thunder,
            is_flat: v.is_flat,
        }
    }
}

/// What the camera is doing this frame.
pub struct Frame<'a> {
    pub world: &'a Arc<RwLock<World>>,
    pub info: ViewInfo,
    pub dimension: &'a str,
    pub camera: [f64; 3],
    pub look: Vec3,
    pub fluid: Option<CameraFluid>,
    /// Sky light at the camera (0-15).
    pub sky_light: u8,
    pub render_distance: i32,
    pub clouds: bool,
    pub table: &'a Arc<BlockTable>,
}

/// The sky for a frame, and a new cloud mesh when it changed.
pub struct Output {
    pub sky: Sky,
    pub clouds: Option<CloudDraw>,
    pub cloud_mesh: Option<CloudMesh>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct CloudKey {
    cell: (i32, i32),
    camera: CameraPos,
    radius: i32,
    table: usize,
}

#[derive(Default)]
pub struct Environment {
    /// Biome colors per biome cell (4×4×4 blocks).
    biomes: HashMap<[i32; 3], BiomeColors>,
    biomes_epoch: u64,
    biomes_since: Option<Instant>,
    biomes_dimension: Option<Dimension>,
    /// Ticks spent underwater (`waterVisionTime`).
    water_ticks: f32,
    rain_fog: f32,
    last: Option<Instant>,
    clouds: Option<CloudKey>,
}

/// How far clouds are drawn for a render distance (blocks).
pub fn cloud_range(render_distance: i32) -> f32 {
    (render_distance as f32 * 16.0 * 2.0).max(256.0)
}

impl Environment {
    /// Start over (another bot or world).
    pub fn reset(&mut self) {
        *self = Environment::default();
    }

    pub fn frame(&mut self, f: &Frame) -> Output {
        let now = Instant::now();
        let dt = self
            .last
            .map(|t| now.duration_since(t).as_secs_f32().min(0.25))
            .unwrap_or(0.0);
        self.last = Some(now);
        let ticks = dt * 20.0;

        // waterVisionTime: up one a tick underwater, down ten a tick above
        if f.fluid == Some(CameraFluid::Water) {
            self.water_ticks = (self.water_ticks + ticks).min(600.0);
        } else {
            self.water_ticks = (self.water_ticks - ticks * 10.0).max(0.0);
        }
        let dimension = Dimension::from_name(f.dimension);
        let biome = self.biome_colors(f, dimension);

        // rain thickens the fog where the sky is open
        let vd = f.info;
        let open = ((f.sky_light as f32 - 8.0) / 7.0).clamp(0.0, 1.0);
        let target = vd.rain * open;
        self.rain_fog += (target - self.rain_fog) * (ticks * 0.2).min(1.0);

        let (day_time, game_time) = (vd.day_time, vd.game_time);
        let world = f.world.read();
        let min_y = world.chunks.min_y();
        drop(world);
        let range = cloud_range(f.render_distance);
        let sky = sky::compute(&SkyInput {
            dimension,
            day_time,
            rain: vd.rain,
            thunder: vd.thunder,
            look: f.look,
            render_distance: f.render_distance,
            camera_y: f.camera[1],
            min_y,
            is_flat: vd.is_flat,
            fluid: f.fluid,
            water_vision: if f.fluid == Some(CameraFluid::Water) {
                sky::water_vision(self.water_ticks)
            } else {
                0.0
            },
            biome,
            rain_fog: self.rain_fog,
            cloud_range: range,
        });

        let mut clouds = None;
        let mut cloud_mesh = None;
        if f.clouds
            && let Some((color, height)) = sky.clouds
        {
            let grid = &f.table.sky.clouds;
            let place = clouds::placement(grid, f.camera, height, game_time);
            let key = CloudKey {
                cell: place.cell,
                camera: place.camera,
                radius: (range / clouds::CELL).ceil() as i32,
                table: Arc::as_ptr(f.table) as usize,
            };
            if self.clouds != Some(key) {
                self.clouds = Some(key);
                cloud_mesh = Some(clouds::build(grid, place.cell, place.camera, key.radius));
            }
            clouds = Some(CloudDraw {
                offset: place.offset,
                color,
                fade_end: sky.cloud_end,
            });
        }
        Output {
            sky,
            clouds,
            cloud_mesh,
        }
    }

    /// The biome colors at the camera, blended like the game does.
    fn biome_colors(&mut self, f: &Frame, dimension: Dimension) -> BiomeColors {
        let default = BiomeColors::dimension_default(dimension);
        // forget cached biomes for a new world, and now and then (chunks
        // arrive and biomes can change)
        let stale = self.biomes_epoch != f.info.epoch
            || self.biomes_dimension != Some(dimension)
            || self
                .biomes_since
                .is_none_or(|t| t.elapsed() > Duration::from_secs(3));
        if stale {
            self.biomes.clear();
            self.biomes_epoch = f.info.epoch;
            self.biomes_dimension = Some(dimension);
            self.biomes_since = Some(Instant::now());
        }
        if dimension == Dimension::End {
            return default;
        }
        let world = f.world.read();
        let (min_q, max_q) = {
            let min_y = world.chunks.min_y();
            let height = world.chunks.height() as i32;
            (min_y >> 2, ((min_y + height.max(4)) >> 2) - 1)
        };
        let registry = Identifier::new("minecraft:worldgen/biome");
        let cache = &mut self.biomes;
        let pos = [f.camera[0] * 0.25, f.camera[1] * 0.25, f.camera[2] * 0.25];
        sky::gaussian_sample(pos, |qx, qy, qz| {
            let qy = qy.clamp(min_q, max_q);
            *cache.entry([qx, qy, qz]).or_insert_with(|| {
                let Some(biome) = world.get_biome(BlockPos::new(qx << 2, qy << 2, qz << 2)) else {
                    return default;
                };
                let Some(name) = world
                    .registries
                    .protocol_id_to_identifier(registry.clone(), biome.protocol_id())
                else {
                    return default;
                };
                let visual = sky::vanilla_biome(&name.to_string()).or_else(|| {
                    let data = world.registries.extra.get(&registry)?.map.get(name)?;
                    Some(visual_from_nbt(data))
                });
                visual.map(|v| default.with(&v)).unwrap_or(default)
            })
        })
    }
}

/// A custom biome's colors from the registry the server sent.
fn visual_from_nbt(data: &simdnbt::owned::NbtCompound) -> BiomeVisual {
    let Some(attrs) = data.compound("attributes") else {
        return BiomeVisual::default();
    };
    let color = |key: &str| -> Option<u32> {
        match attrs.get(key)? {
            simdnbt::owned::NbtTag::Int(c) => Some(*c as u32 & 0xFF_FFFF),
            simdnbt::owned::NbtTag::String(s) => {
                let s = s.to_str();
                let hex = s.strip_prefix('#')?;
                // "#rrggbb" or "#aarrggbb"
                u32::from_str_radix(hex, 16).ok().map(|c| c & 0xFF_FFFF)
            }
            _ => None,
        }
    };
    BiomeVisual {
        sky: color("minecraft:visual/sky_color"),
        fog: color("minecraft:visual/fog_color"),
        water_fog: color("minecraft:visual/water_fog_color"),
        water_fog_scale: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_biome_colors() {
        use simdnbt::owned::{NbtCompound, NbtTag};
        let attrs = NbtCompound::from_values(vec![
            (
                "minecraft:visual/sky_color".into(),
                NbtTag::String("#112233".into()),
            ),
            ("minecraft:visual/fog_color".into(), NbtTag::Int(0x445566)),
        ]);
        let biome = NbtCompound::from_values(vec![("attributes".into(), NbtTag::Compound(attrs))]);
        let v = visual_from_nbt(&biome);
        assert_eq!(v.sky, Some(0x112233));
        assert_eq!(v.fog, Some(0x445566));
        assert_eq!(v.water_fog, None);
        assert_eq!(visual_from_nbt(&NbtCompound::new()), BiomeVisual::default());
    }

    #[test]
    fn cloud_range_grows_with_render_distance() {
        assert_eq!(cloud_range(2), 256.0);
        assert_eq!(cloud_range(16), 512.0);
    }
}
