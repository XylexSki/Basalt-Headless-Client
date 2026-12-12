//! Turning 16×16×16 sections of blocks into vertex buffers.

use bytemuck::{Pod, Zeroable};

use super::{
    blocks::{BlockInfo, BlockTable, Fluid},
    model::{Dir, Layer, Quad},
};

/// Blocks of a section plus a one-block border, indexed by [`idx`].
pub const SIDE: usize = 18;
pub const VOLUME: usize = SIDE * SIDE * SIDE;

/// Index into a bordered section (coordinates -1..=16).
#[inline]
pub fn idx(x: i32, y: i32, z: i32) -> usize {
    ((y + 1) as usize * SIDE + (z + 1) as usize) * SIDE + (x + 1) as usize
}

/// Everything needed to mesh one section.
pub struct SectionInput {
    /// World coordinates of the section's lowest corner.
    pub origin: [i32; 3],
    pub blocks: Vec<u16>,
    /// sky << 4 | block light, per bordered position (None: full daylight).
    pub light: Option<Vec<u8>>,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct Vertex {
    /// Position relative to the section origin.
    pub pos: [f32; 3],
    pub uv: [f32; 2],
    pub tex: f32,
    /// Tint × face shading.
    pub color: [u8; 4],
    /// Sky light, block light (0-255) and ambient occlusion (0-255).
    pub light: [u8; 4],
}

#[derive(Default)]
pub struct MeshData {
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u32>,
}

impl MeshData {
    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }
}

/// Meshes for the three blend layers.
#[derive(Default)]
pub struct SectionMesh {
    pub origin: [i32; 3],
    pub layers: [MeshData; 3],
}

impl SectionMesh {
    pub fn is_empty(&self) -> bool {
        self.layers.iter().all(MeshData::is_empty)
    }
}

const FULL_LIGHT: u8 = 0xF0;

pub fn mesh_section(input: &SectionInput, table: &BlockTable, smooth: bool) -> SectionMesh {
    let mut out = SectionMesh {
        origin: input.origin,
        ..Default::default()
    };
    let blocks = &input.blocks;
    let info_at = |x: i32, y: i32, z: i32| table.get_id(blocks[idx(x, y, z)]);
    let light_at = |x: i32, y: i32, z: i32| -> u8 {
        match &input.light {
            Some(l) => l[idx(x, y, z)],
            None => FULL_LIGHT,
        }
    };
    for y in 0..16 {
        for z in 0..16 {
            for x in 0..16 {
                let info = info_at(x, y, z);
                if info.empty {
                    continue;
                }
                let world = [
                    input.origin[0] + x,
                    input.origin[1] + y,
                    input.origin[2] + z,
                ];
                for alts in &info.parts {
                    let quads = pick(alts, world);
                    for q in quads.iter() {
                        if let Some(c) = q.cull {
                            let n = c.normal();
                            let neighbor = info_at(x + n[0], y + n[1], z + n[2]);
                            if neighbor.occludes || (info.self_cull && neighbor.kind == info.kind) {
                                continue;
                            }
                        }
                        let layer = layer_index(info.layer);
                        emit_quad(
                            &mut out.layers[layer],
                            q,
                            [x, y, z],
                            info,
                            smooth,
                            &info_at,
                            &light_at,
                        );
                    }
                }
                if let Some(f) = &info.fluid {
                    emit_fluid(&mut out, f, [x, y, z], &info_at, &light_at);
                }
            }
        }
    }
    out
}

fn layer_index(l: Layer) -> usize {
    match l {
        Layer::Solid => 0,
        Layer::Cutout => 1,
        Layer::Translucent => 2,
    }
}

/// Choose one weighted alternative by block position.
fn pick(alts: &[(u32, std::sync::Arc<Vec<Quad>>)], pos: [i32; 3]) -> &std::sync::Arc<Vec<Quad>> {
    if alts.len() == 1 {
        return &alts[0].1;
    }
    let total: u32 = alts.iter().map(|a| a.0).sum();
    let mut h = (pos[0] as i64).wrapping_mul(3129871)
        ^ (pos[2] as i64).wrapping_mul(116129781)
        ^ pos[1] as i64;
    h = h
        .wrapping_mul(h)
        .wrapping_mul(42317861)
        .wrapping_add(h.wrapping_mul(11));
    let mut roll = ((h >> 16).unsigned_abs() % total.max(1) as u64) as u32;
    for (w, q) in alts {
        if roll < *w {
            return q;
        }
        roll -= w;
    }
    &alts[0].1
}

fn unpack(light: u8) -> (u8, u8) {
    (light >> 4, light & 15)
}

#[allow(clippy::too_many_arguments)]
fn emit_quad<'a>(
    mesh: &mut MeshData,
    q: &Quad,
    p: [i32; 3],
    info: &BlockInfo,
    smooth: bool,
    info_at: &impl Fn(i32, i32, i32) -> &'a BlockInfo,
    light_at: &impl Fn(i32, i32, i32) -> u8,
) {
    let shade = if q.shade { q.face.shade() } else { 1.0 };
    let color = [
        (((q.color >> 16) & 255) as f32 * shade) as u8,
        (((q.color >> 8) & 255) as f32 * shade) as u8,
        ((q.color & 255) as f32 * shade) as u8,
        255,
    ];
    let n = q.face.normal();
    // faces on the block boundary take light from the neighbor they face
    let on_boundary = q.cull.is_some() || q.covers_full_face();
    let base = if on_boundary {
        [p[0] + n[0], p[1] + n[1], p[2] + n[2]]
    } else {
        p
    };
    let mut lights = [[0u8; 4]; 4];
    for (i, v) in q.pos.iter().enumerate() {
        let (sky, block, ao) = if smooth && on_boundary {
            vertex_light(q.face, *v, base, info.ao, info_at, light_at)
        } else {
            let (s, b) = unpack(light_at(base[0], base[1], base[2]));
            (s as f32, b as f32, 1.0)
        };
        lights[i] = [
            (sky * 17.0).round() as u8,
            (block * 17.0).round() as u8,
            (ao * 255.0).round() as u8,
            0,
        ];
    }
    let start = mesh.vertices.len() as u32;
    for ((v, uv), light) in q.pos.iter().zip(q.uv).zip(lights) {
        mesh.vertices.push(Vertex {
            pos: [v[0] + p[0] as f32, v[1] + p[1] as f32, v[2] + p[2] as f32],
            uv,
            tex: q.tex as f32,
            color,
            light,
        });
    }
    // split along the diagonal that keeps ambient occlusion smooth
    let a = lights[0][2] as u32 + lights[2][2] as u32;
    let b = lights[1][2] as u32 + lights[3][2] as u32;
    if a >= b {
        mesh.indices
            .extend_from_slice(&[start, start + 1, start + 2, start, start + 2, start + 3]);
    } else {
        mesh.indices.extend_from_slice(&[
            start + 1,
            start + 2,
            start + 3,
            start + 1,
            start + 3,
            start,
        ]);
    }
}

/// Smooth light and ambient occlusion at a face corner: the average of the
/// four blocks touching the corner on the face's outside.
fn vertex_light<'a>(
    face: Dir,
    v: [f32; 3],
    base: [i32; 3],
    ao_enabled: bool,
    info_at: &impl Fn(i32, i32, i32) -> &'a BlockInfo,
    light_at: &impl Fn(i32, i32, i32) -> u8,
) -> (f32, f32, f32) {
    // the two axes along the face, and which way the corner lies on each
    let (a1, a2) = match face {
        Dir::Up | Dir::Down => (0, 2),
        Dir::North | Dir::South => (0, 1),
        Dir::West | Dir::East => (2, 1),
    };
    let dir = |axis: usize| if v[axis] > 0.5 { 1 } else { -1 };
    let mut t1 = [0i32; 3];
    let mut t2 = [0i32; 3];
    t1[a1] = dir(a1);
    t2[a2] = dir(a2);
    let at = |o: [i32; 3]| [base[0] + o[0], base[1] + o[1], base[2] + o[2]];
    let s1 = at(t1);
    let s2 = at(t2);
    let c = at([t1[0] + t2[0], t1[1] + t2[1], t1[2] + t2[2]]);
    let opaque = |p: [i32; 3]| info_at(p[0], p[1], p[2]).occludes;
    let (o1, o2) = (opaque(s1), opaque(s2));
    let oc = if o1 && o2 { true } else { opaque(c) };

    let mut sky = 0.0;
    let mut block = 0.0;
    let mut count = 0.0;
    let mut add = |p: [i32; 3], blocked: bool| {
        if !blocked {
            let (s, b) = unpack(light_at(p[0], p[1], p[2]));
            sky += s as f32;
            block += b as f32;
            count += 1.0;
        }
    };
    add(base, false);
    add(s1, o1);
    add(s2, o2);
    add(c, oc);
    let (sky, block) = (sky / count, block / count);
    let ao = if ao_enabled {
        let level = if o1 && o2 {
            0
        } else {
            3 - (o1 as u32 + o2 as u32 + oc as u32)
        };
        [0.45, 0.62, 0.8, 1.0][level as usize]
    } else {
        1.0
    };
    (sky, block, ao)
}

fn emit_fluid<'a>(
    out: &mut SectionMesh,
    f: &Fluid,
    p: [i32; 3],
    info_at: &impl Fn(i32, i32, i32) -> &'a BlockInfo,
    light_at: &impl Fn(i32, i32, i32) -> u8,
) {
    let same = |o: &BlockInfo| o.fluid.as_ref().is_some_and(|g| g.lava == f.lava);
    let above = info_at(p[0], p[1] + 1, p[2]);
    let h = if same(above) { 1.0 } else { f.height };
    let layer = if f.lava { 0 } else { 2 };
    let mesh = &mut out.layers[layer];
    for dir in Dir::ALL {
        let n = dir.normal();
        let neighbor = info_at(p[0] + n[0], p[1] + n[1], p[2] + n[2]);
        if same(neighbor) {
            continue;
        }
        if dir != Dir::Up && neighbor.occludes {
            continue;
        }
        if dir == Dir::Up && h >= 1.0 {
            continue;
        }
        let (x0, y0, z0, x1, y1, z1) = (0.0, 0.0, 0.0, 1.0, h, 1.0);
        let pos = match dir {
            Dir::Down => [[x0, y0, z1], [x0, y0, z0], [x1, y0, z0], [x1, y0, z1]],
            Dir::Up => [[x0, y1, z0], [x0, y1, z1], [x1, y1, z1], [x1, y1, z0]],
            Dir::North => [[x1, y1, z0], [x1, y0, z0], [x0, y0, z0], [x0, y1, z0]],
            Dir::South => [[x0, y1, z1], [x0, y0, z1], [x1, y0, z1], [x1, y1, z1]],
            Dir::West => [[x0, y1, z0], [x0, y0, z0], [x0, y0, z1], [x0, y1, z1]],
            Dir::East => [[x1, y1, z1], [x1, y0, z1], [x1, y0, z0], [x1, y1, z0]],
        };
        let uv = match dir {
            Dir::Up | Dir::Down => [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]],
            _ => [[0.0, 1.0 - h], [0.0, 1.0], [1.0, 1.0], [1.0, 1.0 - h]],
        };
        let quad = Quad {
            pos,
            uv,
            tex: f.texture,
            color: f.color,
            cull: None,
            face: dir,
            shade: true,
        };
        let light_pos = if dir == Dir::Up {
            p
        } else {
            [p[0] + n[0], p[1] + n[1], p[2] + n[2]]
        };
        let l = light_at(light_pos[0], light_pos[1], light_pos[2]);
        emit_flat(mesh, &quad, p, l, f.lava);
        if dir == Dir::Up {
            // the surface seen from below
            let mut back = quad.clone();
            back.pos.reverse();
            back.uv.reverse();
            back.face = Dir::Down;
            emit_flat(mesh, &back, p, l, f.lava);
        }
    }
}

/// A quad with one light value for all corners.
fn emit_flat(mesh: &mut MeshData, q: &Quad, p: [i32; 3], light: u8, emissive: bool) {
    let shade = q.face.shade();
    let color = [
        (((q.color >> 16) & 255) as f32 * shade) as u8,
        (((q.color >> 8) & 255) as f32 * shade) as u8,
        ((q.color & 255) as f32 * shade) as u8,
        255,
    ];
    let (sky, block) = unpack(light);
    let block = if emissive { 15 } else { block };
    let l = [sky * 17, block * 17, 255, 0];
    let start = mesh.vertices.len() as u32;
    for i in 0..4 {
        let v = q.pos[i];
        mesh.vertices.push(Vertex {
            pos: [v[0] + p[0] as f32, v[1] + p[1] as f32, v[2] + p[2] as f32],
            uv: q.uv[i],
            tex: q.tex as f32,
            color,
            light: l,
        });
    }
    mesh.indices
        .extend_from_slice(&[start, start + 1, start + 2, start, start + 2, start + 3]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use azalea::block::BlockState;

    fn state(name: &str) -> u16 {
        let kind: azalea::registry::builtin::BlockKind = name.parse().unwrap();
        BlockState::from(kind).id()
    }

    fn input(blocks: &[([i32; 3], &str)]) -> SectionInput {
        let mut b = vec![0u16; VOLUME];
        for (p, name) in blocks {
            b[idx(p[0], p[1], p[2])] = state(name);
        }
        SectionInput {
            origin: [0, 0, 0],
            blocks: b,
            light: None,
        }
    }

    #[test]
    fn culls_hidden_faces() {
        let table = BlockTable::colors_only();
        let one = mesh_section(&input(&[([5, 5, 5], "stone")]), &table, true);
        assert_eq!(one.layers[0].indices.len(), 6 * 6);
        // two blocks touching hide one face each
        let two = mesh_section(
            &input(&[([5, 5, 5], "stone"), ([6, 5, 5], "stone")]),
            &table,
            true,
        );
        assert_eq!(two.layers[0].indices.len(), 10 * 6);
        // a neighbor in the border (another section) still hides the face
        let edge = mesh_section(
            &input(&[([15, 5, 5], "stone"), ([16, 5, 5], "stone")]),
            &table,
            true,
        );
        assert_eq!(edge.layers[0].indices.len(), 5 * 6);
        // glass next to glass hides the shared face; next to stone it shows
        let glass = mesh_section(
            &input(&[([5, 5, 5], "glass"), ([6, 5, 5], "glass")]),
            &table,
            true,
        );
        assert_eq!(glass.layers[2].indices.len(), 10 * 6);
        assert!(mesh_section(&input(&[]), &table, true).is_empty());
    }

    #[test]
    fn corners_are_darker() {
        let table = BlockTable::colors_only();
        // a block on the floor next to a wall: the top face corners touching
        // the wall get ambient occlusion
        let m = mesh_section(
            &input(&[([5, 5, 5], "stone"), ([6, 6, 5], "stone")]),
            &table,
            true,
        );
        let ao: Vec<u8> = m.layers[0].vertices.iter().map(|v| v.light[2]).collect();
        assert!(ao.contains(&255));
        assert!(ao.iter().any(|&a| a < 255));
    }

    #[test]
    fn water_surface() {
        let table = BlockTable::colors_only();
        let m = mesh_section(&input(&[([5, 5, 5], "water")]), &table, true);
        // 6 faces + the underside of the surface
        assert_eq!(m.layers[2].indices.len(), 7 * 6);
        let top = m.layers[2]
            .vertices
            .iter()
            .map(|v| v.pos[1])
            .fold(f32::MIN, f32::max);
        assert!((top - (5.0 + 8.0 / 9.0)).abs() < 1e-4);
    }
}
