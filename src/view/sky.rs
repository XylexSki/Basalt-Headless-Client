//! The sky, fog and light of vanilla 1.21.11, so the 3D view looks like the
//! game: the overworld day timeline (sun, moon, stars, sunrise glow, night
//! colors), weather, biome colors and the fog setup (`FogRenderer`,
//! `AtmosphericFogEnvironment`, `WaterFogEnvironment`, the lightmap shader).
//!
//! Values are from the game's data (`Timelines`, `WeatherAttributes`, the
//! dimension types and biomes).

use std::f32::consts::PI;

use glam::Vec3;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dimension {
    Overworld,
    Nether,
    End,
}

impl Dimension {
    /// From the world name ("minecraft:the_nether"). Custom dimensions look
    /// like the overworld.
    pub fn from_name(name: &str) -> Dimension {
        if name.ends_with("the_nether") {
            Dimension::Nether
        } else if name.ends_with("the_end") {
            Dimension::End
        } else {
            Dimension::Overworld
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Skybox {
    Overworld,
    End,
    None,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CameraFluid {
    Water,
    Lava,
}

pub type Rgb = [f32; 3];
pub type Rgba = [f32; 4];

pub fn rgb(c: u32) -> Rgb {
    [
        ((c >> 16) & 255) as f32 / 255.0,
        ((c >> 8) & 255) as f32 / 255.0,
        (c & 255) as f32 / 255.0,
    ]
}

pub fn argb(c: u32) -> Rgba {
    let [r, g, b] = rgb(c);
    [r, g, b, (c >> 24) as f32 / 255.0]
}

fn lerp(t: f32, a: f32, b: f32) -> f32 {
    a + (b - a) * t
}

fn lerp3(t: f32, a: Rgb, b: Rgb) -> Rgb {
    [
        lerp(t, a[0], b[0]),
        lerp(t, a[1], b[1]),
        lerp(t, a[2], b[2]),
    ]
}

fn lerp4(t: f32, a: Rgba, b: Rgba) -> Rgba {
    [
        lerp(t, a[0], b[0]),
        lerp(t, a[1], b[1]),
        lerp(t, a[2], b[2]),
        lerp(t, a[3], b[3]),
    ]
}

fn mul3(a: Rgb, b: Rgb) -> Rgb {
    [a[0] * b[0], a[1] * b[1], a[2] * b[2]]
}

fn mul4(a: Rgba, b: Rgba) -> Rgba {
    [a[0] * b[0], a[1] * b[1], a[2] * b[2], a[3] * b[3]]
}

/// `ColorModifier.BLEND_TO_GRAY`.
fn blend_to_gray(c: Rgb, brightness: f32, factor: f32) -> Rgb {
    let grey = (c[0] * 0.3 + c[1] * 0.59 + c[2] * 0.11) * brightness;
    lerp3(factor, c, [grey; 3])
}

/// `EasingType.symmetricCubicBezier(0.362, 0.241)`: how the sun moves.
fn ease_sun(t: f32) -> f32 {
    cubic_bezier(t, 0.362, 0.241, 1.0 - 0.362, 1.0 - 0.241)
}

/// `EasingType.CubicBezier.apply`, with the game's four Newton steps.
fn cubic_bezier(t: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
    let curve = |p1: f32, p2: f32| (3.0 * p1 - 3.0 * p2 + 1.0, -6.0 * p1 + 3.0 * p2, 3.0 * p1);
    let (xa, xb, xc) = curve(x1, x2);
    let (ya, yb, yc) = curve(y1, y2);
    let mut s = t;
    for _ in 0..4 {
        let grad = (3.0 * xa * s + 2.0 * xb) * s + xc;
        if grad < 1e-5 {
            break;
        }
        let x = ((xa * s + xb) * s + xc) * s - t;
        s -= x / grad;
    }
    ((ya * s + yb) * s + yc) * s
}

/// Sample a looping keyframe track the way `KeyframeTrackSampler` does.
fn sample<T: Copy>(
    keys: &[(i32, T)],
    period: i32,
    ticks: f64,
    ease: fn(f32) -> f32,
    mix: fn(f32, T, T) -> T,
) -> T {
    let n = keys.len();
    if n == 1 {
        return keys[0].1;
    }
    let t = ticks.rem_euclid(period as f64);
    let (first, last) = (keys[0], keys[n - 1]);
    // the wrap-around segment, the segments between keyframes, then the
    // wrap-around again
    let segment = |i: usize| -> (f64, T, f64, T) {
        if i == 0 {
            ((last.0 - period) as f64, last.1, first.0 as f64, first.1)
        } else if i < n {
            (
                keys[i - 1].0 as f64,
                keys[i - 1].1,
                keys[i].0 as f64,
                keys[i].1,
            )
        } else {
            (last.0 as f64, last.1, (first.0 + period) as f64, first.1)
        }
    };
    let (from, a, to, b) = (0..=n)
        .map(segment)
        .find(|s| t < s.2)
        .unwrap_or_else(|| segment(n));
    if t <= from {
        a
    } else if t >= to {
        b
    } else {
        mix(ease(((t - from) / (to - from)) as f32), a, b)
    }
}

fn linear(t: f32) -> f32 {
    t
}

const DAY: i32 = 24000;
const WHITE: Rgba = [1.0, 1.0, 1.0, 1.0];
/// `ARGB.colorFromFloat` truncates to 8 bits.
const fn ch(v: u32) -> f32 {
    v as f32 / 255.0
}
const NIGHT_FOG: Rgba = [ch(15), ch(15), ch(22), 1.0];
const NIGHT_SKY: Rgba = [0.0, 0.0, 0.0, 1.0];
const NIGHT_SKY_LIGHT: Rgba = [ch(122), ch(122), 1.0, 1.0];
const NIGHT_CLOUDS: Rgba = [ch(25), ch(25), ch(38), 1.0];

const FOG_KEYS: [(i32, Rgba); 4] = [
    (133, WHITE),
    (11867, WHITE),
    (13670, NIGHT_FOG),
    (22330, NIGHT_FOG),
];
const SKY_KEYS: [(i32, Rgba); 4] = [
    (133, WHITE),
    (11867, WHITE),
    (13670, NIGHT_SKY),
    (22330, NIGHT_SKY),
];
const SKY_LIGHT_KEYS: [(i32, Rgba); 4] = [
    (730, WHITE),
    (11270, WHITE),
    (13140, NIGHT_SKY_LIGHT),
    (22860, NIGHT_SKY_LIGHT),
];
const SKY_FACTOR_KEYS: [(i32, f32); 4] = [(730, 1.0), (11270, 1.0), (13140, 0.24), (22860, 0.24)];
const CLOUD_KEYS: [(i32, Rgba); 4] = [
    (133, WHITE),
    (11867, WHITE),
    (13670, NIGHT_CLOUDS),
    (22330, NIGHT_CLOUDS),
];
const STAR_KEYS: [(i32, f32); 12] = [
    (92, 0.037),
    (627, 0.0),
    (11373, 0.0),
    (11732, 0.016),
    (11959, 0.044),
    (12399, 0.143),
    (12729, 0.258),
    (13228, 0.5),
    (22772, 0.5),
    (23032, 0.364),
    (23356, 0.225),
    (23758, 0.101),
];
/// Sunrise and sunset glow (ARGB), from `Timelines.DAY`.
const SUNRISE_KEYS: [(i32, i32); 32] = [
    (71, 1609540403),
    (310, 703969843),
    (565, 117167155),
    (730, 16770355),
    (11270, 16770355),
    (11397, 83679283),
    (11522, 268028723),
    (11690, 703969843),
    (11929, 1609540403),
    (12243, -1310226637),
    (12358, -857440717),
    (12512, -371166669),
    (12613, -153261261),
    (12732, -19242189),
    (12841, -19440589),
    (13035, -321760973),
    (13252, -1043577037),
    (13775, 918435635),
    (13888, 532362547),
    (14039, 163001139),
    (14192, 11744051),
    (21807, 11678515),
    (21961, 163001139),
    (22112, 532362547),
    (22225, 918435635),
    (22748, -1043577037),
    (22965, -321760973),
    (23159, -19440589),
    (23272, -19242189),
    (23488, -371166669),
    (23642, -857440717),
    (23757, -1310226637),
];

/// Sun angle in degrees (0 = overhead at noon, tick 6000).
pub fn sun_angle_degrees(day_time: f64) -> f32 {
    sample(
        &[(6000, 360.0f32), (6000, 0.0)],
        DAY,
        day_time,
        ease_sun,
        lerp,
    )
}

pub fn star_brightness(day_time: f64) -> f32 {
    sample(&STAR_KEYS, DAY, day_time, linear, lerp).max(0.0)
}

pub fn sunrise_color(day_time: f64) -> Rgba {
    let keys: Vec<(i32, Rgba)> = SUNRISE_KEYS
        .iter()
        .map(|&(t, c)| (t, argb(c as u32)))
        .collect();
    sample(&keys, DAY, day_time, linear, lerp4)
}

/// The moon phase (0 = full moon), from the day count.
pub fn moon_phase(day_time: f64) -> usize {
    ((day_time / DAY as f64).floor().rem_euclid(8.0)) as usize
}

/// The sky, fog and light colors of a biome, where it sets them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BiomeVisual {
    pub sky: Option<u32>,
    pub fog: Option<u32>,
    pub water_fog: Option<u32>,
    /// Multiplies the underwater view distance (swamps).
    pub water_fog_scale: Option<f32>,
}

/// Biome colors around the camera (already blended between biomes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BiomeColors {
    pub sky: Rgb,
    pub fog: Rgb,
    pub water_fog: Rgb,
    pub water_fog_scale: f32,
}

impl BiomeColors {
    /// The dimension's own colors (used where a biome sets nothing).
    pub fn dimension_default(dimension: Dimension) -> BiomeColors {
        let (sky, fog) = match dimension {
            Dimension::Overworld => (0x78A7FF, 0xC0D8FF),
            // nether biomes all set their fog; the sky isn't drawn
            Dimension::Nether => (0x000000, 0x000000),
            Dimension::End => (0x000000, 0x181318),
        };
        BiomeColors {
            sky: rgb(sky),
            fog: rgb(fog),
            water_fog: rgb(0x050533),
            water_fog_scale: 1.0,
        }
    }

    /// A biome's colors over the dimension's.
    pub fn with(self, v: &BiomeVisual) -> BiomeColors {
        BiomeColors {
            sky: v.sky.map(rgb).unwrap_or(self.sky),
            fog: v.fog.map(rgb).unwrap_or(self.fog),
            water_fog: v.water_fog.map(rgb).unwrap_or(self.water_fog),
            water_fog_scale: v.water_fog_scale.unwrap_or(self.water_fog_scale),
        }
    }
}

/// The visual attributes of the vanilla biomes (from the game's data).
pub fn vanilla_biome(name: &str) -> Option<BiomeVisual> {
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    let sky = |c: u32| BiomeVisual {
        sky: Some(c),
        ..Default::default()
    };
    let fog = |c: u32| BiomeVisual {
        fog: Some(c),
        ..Default::default()
    };
    Some(match name {
        "badlands" | "desert" | "eroded_badlands" | "savanna" | "savanna_plateau"
        | "windswept_savanna" | "wooded_badlands" => sky(0x6EB1FF),
        "bamboo_jungle" | "jungle" | "mushroom_fields" | "sparse_jungle" => sky(0x77A8FF),
        "beach" | "deep_dark" | "dripstone_caves" | "plains" | "sunflower_plains" => sky(0x78A7FF),
        "birch_forest" | "old_growth_birch_forest" => sky(0x7AA5FF),
        "cold_ocean" | "deep_cold_ocean" | "deep_frozen_ocean" | "deep_ocean" | "lush_caves"
        | "meadow" | "ocean" | "river" | "the_void" => sky(0x7BA4FF),
        "dark_forest" | "flower_forest" | "forest" => sky(0x79A6FF),
        "frozen_ocean" | "frozen_river" | "ice_spikes" | "snowy_beach" | "snowy_plains" => {
            sky(0x7FA1FF)
        }
        "frozen_peaks" | "jagged_peaks" => sky(0x859DFF),
        "grove" => sky(0x81A0FF),
        "old_growth_pine_taiga" => sky(0x7CA3FF),
        "old_growth_spruce_taiga" | "taiga" => sky(0x7DA3FF),
        "snowy_slopes" => sky(0x829FFF),
        "snowy_taiga" => sky(0x839EFF),
        "stony_peaks" => sky(0x76A8FF),
        "stony_shore" | "windswept_forest" | "windswept_gravelly_hills" | "windswept_hills" => {
            sky(0x7DA2FF)
        }
        "cherry_grove" => BiomeVisual {
            sky: Some(0x7BA4FF),
            water_fog: Some(0x5DB7EF),
            ..Default::default()
        },
        "lukewarm_ocean" | "deep_lukewarm_ocean" => BiomeVisual {
            sky: Some(0x7BA4FF),
            water_fog: Some(0x041633),
            ..Default::default()
        },
        "warm_ocean" => BiomeVisual {
            sky: Some(0x7BA4FF),
            water_fog: Some(0x041F33),
            ..Default::default()
        },
        "mangrove_swamp" => BiomeVisual {
            sky: Some(0x78A7FF),
            fog: Some(0xC0D8FF),
            water_fog: Some(0x4D7A60),
            water_fog_scale: Some(0.85),
        },
        "swamp" => BiomeVisual {
            sky: Some(0x78A7FF),
            water_fog: Some(0x232317),
            water_fog_scale: Some(0.85),
            ..Default::default()
        },
        "pale_garden" => BiomeVisual {
            sky: Some(0xB9B9B9),
            fog: Some(0x817770),
            water_fog: Some(0x556980),
            water_fog_scale: None,
        },
        "nether_wastes" => fog(0x330808),
        "basalt_deltas" => fog(0x685F70),
        "crimson_forest" => fog(0x330303),
        "soul_sand_valley" => fog(0x1B4745),
        "warped_forest" => fog(0x1A051A),
        "the_end" | "end_barrens" | "end_highlands" | "end_midlands" | "small_end_islands" => {
            BiomeVisual::default()
        }
        _ => return None,
    })
}

/// Blend per-position values with the game's Gaussian kernel
/// (`GaussianSampler`) around `pos` (in biome cells, 4 blocks each).
pub fn gaussian_sample(
    pos: [f64; 3],
    mut get: impl FnMut(i32, i32, i32) -> BiomeColors,
) -> BiomeColors {
    const K: [f64; 7] = [0.0, 1.0, 4.0, 6.0, 4.0, 1.0, 0.0];
    let p = [pos[0] - 0.5, pos[1] - 0.5, pos[2] - 0.5];
    let base = [p[0].floor(), p[1].floor(), p[2].floor()];
    let f = [p[0] - base[0], p[1] - base[1], p[2] - base[2]];
    let w = |i: usize, f: f64| K[i + 1] + (K[i] - K[i + 1]) * f;
    let mut total = 0.0;
    let mut acc = [0.0f64; 10];
    for iz in 0..6 {
        let wz = w(iz, f[2]);
        for ix in 0..6 {
            let wx = w(ix, f[0]);
            for iy in 0..6 {
                let weight = wx * w(iy, f[1]) * wz;
                if weight == 0.0 {
                    continue;
                }
                let c = get(
                    base[0] as i32 - 2 + ix as i32,
                    base[1] as i32 - 2 + iy as i32,
                    base[2] as i32 - 2 + iz as i32,
                );
                total += weight;
                for (i, v) in c
                    .sky
                    .iter()
                    .chain(&c.fog)
                    .chain(&c.water_fog)
                    .chain(std::iter::once(&c.water_fog_scale))
                    .enumerate()
                {
                    acc[i] += *v as f64 * weight;
                }
            }
        }
    }
    let v = |i: usize| (acc[i] / total.max(1e-9)) as f32;
    BiomeColors {
        sky: [v(0), v(1), v(2)],
        fog: [v(3), v(4), v(5)],
        water_fog: [v(6), v(7), v(8)],
        water_fog_scale: v(9),
    }
}

/// What the view needs to know about the camera and the world.
#[derive(Clone, Copy, Debug)]
pub struct SkyInput {
    pub dimension: Dimension,
    /// Day time in ticks, including the day count (for the moon).
    pub day_time: f64,
    pub rain: f32,
    /// Thunder before it's scaled by the rain (as the server sends it).
    pub thunder: f32,
    /// Camera forward vector.
    pub look: Vec3,
    /// Render distance in chunks.
    pub render_distance: i32,
    pub camera_y: f64,
    pub min_y: i32,
    pub is_flat: bool,
    pub fluid: Option<CameraFluid>,
    /// 0-1, how long the camera has been underwater (`getWaterVision`).
    pub water_vision: f32,
    pub biome: BiomeColors,
    /// Rain fog amount (rain × sky light at the camera, smoothed).
    pub rain_fog: f32,
    /// How far clouds are drawn (blocks).
    pub cloud_range: f32,
}

/// Inputs to the lightmap shader.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lightmap {
    pub sky_factor: f32,
    pub sky_color: Rgb,
    /// The dimension's ambient light (0 overworld, 0.1 nether, 0.25 end).
    pub ambient: f32,
}

/// Everything about the sky for one frame.
#[derive(Clone, Debug)]
pub struct Sky {
    pub skybox: Skybox,
    /// The sky disc's color (straight up).
    pub sky: Rgb,
    /// Fog and horizon color.
    pub fog: Rgb,
    /// Distance over which the sky disc fades into the fog.
    pub sky_end: f32,
    /// Spherical (environmental) fog start and end.
    pub env_fog: [f32; 2],
    /// Cylindrical render distance fog start and end.
    pub rd_fog: [f32; 2],
    pub cloud_end: f32,
    /// Radians.
    pub sun_angle: f32,
    pub moon_angle: f32,
    pub star_angle: f32,
    pub moon_phase: usize,
    pub star_brightness: f32,
    /// Sun and moon opacity (rain hides them).
    pub celestial_alpha: f32,
    pub sunrise: Rgba,
    /// Cloud color (alpha included) and height, where there are clouds.
    pub clouds: Option<(Rgba, f32)>,
    /// The camera is below the horizon: the lower sky is dark.
    pub dark_disc: bool,
    pub light: Lightmap,
}

impl Sky {
    /// Where the sun is, as a unit vector (rises in the east, +x).
    pub fn sun_direction(&self) -> Vec3 {
        Vec3::new(-self.sun_angle.sin(), self.sun_angle.cos(), 0.0)
    }
}

/// Work out the sky like the game does for this frame.
pub fn compute(i: &SkyInput) -> Sky {
    let rd = (i.render_distance.max(2) * 16) as f32;
    let overworld = i.dimension == Dimension::Overworld;
    let t = i.day_time;
    let thunder = (i.thunder * i.rain).clamp(0.0, 1.0);
    let rain = i.rain.clamp(0.0, 1.0);
    let rain_only = rain - thunder;

    // ---- attributes: dimension and biome, then the day, then weather ----
    let mut sky = i.biome.sky;
    let mut fog = i.biome.fog;
    let mut clouds: Rgba = if overworld {
        argb(0xCCFFFFFF)
    } else {
        [0.0; 4]
    };
    let mut sky_light = match i.dimension {
        Dimension::Overworld => [1.0; 3],
        Dimension::Nether => rgb(0x7A7AFF),
        Dimension::End => rgb(0xE580FF),
    };
    let mut sky_factor = if overworld { 1.0 } else { 0.0 };
    let ambient = match i.dimension {
        Dimension::Overworld => 0.0,
        Dimension::Nether => 0.1,
        Dimension::End => 0.25,
    };
    let (mut sun, mut stars, mut sunrise) = (0.0f32, 0.0f32, [0.0f32; 4]);
    if overworld {
        sun = sun_angle_degrees(t);
        let m = sample(&FOG_KEYS, DAY, t, linear, lerp4);
        fog = mul3(fog, [m[0], m[1], m[2]]);
        let m = sample(&SKY_KEYS, DAY, t, linear, lerp4);
        sky = mul3(sky, [m[0], m[1], m[2]]);
        let m = sample(&SKY_LIGHT_KEYS, DAY, t, linear, lerp4);
        sky_light = mul3(sky_light, [m[0], m[1], m[2]]);
        sky_factor *= sample(&SKY_FACTOR_KEYS, DAY, t, linear, lerp);
        sunrise = sunrise_color(t);
        stars = star_brightness(t);
        clouds = mul4(clouds, sample(&CLOUD_KEYS, DAY, t, linear, lerp4));
    }
    // `WeatherAttributes`: rain, then thunder
    for (w, gray_sky, gray_clouds, fog_mul, alpha) in [
        (
            rain_only,
            (0.6, 0.75),
            (0.24, 0.5),
            [ch(127), ch(127), ch(153)],
            ch(79),
        ),
        (
            thunder,
            (0.24, 0.94),
            (0.095, 0.94),
            [ch(63), ch(63), ch(76)],
            ch(134),
        ),
    ] {
        if w <= 0.0 {
            continue;
        }
        sky = lerp3(w, sky, blend_to_gray(sky, gray_sky.0, gray_sky.1));
        fog = lerp3(w, fog, mul3(fog, fog_mul));
        let c = blend_to_gray(
            [clouds[0], clouds[1], clouds[2]],
            gray_clouds.0,
            gray_clouds.1,
        );
        clouds = lerp4(w, clouds, [c[0], c[1], c[2], clouds[3]]);
        let night = [NIGHT_SKY_LIGHT[0], NIGHT_SKY_LIGHT[1], NIGHT_SKY_LIGHT[2]];
        sky_light = lerp3(w, sky_light, lerp3(alpha, sky_light, night));
        sky_factor = lerp(w, sky_factor, lerp(alpha, sky_factor, 0.24));
        stars = lerp(w, stars, 0.0);
        let s = mul3([sunrise[0], sunrise[1], sunrise[2]], fog_mul);
        sunrise = lerp4(w, sunrise, [s[0], s[1], s[2], sunrise[3]]);
    }
    let sun_angle = sun.to_radians();

    // ---- fog ----
    let mut skybox = match i.dimension {
        Dimension::Overworld => Skybox::Overworld,
        Dimension::End => Skybox::End,
        Dimension::Nether => Skybox::None,
    };
    let rd_fog = [rd - (rd / 10.0).clamp(4.0, 64.0), rd];
    let (mut fog_color, env_fog, sky_end, cloud_end) = match i.fluid {
        Some(CameraFluid::Lava) => {
            skybox = Skybox::None;
            (rgb(0x991A00), [0.25, 1.0], 1.0, 1.0)
        }
        Some(CameraFluid::Water) => {
            let end = 96.0 * i.biome.water_fog_scale * i.water_vision.max(0.25);
            (i.biome.water_fog, [-8.0, end], end, end)
        }
        None => {
            let (start, end) = if i.dimension == Dimension::Nether {
                (10.0, 96.0)
            } else {
                (0.0, 1024.0)
            };
            let start = start - 160.0 * i.rain_fog;
            let end = f32::max(f32::min(96.0, end), end - 256.0 * i.rain_fog);
            // looking towards a sunrise or sunset tints the fog
            let mut c = fog;
            if i.render_distance >= 4 {
                let side = if sun_angle.sin() > 0.0 { -1.0 } else { 1.0 };
                let d = i.look.x * side;
                if d > 0.0 && sunrise[3] > 0.0 {
                    c = lerp3(d * sunrise[3], c, [sunrise[0], sunrise[1], sunrise[2]]);
                }
            }
            // mixed with the sky, more at short render distances
            let mut s = sky;
            if rain > 0.0 {
                s = mul3(s, [1.0 - rain * 0.5, 1.0 - rain * 0.5, 1.0 - rain * 0.4]);
            }
            if thunder > 0.0 {
                s = mul3(s, [1.0 - thunder * 0.5; 3]);
            }
            let f = (512.0f32 / 16.0).min(i.render_distance as f32);
            let k = lerp((f / 32.0).clamp(0.0, 1.0), 0.25, 1.0);
            let c = lerp3(1.0 - k.powf(0.25), c, s);
            (c, [start, end], rd.min(512.0), i.cloud_range.min(2048.0))
        }
    };
    // the void darkens everything near the bottom of the world
    let onset = if i.is_flat { 1.0 } else { 32.0 };
    let dark = ((onset + i.min_y as f32 - i.camera_y as f32) / onset).clamp(0.0, 1.0);
    if dark > 0.0 && i.fluid != Some(CameraFluid::Lava) {
        let k = (1.0 - dark) * (1.0 - dark);
        fog_color = [fog_color[0] * k, fog_color[1] * k, fog_color[2] * k];
    }
    if i.fluid == Some(CameraFluid::Water) {
        let m = fog_color[0].max(fog_color[1]).max(fog_color[2]);
        if fog_color.iter().all(|&c| c != 0.0) {
            fog_color = lerp3(i.water_vision, fog_color, fog_color.map(|c| c / m));
        }
    }
    let horizon = if i.is_flat { i.min_y as f64 } else { 63.0 };
    Sky {
        skybox,
        sky,
        fog: fog_color,
        sky_end,
        env_fog,
        rd_fog,
        cloud_end,
        sun_angle,
        moon_angle: sun_angle + PI,
        star_angle: sun_angle,
        moon_phase: moon_phase(t),
        star_brightness: stars,
        celestial_alpha: 1.0 - rain,
        sunrise,
        clouds: (clouds[3] > 0.0 && skybox == Skybox::Overworld).then_some((clouds, 192.33)),
        dark_disc: skybox == Skybox::Overworld && i.camera_y - horizon < 0.0,
        light: Lightmap {
            sky_factor,
            sky_color: sky_light,
            ambient,
        },
    }
}

/// `LocalPlayer.getWaterVision` from the time spent underwater (ticks).
pub fn water_vision(ticks: f32) -> f32 {
    if ticks >= 600.0 {
        return 1.0;
    }
    let a = (ticks / 100.0).clamp(0.0, 1.0);
    let b = if ticks < 100.0 {
        0.0
    } else {
        ((ticks - 100.0) / 500.0).clamp(0.0, 1.0)
    };
    a * 0.6 + b * 0.399_999_98
}

/// Sun, moon and end sky images, and the cloud pattern.
pub struct SkyTextures {
    pub sun: image::RgbaImage,
    /// The moon phases in the game's order (full moon first).
    pub moon: Vec<image::RgbaImage>,
    pub end_sky: image::RgbaImage,
    pub clouds: super::clouds::CloudGrid,
}

const MOON_PHASES: [&str; 8] = [
    "full_moon",
    "waning_gibbous",
    "third_quarter",
    "waning_crescent",
    "new_moon",
    "waxing_crescent",
    "first_quarter",
    "waxing_gibbous",
];

impl SkyTextures {
    /// The game's textures, with Basalt's own for any that are missing.
    pub fn from_pack(pack: &super::assets::ResourcePack) -> SkyTextures {
        let own = SkyTextures::procedural();
        let moon: Option<Vec<_>> = MOON_PHASES
            .iter()
            .map(|p| pack.image(&format!("environment/celestial/moon/{p}")))
            .collect();
        SkyTextures {
            sun: pack.image("environment/celestial/sun").unwrap_or(own.sun),
            moon: moon.unwrap_or(own.moon),
            end_sky: pack.image("environment/end_sky").unwrap_or(own.end_sky),
            clouds: pack
                .image("environment/clouds")
                .and_then(|i| super::clouds::CloudGrid::from_image(&i))
                .unwrap_or(own.clouds),
        }
    }

    /// Drawn by Basalt, for when there are no game textures: a bright
    /// square sun with a soft edge, a grey moon that shows its phase.
    pub fn procedural() -> SkyTextures {
        use image::{Rgba, RgbaImage};
        let sun = RgbaImage::from_fn(32, 32, |x, y| {
            let d = (x as f32 - 15.5).abs().max((y as f32 - 15.5).abs());
            if d < 6.0 {
                Rgba([255, 255, 235, 255])
            } else if d < 8.0 {
                Rgba([255, 250, 190, 255])
            } else if d < 9.0 {
                Rgba([255, 240, 150, 140])
            } else if d < 10.0 {
                Rgba([255, 230, 130, 60])
            } else {
                Rgba([0, 0, 0, 0])
            }
        });
        let moon = (0..8)
            .map(|phase: u32| {
                // waning loses the right side first, waxing grows from it
                let lit = |x: u32| -> bool {
                    let u = (x as f32 + 0.5) / 8.0 - 1.0; // -1..1 across the face
                    match phase {
                        0 => true,
                        4 => false,
                        1..=3 => u < 1.0 - 0.5 * phase as f32,
                        _ => u > 1.0 - 0.5 * (phase - 4) as f32,
                    }
                };
                RgbaImage::from_fn(32, 32, |x, y| {
                    if !(8..24).contains(&x) || !(8..24).contains(&y) {
                        return Rgba([0, 0, 0, 0]);
                    }
                    let crater = matches!(
                        (x - 8, y - 8),
                        (3..=5, 4..=5) | (10..=11, 9..=11) | (5, 11) | (12, 3)
                    );
                    let base = if crater { 175 } else { 210 };
                    if lit(x - 8) {
                        Rgba([base, base, base + 12, 255])
                    } else {
                        Rgba([28, 28, 36, 255])
                    }
                })
            })
            .collect();
        let end_sky = RgbaImage::from_fn(16, 16, |x, y| {
            let h = (x.wrapping_mul(73_856_093) ^ y.wrapping_mul(19_349_663)) % 64;
            let v = (180 + h) as u8;
            Rgba([v, v, v, 255])
        });
        SkyTextures {
            sun,
            moon,
            end_sky,
            clouds: super::clouds::CloudGrid::procedural(),
        }
    }
}

/// java.util.Random, for the star field.
struct JavaRandom(u64);

impl JavaRandom {
    const MASK: u64 = (1 << 48) - 1;

    fn new(seed: i64) -> JavaRandom {
        JavaRandom((seed as u64 ^ 0x5DEECE66D) & Self::MASK)
    }

    fn next(&mut self, bits: u32) -> i32 {
        self.0 = (self.0.wrapping_mul(0x5DEECE66D).wrapping_add(0xB)) & Self::MASK;
        (self.0 >> (48 - bits)) as i32
    }

    fn next_float(&mut self) -> f32 {
        self.next(24) as f32 / (1u32 << 24) as f32
    }

    fn next_double(&mut self) -> f64 {
        let hi = self.next(26) as i64;
        let lo = self.next(27) as i64;
        ((hi << 27) + lo) as f64 * (1.0 / (1u64 << 53) as f64)
    }
}

/// The star field (`SkyRenderer.buildStars`): quads 100 blocks out, four
/// corners each, in the sky's own frame.
pub fn star_quads() -> Vec<[Vec3; 4]> {
    let mut r = JavaRandom::new(10842);
    let mut out = Vec::with_capacity(1500);
    for _ in 0..1500 {
        let x = r.next_float() * 2.0 - 1.0;
        let y = r.next_float() * 2.0 - 1.0;
        let z = r.next_float() * 2.0 - 1.0;
        let size = 0.15 + r.next_float() * 0.1;
        let len2 = x * x + y * y + z * z;
        if len2 <= 0.010_000_001 || len2 >= 1.0 {
            continue;
        }
        let pos = Vec3::new(x, y, z).normalize() * 100.0;
        let angle = (r.next_double() * PI as f64 * 2.0) as f32;
        // JOML rotateTowards(-pos, up) then rotateZ(-angle)
        let dir = (-pos).normalize();
        let left = Vec3::Y.cross(dir).normalize();
        let up = dir.cross(left);
        let (s, c) = (-angle).sin_cos();
        let corner = |a: f32, b: f32| {
            let (u, v) = (a * c - b * s, a * s + b * c);
            left * u + up * v + pos
        };
        let q = [
            corner(size, -size),
            corner(size, size),
            corner(-size, size),
            corner(-size, -size),
        ];
        if q.iter().all(|p| p.is_finite()) {
            out.push(q);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32, eps: f32) -> bool {
        (a - b).abs() <= eps
    }

    fn input(day_time: f64) -> SkyInput {
        SkyInput {
            dimension: Dimension::Overworld,
            day_time,
            rain: 0.0,
            thunder: 0.0,
            look: Vec3::Z,
            render_distance: 12,
            camera_y: 80.0,
            min_y: -64,
            is_flat: false,
            fluid: None,
            water_vision: 0.0,
            biome: BiomeColors::dimension_default(Dimension::Overworld),
            rain_fog: 0.0,
            cloud_range: 512.0,
        }
    }

    #[test]
    fn the_sun_follows_the_day() {
        assert!(close(sun_angle_degrees(6000.0), 0.0, 1e-3));
        assert!(close(sun_angle_degrees(18000.0), 180.0, 0.01));
        // sunrise is past 270 degrees (east), sunset before 90 (west)
        let rise = sun_angle_degrees(0.0);
        let set = sun_angle_degrees(12000.0);
        assert!(rise > 270.0 && rise < 300.0, "{rise}");
        assert!(close(rise + set, 360.0, 0.01), "{rise} {set}");
        let sky = compute(&input(0.0));
        let d = sky.sun_direction();
        assert!(d.x > 0.85 && d.y.abs() < 0.5, "{d}");
        let d = compute(&input(6000.0)).sun_direction();
        assert!(close(d.y, 1.0, 1e-4));
        // continuous across the wrap at noon
        assert!(sun_angle_degrees(5999.0) > 359.9);
        assert!(sun_angle_degrees(6001.0) < 0.1);
    }

    #[test]
    fn day_and_night_colors() {
        let noon = compute(&input(6000.0));
        assert_eq!(noon.sky, rgb(0x78A7FF));
        assert_eq!(noon.light.sky_factor, 1.0);
        assert_eq!(noon.star_brightness, 0.0);
        assert_eq!(noon.light.sky_color, [1.0; 3]);
        let night = compute(&input(18000.0));
        assert_eq!(night.sky, [0.0; 3]);
        assert!(close(night.light.sky_factor, 0.24, 1e-6));
        assert!(close(night.star_brightness, 0.5, 1e-6));
        assert!(night.fog[2] < 0.1);
        // halfway through dusk
        let dusk = compute(&input(12768.5));
        assert!(close(dusk.sky[2], 0.5, 0.01), "{:?}", dusk.sky);
        assert_eq!(moon_phase(18000.0), 0);
        assert_eq!(moon_phase(24000.0 * 3.0 + 10.0), 3);
        assert_eq!(moon_phase(24000.0 * 9.0), 1);
    }

    #[test]
    fn sunset_glow_matches_the_keyframes() {
        let c = sunrise_color(12841.0);
        let want = argb(-19440589i32 as u32);
        for k in 0..4 {
            assert!(close(c[k], want[k], 1e-6));
        }
        // between two keyframes
        let a = argb(-19242189i32 as u32);
        let b = argb(-19440589i32 as u32);
        let mid = sunrise_color((12732.0 + 12841.0) / 2.0);
        assert!(close(mid[1], (a[1] + b[1]) / 2.0, 1e-5));
        // wraps from the last keyframe to the first
        let late = sunrise_color(23900.0);
        let early = sunrise_color(-100.0);
        assert_eq!(late, early);
        assert_eq!(sunrise_color(6000.0)[3], 0.0);
    }

    #[test]
    fn weather_darkens() {
        let mut i = input(6000.0);
        i.rain = 1.0;
        let rain = compute(&i);
        assert!(rain.sky[2] < 0.6);
        assert_eq!(rain.star_brightness, 0.0);
        assert_eq!(rain.celestial_alpha, 0.0);
        i.thunder = 1.0;
        let storm = compute(&i);
        assert!(storm.fog[0] < rain.fog[0]);
        assert!(storm.light.sky_factor < rain.light.sky_factor);
    }

    #[test]
    fn fog_distances() {
        let s = compute(&input(6000.0));
        assert_eq!(s.rd_fog, [192.0 - 19.2, 192.0]);
        assert_eq!(s.env_fog, [0.0, 1024.0]);
        assert_eq!(s.sky_end, 192.0);
        let mut i = input(6000.0);
        i.dimension = Dimension::Nether;
        i.biome = BiomeColors::dimension_default(Dimension::Nether)
            .with(&vanilla_biome("minecraft:soul_sand_valley").unwrap());
        let n = compute(&i);
        assert_eq!(n.skybox, Skybox::None);
        assert_eq!(n.env_fog, [10.0, 96.0]);
        assert!(n.fog[1] > n.fog[0]);
        assert_eq!(n.light.ambient, 0.1);
        i.fluid = Some(CameraFluid::Lava);
        assert_eq!(compute(&i).env_fog, [0.25, 1.0]);
        let mut w = input(6000.0);
        w.fluid = Some(CameraFluid::Water);
        w.water_vision = 1.0;
        let w = compute(&w);
        assert_eq!(w.env_fog, [-8.0, 96.0]);
        // the deep water color is lifted to full brightness
        assert!(close(w.fog[2], 1.0, 1e-6));
    }

    #[test]
    fn below_the_horizon() {
        let mut i = input(6000.0);
        i.camera_y = 40.0;
        assert!(compute(&i).dark_disc);
        i.is_flat = true;
        assert!(!compute(&i).dark_disc);
        i.camera_y = -70.0;
        assert!(compute(&i).dark_disc);
        // and the void swallows the fog
        assert_eq!(compute(&i).fog, [0.0; 3]);
    }

    #[test]
    fn biome_blending() {
        let plains = BiomeColors::dimension_default(Dimension::Overworld);
        let desert = plains.with(&vanilla_biome("desert").unwrap());
        let same = gaussian_sample([10.3, 16.0, -4.7], |_, _, _| desert);
        assert!(close(same.sky[0], desert.sky[0], 1e-6));
        // half and half across the middle of the kernel
        let mixed = gaussian_sample(
            [1.0, 16.0, 0.5],
            |x, _, _| if x < 1 { plains } else { desert },
        );
        let want = (plains.sky[0] + desert.sky[0]) / 2.0;
        assert!(close(mixed.sky[0], want, 1e-6), "{} {}", mixed.sky[0], want);
        assert!(vanilla_biome("minecraft:not_a_biome").is_none());
    }

    #[test]
    fn stars_match_the_game() {
        // checked against java.util.Random on a JVM
        let mut r = JavaRandom::new(10842);
        assert!(close(r.next_float(), 0.129_877_03, 1e-7));
        let stars = star_quads();
        assert_eq!(stars.len(), 780);
        for q in &stars {
            let c = (q[0] + q[2]) * 0.5;
            assert!(close(c.length(), 100.0, 1e-2));
            let size = (q[0] - q[1]).length();
            assert!((0.29..=0.51).contains(&size), "{size}");
        }
        let first = (stars[0][0] + stars[0][2]) * 0.5;
        let want = Vec3::new(-0.333_768_96, 0.438_317_66, 0.298_990_96).normalize() * 100.0;
        assert!((first - want).length() < 1e-3, "{first}");
        assert!(close(
            (stars[0][0] - stars[0][1]).length(),
            2.0 * 0.150_184_26,
            1e-5
        ));
    }

    #[test]
    fn water_vision_ramps() {
        assert_eq!(water_vision(0.0), 0.0);
        assert!(close(water_vision(100.0), 0.6, 1e-6));
        assert_eq!(water_vision(600.0), 1.0);
    }
}
