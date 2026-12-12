//! Textured models for players and humanoid mobs (zombies, skeletons...),
//! rebuilt from vanilla's model layouts and the entity textures of the
//! client jar.
//!
//! Entity textures are cut into 16×16 tiles so they fit the same texture
//! array as the blocks; faces that cross a tile edge are split.

use std::collections::{HashMap, HashSet};

use super::{
    assets::ResourcePack,
    chest::{Cube, corners, face_uv},
    mesh::Vertex,
    model::{Dir, TEX_SIZE, TextureSet},
};

/// Stay below the texture layers every GPU we support has (blocks use
/// about 1400; models are skipped if they would go over).
const MAX_LAYERS: usize = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Head,
    Body,
    RightArm,
    LeftArm,
    RightLeg,
    LeftLeg,
}

#[derive(Clone, Copy, Debug)]
struct Face {
    /// Corners in model space (pixels, y down like vanilla's models).
    pos: [[f32; 3]; 4],
    /// Texture coordinates inside the tile's layer (0..1).
    uv: [[f32; 2]; 4],
    layer: u32,
    part: Part,
}

#[derive(Clone, Debug)]
pub struct EntityModel {
    faces: Vec<Face>,
    pivots: [[f32; 3]; 6],
    /// Arms held out in front (zombies).
    arms_forward: bool,
    scale: f32,
}

/// How an entity is posed this frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct Pose {
    /// Body yaw in degrees (Minecraft convention: 0 = south).
    pub yaw: f32,
    /// Head pitch in degrees (positive = looking down).
    pub head_pitch: f32,
    /// Walk animation: how far the limbs have swung, and how strongly (0..1).
    pub limb_swing: f32,
    pub limb_amount: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    /// 64×64 player skin (wide or slim arms) with its second layer.
    Player { slim: bool },
    /// Vanilla's plain humanoid mesh: the left limbs mirror the right ones.
    Humanoid,
    /// Drowned: like players, separate left limbs on a 64×64 texture.
    Drowned,
    /// Skeletons: thin limbs on a 64×32 texture.
    Skeleton,
}

/// One box of a model in vanilla's terms (`texOffs(..).addBox(..)`).
struct CubeDef {
    part: Part,
    tex: [f32; 2],
    from: [f32; 3],
    size: [f32; 3],
    inflate: f32,
    mirror: bool,
}

fn cube_defs(shape: Shape) -> Vec<CubeDef> {
    use Part::*;
    let d =
        |part, tex: [f32; 2], from: [f32; 3], size: [f32; 3], inflate: f32, mirror: bool| CubeDef {
            part,
            tex,
            from,
            size,
            inflate,
            mirror,
        };
    let head = [-4.0, -8.0, -4.0];
    let cube = [8.0, 8.0, 8.0];
    let mut v = vec![
        d(Head, [0.0, 0.0], head, cube, 0.0, false),
        d(Head, [32.0, 0.0], head, cube, 0.5, false),
        d(
            Body,
            [16.0, 16.0],
            [-4.0, 0.0, -2.0],
            [8.0, 12.0, 4.0],
            0.0,
            false,
        ),
    ];
    let limb = [4.0, 12.0, 4.0];
    let arm = [-3.0, -2.0, -2.0];
    let left_arm = [-1.0, -2.0, -2.0];
    let leg = [-2.0, 0.0, -2.0];
    match shape {
        Shape::Player { slim } => {
            let (rx, arm_size) = if slim {
                (-2.0, [3.0, 12.0, 4.0])
            } else {
                (-3.0, limb)
            };
            let right = [rx, -2.0, -2.0];
            v.extend([
                d(
                    Body,
                    [16.0, 32.0],
                    [-4.0, 0.0, -2.0],
                    [8.0, 12.0, 4.0],
                    0.25,
                    false,
                ),
                d(RightArm, [40.0, 16.0], right, arm_size, 0.0, false),
                d(RightArm, [40.0, 32.0], right, arm_size, 0.25, false),
                d(LeftArm, [32.0, 48.0], left_arm, arm_size, 0.0, false),
                d(LeftArm, [48.0, 48.0], left_arm, arm_size, 0.25, false),
                d(RightLeg, [0.0, 16.0], leg, limb, 0.0, false),
                d(RightLeg, [0.0, 32.0], leg, limb, 0.25, false),
                d(LeftLeg, [16.0, 48.0], leg, limb, 0.0, false),
                d(LeftLeg, [0.0, 48.0], leg, limb, 0.25, false),
            ]);
        }
        Shape::Humanoid => v.extend([
            d(RightArm, [40.0, 16.0], arm, limb, 0.0, false),
            d(LeftArm, [40.0, 16.0], left_arm, limb, 0.0, true),
            d(RightLeg, [0.0, 16.0], leg, limb, 0.0, false),
            d(LeftLeg, [0.0, 16.0], leg, limb, 0.0, true),
        ]),
        Shape::Drowned => v.extend([
            d(RightArm, [40.0, 16.0], arm, limb, 0.0, false),
            d(LeftArm, [32.0, 48.0], left_arm, limb, 0.0, false),
            d(RightLeg, [0.0, 16.0], leg, limb, 0.0, false),
            d(LeftLeg, [16.0, 48.0], leg, limb, 0.0, false),
        ]),
        Shape::Skeleton => {
            let thin = [2.0, 12.0, 2.0];
            v.extend([
                d(RightArm, [40.0, 16.0], [-1.0, -2.0, -1.0], thin, 0.0, false),
                d(LeftArm, [40.0, 16.0], [-1.0, -2.0, -1.0], thin, 0.0, true),
                d(RightLeg, [0.0, 16.0], [-1.0, 0.0, -1.0], thin, 0.0, false),
                d(LeftLeg, [0.0, 16.0], [-1.0, 0.0, -1.0], thin, 0.0, true),
            ]);
        }
    }
    v
}

/// Where each part's pivot is (vanilla's `PartPose.offset`), by the
/// model's base shape.
fn pivots(shape: Shape) -> [[f32; 3]; 6] {
    let arm_y = if matches!(shape, Shape::Player { slim: true }) {
        2.5
    } else {
        2.0
    };
    let leg_x = if shape == Shape::Skeleton { 2.0 } else { 1.9 };
    [
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 0.0],
        [-5.0, arm_y, 0.0],
        [5.0, arm_y, 0.0],
        [-leg_x, 12.0, 0.0],
        [leg_x, 12.0, 0.0],
    ]
}

fn part_index(p: Part) -> usize {
    match p {
        Part::Head => 0,
        Part::Body => 1,
        Part::RightArm => 2,
        Part::LeftArm => 3,
        Part::RightLeg => 4,
        Part::LeftLeg => 5,
    }
}

fn mirror_dir(d: Dir) -> Dir {
    match d {
        Dir::West => Dir::East,
        Dir::East => Dir::West,
        other => other,
    }
}

/// A face before it is cut into tiles: texture coordinates are in the
/// texture's 64-wide pixel space.
struct RawFace {
    pos: [[f32; 3]; 4],
    uv: [[f32; 2]; 4],
    texture: usize,
    part: Part,
}

/// The 16-pixel tiles a texture rectangle touches.
fn tiles(u0: f32, u1: f32, v0: f32, v1: f32) -> impl Iterator<Item = (u32, u32)> {
    let first = |a: f32| (a / 16.0).floor().max(0.0) as u32;
    let end = |b: f32| ((b / 16.0).ceil() as u32).max(1);
    let (tx0, tx1, ty0, ty1) = (first(u0), end(u1), first(v0), end(v1));
    (ty0..ty1).flat_map(move |ty| (tx0..tx1).map(move |tx| (tx, ty)))
}

fn tile_key(texture: &str, tx: u32, ty: u32) -> String {
    format!("{texture}@{tx},{ty}")
}

fn bounds(uv: &[[f32; 2]; 4]) -> (f32, f32, f32, f32) {
    let u0 = uv.iter().map(|t| t[0]).fold(f32::MAX, f32::min);
    let u1 = uv.iter().map(|t| t[0]).fold(f32::MIN, f32::max);
    let v0 = uv.iter().map(|t| t[1]).fold(f32::MAX, f32::min);
    let v1 = uv.iter().map(|t| t[1]).fold(f32::MIN, f32::max);
    (u0, u1, v0, v1)
}

/// Bake one model from its layers (shape, texture, extra inflation).
/// `None` if a texture is missing or the texture budget is used up.
fn build(
    pack: &ResourcePack,
    textures: &mut TextureSet,
    layers: &[(Shape, &str, f32)],
    arms_forward: bool,
    scale: f32,
) -> Option<EntityModel> {
    let images: Vec<image::RgbaImage> = layers
        .iter()
        .map(|l| pack.image(l.1))
        .collect::<Option<_>>()?;
    let base = layers.first()?.0;
    let piv = pivots(base);
    let mut raw = Vec::new();
    for (li, &(shape, _, deform)) in layers.iter().enumerate() {
        let img = &images[li];
        if img.width() < 64 {
            return None;
        }
        // layouts are in 64-wide pixels; HD textures are scaled down
        let tex_h = img.height() as f32 * 64.0 / img.width() as f32;
        for def in cube_defs(shape) {
            let cube = Cube {
                from: def.from,
                size: def.size,
                tex: def.tex,
            };
            let to = [
                def.from[0] + def.size[0],
                def.from[1] + def.size[1],
                def.from[2] + def.size[2],
            ];
            let p = piv[part_index(def.part)];
            let g = def.inflate + deform;
            for dir in Dir::ALL {
                let plain = corners(dir, def.from, to);
                // vanilla's mirror() swaps the box's x sides for texturing
                let uv = plain.map(|q| {
                    if def.mirror {
                        let mx = def.from[0] + to[0] - q[0];
                        face_uv(&cube, mirror_dir(dir), [mx, q[1], q[2]])
                    } else {
                        face_uv(&cube, dir, q)
                    }
                });
                let (u0, u1, v0, v1) = bounds(&uv);
                if u1 - u0 < 0.5 || v1 - v0 < 0.5 || u0 < 0.0 || v0 < 0.0 {
                    continue;
                }
                if u1 > 64.0 + 1e-3 || v1 > tex_h + 1e-3 {
                    continue;
                }
                // inflated corners, moved out to the part's pivot
                let pos = plain.map(|q| {
                    let mut out = [0.0; 3];
                    for a in 0..3 {
                        let at_min = (q[a] - def.from[a]).abs() < 1e-4;
                        out[a] = if at_min { def.from[a] - g } else { to[a] + g } + p[a];
                    }
                    out
                });
                raw.push(RawFace {
                    pos,
                    uv,
                    texture: li,
                    part: def.part,
                });
            }
        }
    }
    // the tiles this model needs, and whether they still fit
    let mut needed = HashSet::new();
    for f in &raw {
        let (u0, u1, v0, v1) = bounds(&f.uv);
        for (tx, ty) in tiles(u0, u1, v0, v1) {
            let key = tile_key(layers[f.texture].1, tx, ty);
            if textures.index_of(&key).is_none() {
                needed.insert(key);
            }
        }
    }
    if textures.layers.len() + needed.len() > MAX_LAYERS {
        return None;
    }
    let mut faces = Vec::new();
    for f in &raw {
        let name = layers[f.texture].1;
        let img = &images[f.texture];
        let px = img.width() / 64;
        let (u0, u1, v0, v1) = bounds(&f.uv);
        // which corner sits at which end of the rectangle
        let side: [(bool, bool); 4] =
            f.uv.map(|t| (t[0] > (u0 + u1) / 2.0, t[1] > (v0 + v1) / 2.0));
        let corner = |s: bool, t: bool| {
            let i = side.iter().position(|&c| c == (s, t)).unwrap_or(0);
            f.pos[i]
        };
        let (c00, c10, c01, c11) = (
            corner(false, false),
            corner(true, false),
            corner(false, true),
            corner(true, true),
        );
        let at = |s: f32, t: f32| -> [f32; 3] {
            let mut o = [0.0; 3];
            for a in 0..3 {
                o[a] = (1.0 - s) * (1.0 - t) * c00[a]
                    + s * (1.0 - t) * c10[a]
                    + (1.0 - s) * t * c01[a]
                    + s * t * c11[a];
            }
            o
        };
        for (tx, ty) in tiles(u0, u1, v0, v1) {
            let (tu, tv) = (tx as f32 * 16.0, ty as f32 * 16.0);
            let (a0, a1) = (u0.max(tu), u1.min(tu + 16.0));
            let (b0, b1) = (v0.max(tv), v1.min(tv + 16.0));
            if a1 - a0 < 1e-3 || b1 - b0 < 1e-3 {
                continue;
            }
            let key = tile_key(name, tx, ty);
            let layer = match textures.index_of(&key) {
                Some(l) => l,
                None => {
                    let size = 16 * px;
                    let (x, y) = (tx * size, ty * size);
                    if x >= img.width() || y >= img.height() {
                        continue;
                    }
                    let w = size.min(img.width() - x);
                    let h = size.min(img.height() - y);
                    let mut tile = image::RgbaImage::new(size, size);
                    image::imageops::replace(
                        &mut tile,
                        &image::imageops::crop_imm(img, x, y, w, h).to_image(),
                        0,
                        0,
                    );
                    if size != TEX_SIZE {
                        tile = image::imageops::resize(
                            &tile,
                            TEX_SIZE,
                            TEX_SIZE,
                            image::imageops::FilterType::Nearest,
                        );
                    }
                    textures.add_image(&key, tile)
                }
            };
            let mut pos = [[0.0; 3]; 4];
            let mut uv = [[0.0; 2]; 4];
            for (i, &(s, t)) in side.iter().enumerate() {
                let cu = if s { a1 } else { a0 };
                let cv = if t { b1 } else { b0 };
                pos[i] = at((cu - u0) / (u1 - u0), (cv - v0) / (v1 - v0));
                uv[i] = [(cu - tu) / 16.0, (cv - tv) / 16.0];
            }
            faces.push(Face {
                pos,
                uv,
                layer,
                part: f.part,
            });
        }
    }
    Some(EntityModel {
        faces,
        pivots: piv,
        arms_forward,
        scale,
    })
}

/// The models available for drawing entities.
#[derive(Default)]
pub struct EntityModels {
    by_kind: HashMap<&'static str, EntityModel>,
    /// The 18 default skins, indexed like [`default_skin_index`].
    players: Vec<Option<EntityModel>>,
}

/// Vanilla's default skins in order: nine slim, then nine wide.
pub const SKINS: [&str; 9] = [
    "alex", "ari", "efe", "kai", "makena", "noor", "steve", "sunny", "zuri",
];

/// Which default skin vanilla gives a player without a custom skin:
/// Java's `UUID.hashCode()`, floor-modulo 18.
pub fn default_skin_index(uuid: uuid::Uuid) -> usize {
    let (msb, lsb) = uuid.as_u64_pair();
    let hilo = msb ^ lsb;
    let hash = ((hilo >> 32) as i32) ^ (hilo as i32);
    hash.rem_euclid(18) as usize
}

type Layers = &'static [(Shape, &'static str, f32)];

/// Mob models: kind, texture layers, arms held forward, scale.
const MOBS: [(&str, Layers, bool, f32); 7] = [
    (
        "zombie",
        &[(Shape::Humanoid, "entity/zombie/zombie", 0.0)],
        true,
        1.0,
    ),
    (
        "husk",
        &[(Shape::Humanoid, "entity/zombie/husk", 0.0)],
        true,
        1.0625,
    ),
    (
        "drowned",
        &[
            (Shape::Drowned, "entity/zombie/drowned", 0.0),
            (Shape::Drowned, "entity/zombie/drowned_outer_layer", 0.25),
        ],
        true,
        1.0,
    ),
    (
        "skeleton",
        &[(Shape::Skeleton, "entity/skeleton/skeleton", 0.0)],
        false,
        1.0,
    ),
    (
        "stray",
        &[
            (Shape::Skeleton, "entity/skeleton/stray", 0.0),
            (Shape::Humanoid, "entity/skeleton/stray_overlay", 0.25),
        ],
        false,
        1.0,
    ),
    (
        "bogged",
        &[
            (Shape::Skeleton, "entity/skeleton/bogged", 0.0),
            (Shape::Humanoid, "entity/skeleton/bogged_overlay", 0.25),
        ],
        false,
        1.0,
    ),
    (
        "wither_skeleton",
        &[(Shape::Skeleton, "entity/skeleton/wither_skeleton", 0.0)],
        false,
        1.2,
    ),
];

impl EntityModels {
    pub fn build(pack: &ResourcePack, textures: &mut TextureSet) -> EntityModels {
        let mut by_kind = HashMap::new();
        for (kind, layers, arms, scale) in MOBS {
            if let Some(m) = build(pack, textures, layers, arms, scale) {
                by_kind.insert(kind, m);
            }
        }
        let mut players = Vec::new();
        for slim in [true, false] {
            let dir = if slim { "slim" } else { "wide" };
            for name in SKINS {
                let tex = format!("entity/player/{dir}/{name}");
                players.push(build(
                    pack,
                    textures,
                    &[(Shape::Player { slim }, tex.as_str(), 0.0)],
                    false,
                    // PlayerRenderer scales players to 15/16
                    0.9375,
                ));
            }
        }
        EntityModels { by_kind, players }
    }

    /// The default-skin model vanilla would show for this player.
    pub fn player(&self, uuid: uuid::Uuid) -> Option<&EntityModel> {
        if let Some(Some(m)) = self.players.get(default_skin_index(uuid)) {
            return Some(m);
        }
        // out of texture space: any skin that did load
        self.players.iter().flatten().next()
    }

    pub fn mob(&self, kind: &str) -> Option<&EntityModel> {
        self.by_kind
            .get(kind.strip_prefix("minecraft:").unwrap_or(kind))
    }
}

/// Rotate `p` around the X axis through `pivot` (radians).
fn rot_x(p: [f32; 3], pivot: [f32; 3], a: f32) -> [f32; 3] {
    if a == 0.0 {
        return p;
    }
    let (s, c) = a.sin_cos();
    let (y, z) = (p[1] - pivot[1], p[2] - pivot[2]);
    [p[0], pivot[1] + y * c - z * s, pivot[2] + y * s + z * c]
}

impl EntityModel {
    /// Each part's rotation around X, like vanilla's HumanoidModel.
    fn angles(&self, pose: &Pose) -> [f32; 6] {
        use std::f32::consts::PI;
        let swing = pose.limb_swing * 0.6662;
        let amount = pose.limb_amount.clamp(0.0, 1.0);
        let (right_arm, left_arm) = if self.arms_forward {
            // AnimationUtils.animateZombieArms, when not attacking
            (-PI / 2.25, -PI / 2.25)
        } else {
            ((swing + PI).cos() * amount, swing.cos() * amount)
        };
        [
            pose.head_pitch.clamp(-90.0, 90.0).to_radians(),
            0.0,
            right_arm,
            left_arm,
            swing.cos() * 1.4 * amount,
            (swing + PI).cos() * 1.4 * amount,
        ]
    }

    /// Add this model's triangles standing at `at` (camera-relative feet).
    pub fn emit(
        &self,
        at: [f32; 3],
        pose: &Pose,
        light: [u8; 4],
        v: &mut Vec<Vertex>,
        i: &mut Vec<u32>,
    ) {
        let angles = self.angles(pose);
        // vanilla: rotate by 180° - body yaw, flip x and y, scale, and
        // lift the model by 1.501 blocks
        let theta = (180.0 - pose.yaw).to_radians();
        let (s, c) = theta.sin_cos();
        let k = self.scale / 16.0;
        let lift = 1.501 * self.scale;
        for f in &self.faces {
            let n = part_index(f.part);
            let world = f.pos.map(|p| {
                let p = rot_x(p, self.pivots[n], angles[n]);
                let l = [-p[0] * k, lift - p[1] * k, p[2] * k];
                [
                    at[0] + l[0] * c + l[2] * s,
                    at[1] + l[1],
                    at[2] - l[0] * s + l[2] * c,
                ]
            });
            // shade like blocks, by the way the face points
            let e1 = sub(world[1], world[0]);
            let e2 = sub(world[2], world[0]);
            let normal = [
                e1[1] * e2[2] - e1[2] * e2[1],
                e1[2] * e2[0] - e1[0] * e2[2],
                e1[0] * e2[1] - e1[1] * e2[0],
            ];
            let g = (255.0 * Dir::from_vector(normal).shade()) as u8;
            let start = v.len() as u32;
            for (p, uv) in world.iter().zip(f.uv) {
                v.push(Vertex {
                    pos: *p,
                    uv,
                    tex: f.layer as f32,
                    color: [g, g, g, 255],
                    light,
                });
            }
            i.extend_from_slice(&[start, start + 1, start + 2, start, start + 2, start + 3]);
        }
    }
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_skins_follow_java_hash() {
        // floorMod(UUID.fromString(s).hashCode(), 18), checked on a JVM
        let cases = [
            ("00000000-0000-0000-0000-000000000000", 0),
            ("853c80ef-3c37-49fd-aa49-938b674adae6", 1),
            ("069a79f4-44e9-4726-a5be-fca90e38aaf5", 0),
            ("f84c6a79-0a4e-45e0-879b-cd49ebd4c4e2", 4),
        ];
        for (s, want) in cases {
            let u = uuid::Uuid::parse_str(s).unwrap();
            assert_eq!(default_skin_index(u), want, "{s}");
        }
    }

    #[test]
    fn tiles_cover_a_rectangle() {
        let t: Vec<_> = tiles(28.0, 36.0, 16.0, 20.0).collect();
        assert_eq!(t, vec![(1, 1), (2, 1)]);
        let t: Vec<_> = tiles(8.0, 16.0, 8.0, 16.0).collect();
        assert_eq!(t, vec![(0, 0)]);
    }

    #[test]
    fn builds_from_a_real_jar() {
        let Some(jar) = super::super::assets::tests::test_jar() else {
            return;
        };
        let pack = ResourcePack::load(&jar).unwrap();
        let mut textures = TextureSet::default();
        let models = EntityModels::build(&pack, &mut textures);
        assert!(models.mob("minecraft:zombie").is_some());
        assert!(models.mob("skeleton").is_some());
        assert!(models.mob("drowned").is_some());
        assert!(models.mob("pig").is_none());
        assert!(models.players.iter().all(|p| p.is_some()));
        assert!(textures.layers.len() < 600, "{}", textures.layers.len());
        let m = models.player(uuid::Uuid::nil()).unwrap();
        let mut v = Vec::new();
        let mut i = Vec::new();
        m.emit([0.0; 3], &Pose::default(), [255, 0, 255, 0], &mut v, &mut i);
        // stands on its feet, about 1.9 blocks tall with the hat layer
        let min_y = v.iter().map(|x| x.pos[1]).fold(f32::MAX, f32::min);
        let max_y = v.iter().map(|x| x.pos[1]).fold(f32::MIN, f32::max);
        assert!(min_y.abs() < 0.05, "{min_y}");
        assert!((max_y - 1.9).abs() < 0.05, "{max_y}");
        assert!(
            v.iter()
                .all(|x| x.uv.iter().all(|c| (-1e-4..=1.0001).contains(c)))
        );
    }
}
