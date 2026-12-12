//! Chests: vanilla draws them with code (a block entity renderer) instead of
//! a block model, so their boxes and texture layout are rebuilt here from
//! the chest entity textures.

use super::{
    assets::ResourcePack,
    model::{Dir, Quad, TextureSet},
};

/// One box of an entity model: position and size in model pixels, and the
/// top-left of its texture layout.
pub(crate) struct Cube {
    pub from: [f32; 3],
    pub size: [f32; 3],
    pub tex: [f32; 2],
}

/// The entity texture for a chest block, without the `_left`/`_right`
/// suffix of double chests.
fn texture_base(name: &str) -> Option<&'static str> {
    let name = name.strip_prefix("waxed_").unwrap_or(name);
    Some(match name {
        "chest" => "entity/chest/normal",
        "trapped_chest" => "entity/chest/trapped",
        "ender_chest" => "entity/chest/ender",
        "copper_chest" => "entity/chest/copper",
        "exposed_copper_chest" => "entity/chest/copper_exposed",
        "weathered_copper_chest" => "entity/chest/copper_weathered",
        "oxidized_copper_chest" => "entity/chest/copper_oxidized",
        _ => return None,
    })
}

pub fn is_chest(name: &str) -> bool {
    texture_base(name).is_some()
}

/// The boxes of vanilla's chest models (ChestModel): base, lid and latch.
/// `kind` is the chest's `type` property: single, left or right.
fn cubes(kind: &str) -> [Cube; 3] {
    match kind {
        // a LEFT half's partner is clockwise of its facing (to the west of
        // a chest facing south): its open side and latch are at x = 0
        "left" => [
            Cube {
                from: [0.0, 0.0, 1.0],
                size: [15.0, 10.0, 14.0],
                tex: [0.0, 19.0],
            },
            Cube {
                from: [0.0, 9.0, 1.0],
                size: [15.0, 5.0, 14.0],
                tex: [0.0, 0.0],
            },
            Cube {
                from: [0.0, 7.0, 15.0],
                size: [1.0, 4.0, 1.0],
                tex: [0.0, 0.0],
            },
        ],
        "right" => [
            Cube {
                from: [1.0, 0.0, 1.0],
                size: [15.0, 10.0, 14.0],
                tex: [0.0, 19.0],
            },
            Cube {
                from: [1.0, 9.0, 1.0],
                size: [15.0, 5.0, 14.0],
                tex: [0.0, 0.0],
            },
            Cube {
                from: [15.0, 7.0, 15.0],
                size: [1.0, 4.0, 1.0],
                tex: [0.0, 0.0],
            },
        ],
        _ => [
            Cube {
                from: [1.0, 0.0, 1.0],
                size: [14.0, 10.0, 14.0],
                tex: [0.0, 19.0],
            },
            Cube {
                from: [1.0, 9.0, 1.0],
                size: [14.0, 5.0, 14.0],
                tex: [0.0, 0.0],
            },
            Cube {
                from: [7.0, 7.0, 15.0],
                size: [2.0, 4.0, 1.0],
                tex: [0.0, 0.0],
            },
        ],
    }
}

/// Where a model point lands in the cube's texture layout, for one face.
/// This follows vanilla's ModelPart.Cube vertex UVs exactly (chest models
/// are drawn y-up, so their textures are stored upside down).
pub(crate) fn face_uv(c: &Cube, dir: Dir, p: [f32; 3]) -> [f32; 2] {
    let [x0, y0, z0] = c.from;
    let [dx, _, dz] = c.size;
    let [u, v] = c.tex;
    let (m, n, q) = (u + dz, u + dz + dx, u + dz + dx + dz + dx);
    let s = v + dz;
    let (x, y, z) = (p[0] - x0, p[1] - y0, p[2] - z0);
    match dir {
        Dir::Down => [m + x, s - z],
        Dir::Up => [n + x, s - z],
        Dir::West => [m - z, s + y],
        Dir::North => [m + x, s + y],
        Dir::East => [n + z, s + y],
        Dir::South => [q - x, s + y],
    }
}

/// The corners of a face in block units (0..1), counter-clockwise from
/// outside, like the rest of the mesher's quads.
pub(crate) fn corners(dir: Dir, a: [f32; 3], b: [f32; 3]) -> [[f32; 3]; 4] {
    let ([x0, y0, z0], [x1, y1, z1]) = (a, b);
    match dir {
        Dir::Down => [[x0, y0, z1], [x0, y0, z0], [x1, y0, z0], [x1, y0, z1]],
        Dir::Up => [[x0, y1, z0], [x0, y1, z1], [x1, y1, z1], [x1, y1, z0]],
        Dir::North => [[x1, y1, z0], [x1, y0, z0], [x0, y0, z0], [x0, y1, z0]],
        Dir::South => [[x0, y1, z1], [x0, y0, z1], [x1, y0, z1], [x1, y1, z1]],
        Dir::West => [[x0, y1, z0], [x0, y0, z0], [x0, y0, z1], [x0, y1, z1]],
        Dir::East => [[x1, y1, z1], [x1, y0, z1], [x1, y0, z0], [x1, y1, z0]],
    }
}

/// Turn a model point (pixels) for a chest facing `facing`: vanilla rotates
/// the model by `-facing.toYRot()` around the block's center.
fn rotate(p: [f32; 3], facing: &str) -> [f32; 3] {
    let (x, y, z) = (p[0] - 8.0, p[1], p[2] - 8.0);
    let (x, z) = match facing {
        "north" => (-x, -z),
        "west" => (-z, x),
        "east" => (z, -x),
        _ => (x, z), // south
    };
    [x + 8.0, y, z + 8.0]
}

fn rotate_dir(d: Dir, facing: &str) -> Dir {
    let n = d.normal();
    let r = rotate([n[0] as f32 + 8.0, n[1] as f32, n[2] as f32 + 8.0], facing);
    Dir::from_vector([r[0] - 8.0, r[1], r[2] - 8.0])
}

/// The quads of a chest block state, or `None` if the textures are missing.
pub fn chest_quads(
    pack: &ResourcePack,
    textures: &mut TextureSet,
    name: &str,
    facing: &str,
    kind: &str,
) -> Option<Vec<Quad>> {
    let base = texture_base(name)?;
    // ender chests have no double variant
    let tex_name = match kind {
        "left" | "right" if !base.ends_with("ender") => format!("{base}_{kind}"),
        _ => base.to_owned(),
    };
    let img = pack.image(&tex_name)?;
    let (tw, th) = (img.width() as f32, img.height() as f32);
    // the layouts are in 64×64 texture pixels; scale for HD packs
    let scale = tw / 64.0;
    let mut out = Vec::new();
    for cube in cubes(kind) {
        let from = cube.from;
        let to = [
            from[0] + cube.size[0],
            from[1] + cube.size[1],
            from[2] + cube.size[2],
        ];
        for dir in Dir::ALL {
            // the face's corners in model pixels, and their texture points
            let model = corners(dir, from, to);
            let tex = model.map(|p| face_uv(&cube, dir, p));
            let (u0, u1) = (
                tex.iter().map(|t| t[0]).fold(f32::MAX, f32::min),
                tex.iter().map(|t| t[0]).fold(f32::MIN, f32::max),
            );
            let (v0, v1) = (
                tex.iter().map(|t| t[1]).fold(f32::MAX, f32::min),
                tex.iter().map(|t| t[1]).fold(f32::MIN, f32::max),
            );
            if u1 - u0 < 0.5 || v1 - v0 < 0.5 {
                continue;
            }
            // cut the face's part of the texture into its own layer
            let key = format!("{tex_name}#{u0},{v0},{u1},{v1}");
            if u1 * scale > tw + 0.5 || v1 * scale > th + 0.5 {
                continue;
            }
            let layer = match textures.index_of(&key) {
                Some(i) => i,
                None => {
                    let crop = image::imageops::crop_imm(
                        &img,
                        (u0 * scale).round() as u32,
                        (v0 * scale).round() as u32,
                        (((u1 - u0) * scale).round() as u32).max(1),
                        (((v1 - v0) * scale).round() as u32).max(1),
                    )
                    .to_image();
                    textures.add_image(&key, crop)
                }
            };
            let uv = tex.map(|t| [(t[0] - u0) / (u1 - u0), (t[1] - v0) / (v1 - v0)]);
            let pos = model.map(|p| {
                let r = rotate(p, facing);
                [r[0] / 16.0, r[1] / 16.0, r[2] / 16.0]
            });
            out.push(Quad {
                pos,
                uv,
                tex: layer,
                color: 0xFFFFFF,
                cull: None,
                face: rotate_dir(dir, facing),
                shade: true,
            });
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_matches_vanilla_regions() {
        let base = &cubes("single")[0];
        // the base's front (south) face is u 42..56, v 33..43 in the texture
        let c = corners(Dir::South, base.from, [15.0, 10.0, 15.0]);
        let uv: Vec<[f32; 2]> = c.iter().map(|p| face_uv(base, Dir::South, *p)).collect();
        let us: Vec<f32> = uv.iter().map(|t| t[0]).collect();
        let vs: Vec<f32> = uv.iter().map(|t| t[1]).collect();
        assert_eq!(us.iter().cloned().fold(f32::MAX, f32::min), 42.0);
        assert_eq!(us.iter().cloned().fold(f32::MIN, f32::max), 56.0);
        assert_eq!(vs.iter().cloned().fold(f32::MAX, f32::min), 33.0);
        assert_eq!(vs.iter().cloned().fold(f32::MIN, f32::max), 43.0);
        // the lid's top is u 28..42, v 0..14
        let lid = &cubes("single")[1];
        let c = corners(Dir::Up, lid.from, [15.0, 14.0, 15.0]);
        for p in c {
            let [u, v] = face_uv(lid, Dir::Up, p);
            assert!(
                (28.0..=42.0).contains(&u) && (0.0..=14.0).contains(&v),
                "{u} {v}"
            );
        }
    }

    #[test]
    fn rotation_turns_the_front() {
        // the latch is on the south side; facing west it's on the west side
        assert_eq!(rotate_dir(Dir::South, "west"), Dir::West);
        assert_eq!(rotate_dir(Dir::South, "north"), Dir::North);
        assert_eq!(rotate_dir(Dir::South, "east"), Dir::East);
        assert_eq!(rotate_dir(Dir::Up, "east"), Dir::Up);
    }
}

#[cfg(test)]
mod render_tests {
    use azalea::block::{BlockState, BlockTrait};

    use super::super::{assets::ResourcePack, blocks::BlockTable, icons, model::Quad};

    fn state(name: &str, facing: &str, kind: &str) -> BlockState {
        for id in 0..=BlockState::MAX_STATE {
            let Ok(s) = BlockState::try_from(id) else {
                continue;
            };
            let b = Box::<dyn BlockTrait>::from(s);
            if b.id() != name {
                continue;
            }
            let p = b.property_map();
            if p.get("facing") == Some(&facing) && p.get("type").is_none_or(|t| *t == kind) {
                return s;
            }
        }
        panic!("no {name} {facing} {kind}");
    }

    /// Renders a double chest seen from its front to BASALT_CHEST_DUMP (a
    /// file path), to check by eye that the halves join up.
    #[test]
    fn double_chest_picture() {
        let (Ok(jar), Ok(out)) = (
            std::env::var("BASALT_TEST_JAR"),
            std::env::var("BASALT_CHEST_DUMP"),
        ) else {
            return;
        };
        let pack = ResourcePack::load(std::path::Path::new(&jar)).unwrap();
        let table = BlockTable::from_pack(&pack);
        // facing north (front towards the picture's right side): a LEFT
        // chest's partner is clockwise of north, to its east
        let left = state("chest", "north", "left");
        let right = state("chest", "north", "right");
        let mut quads: Vec<Quad> = Vec::new();
        for (s, dx) in [(left, -1.0f32), (right, 0.0)] {
            for alts in &table.get(s).parts {
                for q in alts[0].1.iter() {
                    let mut q = q.clone();
                    for p in q.pos.iter_mut() {
                        // two blocks side by side, shrunk to fit one icon
                        p[0] = (p[0] + dx + 1.0) * 0.5;
                        p[1] *= 0.5;
                        p[2] = p[2] * 0.5 + 0.25;
                    }
                    quads.push(q);
                }
            }
        }
        let img = icons::iso_icon(&quads, &table.textures);
        let big = image::imageops::resize(
            &img,
            img.width() * 8,
            img.height() * 8,
            image::imageops::FilterType::Nearest,
        );
        big.save(out).unwrap();
    }
}
