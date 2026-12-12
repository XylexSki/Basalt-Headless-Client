//! Vanilla's fancy clouds (`CloudRenderer`): 12×4×12 cells taken from the
//! cloud texture, drifting east with the game time, built ring by ring from
//! the camera outwards so nearer cells hide the ones behind them.

use bytemuck::{Pod, Zeroable};

pub const CELL: f32 = 12.0;
pub const HEIGHT: f32 = 4.0;

/// Which cloud cells are filled.
#[derive(Clone, Debug)]
pub struct CloudGrid {
    pub width: usize,
    pub height: usize,
    cells: Vec<bool>,
}

impl CloudGrid {
    /// From `environment/clouds.png` (a cell is filled where alpha ≥ 10).
    pub fn from_image(img: &image::RgbaImage) -> Option<CloudGrid> {
        let (w, h) = img.dimensions();
        if w == 0 || h == 0 {
            return None;
        }
        Some(CloudGrid {
            width: w as usize,
            height: h as usize,
            cells: img.pixels().map(|p| p[3] >= 10).collect(),
        })
    }

    /// A cloud pattern for when there are no game textures: blobs of value
    /// noise, about as cloudy as the real texture.
    pub fn procedural() -> CloudGrid {
        const N: usize = 256;
        let hash = |x: i32, y: i32, s: u32| -> f32 {
            let mut h = (x as u32).wrapping_mul(0x9E37_79B1)
                ^ (y as u32).wrapping_mul(0x85EB_CA77)
                ^ s.wrapping_mul(0xC2B2_AE3D);
            h ^= h >> 15;
            h = h.wrapping_mul(0x2C1B_3C6D);
            h ^= h >> 12;
            (h & 0xFFFF) as f32 / 65535.0
        };
        let noise = |x: f32, y: f32, period: i32, s: u32| -> f32 {
            let (x0, y0) = (x.floor() as i32, y.floor() as i32);
            let (fx, fy) = (x - x0 as f32, y - y0 as f32);
            let smooth = |t: f32| t * t * (3.0 - 2.0 * t);
            let (sx, sy) = (smooth(fx), smooth(fy));
            let g = |a: i32, b: i32| hash(a.rem_euclid(period), b.rem_euclid(period), s);
            let top = g(x0, y0) + (g(x0 + 1, y0) - g(x0, y0)) * sx;
            let bottom = g(x0, y0 + 1) + (g(x0 + 1, y0 + 1) - g(x0, y0 + 1)) * sx;
            top + (bottom - top) * sy
        };
        let mut cells = Vec::with_capacity(N * N);
        for y in 0..N {
            for x in 0..N {
                let (fx, fy) = (x as f32, y as f32);
                // both octaves repeat every 256 cells, like the texture
                let v = noise(fx / 16.0, fy / 16.0, 16, 1) * 0.65
                    + noise(fx / 8.0, fy / 8.0, 32, 2) * 0.35;
                cells.push(v > 0.58);
            }
        }
        CloudGrid {
            width: N,
            height: N,
            cells,
        }
    }

    fn filled(&self, x: i32, z: i32) -> bool {
        let x = x.rem_euclid(self.width as i32) as usize;
        let z = z.rem_euclid(self.height as i32) as usize;
        self.cells[x + z * self.width]
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
pub struct CloudVertex {
    /// Relative to the corner of the camera's cloud cell.
    pub pos: [f32; 3],
    pub shade: f32,
}

#[derive(Default)]
pub struct CloudMesh {
    pub vertices: Vec<CloudVertex>,
    pub indices: Vec<u32>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CameraPos {
    Above,
    Below,
    Inside,
}

/// Where the clouds are this frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    /// The cloud cell (in the texture) the camera is under.
    pub cell: (i32, i32),
    /// Where that cell's corner is, relative to the camera.
    pub offset: [f32; 3],
    pub camera: CameraPos,
}

/// `CloudRenderer.render`: clouds move 0.03 blocks a tick towards +x.
pub fn placement(
    grid: &CloudGrid,
    camera: [f64; 3],
    cloud_height: f32,
    game_time: f64,
) -> Placement {
    let ticks = game_time.rem_euclid(grid.width as f64 * 400.0) as f32;
    let mut x = camera[0] + (ticks * 0.030_000_001) as f64;
    let mut z = camera[2] + 3.96f32 as f64;
    let (span_x, span_z) = (grid.width as f64 * 12.0, grid.height as f64 * 12.0);
    x -= (x / span_x).floor() * span_x;
    z -= (z / span_z).floor() * span_z;
    let cx = (x / 12.0).floor() as i32;
    let cz = (z / 12.0).floor() as i32;
    let fx = (x - cx as f64 * 12.0) as f32;
    let fz = (z - cz as f64 * 12.0) as f32;
    let below = (cloud_height as f64 - camera[1]) as f32;
    let camera = if below + HEIGHT < 0.0 {
        CameraPos::Above
    } else if below > 0.0 {
        CameraPos::Below
    } else {
        CameraPos::Inside
    };
    Placement {
        cell: (cx, cz),
        offset: [-fx, below, -fz],
        camera,
    }
}

#[derive(Clone, Copy)]
enum Face {
    Down,
    Up,
    North,
    South,
    West,
    East,
}

const FACES: [Face; 6] = [
    Face::Down,
    Face::Up,
    Face::North,
    Face::South,
    Face::West,
    Face::East,
];

impl Face {
    /// Corners, counter-clockwise seen from outside (the shader's table).
    fn corners(self) -> [[f32; 3]; 4] {
        match self {
            Face::Down => [[1., 0., 0.], [1., 0., 1.], [0., 0., 1.], [0., 0., 0.]],
            Face::Up => [[0., 1., 0.], [0., 1., 1.], [1., 1., 1.], [1., 1., 0.]],
            Face::North => [[0., 0., 0.], [0., 1., 0.], [1., 1., 0.], [1., 0., 0.]],
            Face::South => [[1., 0., 1.], [1., 1., 1.], [0., 1., 1.], [0., 0., 1.]],
            Face::West => [[0., 0., 1.], [0., 1., 1.], [0., 1., 0.], [0., 0., 0.]],
            Face::East => [[1., 0., 0.], [1., 1., 0.], [1., 1., 1.], [1., 0., 1.]],
        }
    }

    fn shade(self) -> f32 {
        match self {
            Face::Down => 0.7,
            Face::Up => 1.0,
            Face::North | Face::South => 0.8,
            Face::West | Face::East => 0.9,
        }
    }
}

fn push_face(mesh: &mut CloudMesh, dx: i32, dz: i32, face: Face, inside: bool) {
    let start = mesh.vertices.len() as u32;
    let corners = face.corners();
    for i in 0..4 {
        let c = corners[if inside { 3 - i } else { i }];
        mesh.vertices.push(CloudVertex {
            pos: [
                (c[0] + dx as f32) * CELL,
                c[1] * HEIGHT,
                (c[2] + dz as f32) * CELL,
            ],
            shade: face.shade(),
        });
    }
    mesh.indices
        .extend_from_slice(&[start, start + 1, start + 2, start, start + 2, start + 3]);
}

/// `CloudRenderer.buildMesh` for fancy clouds within `radius` cells.
pub fn build(grid: &CloudGrid, cell: (i32, i32), camera: CameraPos, radius: i32) -> CloudMesh {
    let mut mesh = CloudMesh::default();
    let mut cell_at = |dx: i32, dz: i32| {
        let (x, z) = (cell.0 + dx, cell.1 + dz);
        if !grid.filled(x, z) {
            return;
        }
        if camera != CameraPos::Below {
            push_face(&mut mesh, dx, dz, Face::Up, false);
        }
        if camera != CameraPos::Above {
            push_face(&mut mesh, dx, dz, Face::Down, false);
        }
        // only the sides that face the camera
        if !grid.filled(x, z - 1) && dz > 0 {
            push_face(&mut mesh, dx, dz, Face::North, false);
        }
        if !grid.filled(x, z + 1) && dz < 0 {
            push_face(&mut mesh, dx, dz, Face::South, false);
        }
        if !grid.filled(x - 1, z) && dx > 0 {
            push_face(&mut mesh, dx, dz, Face::West, false);
        }
        if !grid.filled(x + 1, z) && dx < 0 {
            push_face(&mut mesh, dx, dz, Face::East, false);
        }
        // the cells around the camera can be seen from inside
        if dx.abs() <= 1 && dz.abs() <= 1 {
            for f in FACES {
                push_face(&mut mesh, dx, dz, f, true);
            }
        }
    };
    for d in 0..=2 * radius {
        for dx in -d..=d {
            let dz = d - dx.abs();
            if dz >= 0 && dz <= radius && dx * dx + dz * dz <= radius * radius {
                if dz != 0 {
                    cell_at(dx, -dz);
                }
                cell_at(dx, dz);
            }
        }
    }
    mesh
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(cells: &[(i32, i32)]) -> CloudGrid {
        let mut g = CloudGrid {
            width: 32,
            height: 32,
            cells: vec![false; 32 * 32],
        };
        for &(x, z) in cells {
            g.cells[(x + z * 32) as usize] = true;
        }
        g
    }

    #[test]
    fn clouds_drift_east() {
        let g = grid(&[]);
        let a = placement(&g, [0.0, 100.0, 0.0], 192.33, 0.0);
        assert_eq!(a.camera, CameraPos::Below);
        assert_eq!(a.cell, (0, 0));
        assert!((a.offset[2] + 3.96).abs() < 1e-5);
        let b = placement(&g, [0.0, 100.0, 0.0], 192.33, 400.0);
        // 400 ticks = 12 blocks = one cell
        assert_eq!(b.cell, (1, 0));
        assert!(b.offset[0].abs() < 1e-3);
        assert_eq!(
            placement(&g, [0.0, 200.0, 0.0], 192.33, 0.0).camera,
            CameraPos::Above
        );
        assert_eq!(
            placement(&g, [0.0, 194.0, 0.0], 192.33, 0.0).camera,
            CameraPos::Inside
        );
        // wraps around the texture
        let far = placement(&g, [32.0 * 12.0 * 3.0 + 1.0, 100.0, 0.0], 192.33, 0.0);
        assert_eq!(far.cell, (0, 0));
    }

    #[test]
    fn only_visible_faces() {
        // one lone cell, two cells south-east of the camera's
        let g = grid(&[(2, 2)]);
        let m = build(&g, (0, 0), CameraPos::Below, 4);
        // bottom, north and west sides
        assert_eq!(m.indices.len(), 3 * 6);
        assert!(m.vertices.iter().any(|v| v.shade == 0.7));
        assert!(!m.vertices.iter().any(|v| v.shade == 1.0));
        // inside the cell itself: all faces from inside, top and bottom from outside
        let inside = build(&g, (2, 2), CameraPos::Inside, 4);
        assert_eq!(inside.indices.len(), (2 + 6) * 6);
        // nothing beyond the radius
        assert!(build(&g, (-6, 0), CameraPos::Below, 4).indices.is_empty());
    }

    #[test]
    fn faces_point_outwards() {
        for f in FACES {
            let c = f.corners();
            let a = glam::Vec3::from(c[1]) - glam::Vec3::from(c[0]);
            let b = glam::Vec3::from(c[2]) - glam::Vec3::from(c[0]);
            let n = a.cross(b);
            let center = (glam::Vec3::from(c[0]) + glam::Vec3::from(c[2])) * 0.5;
            assert!(n.dot(center - glam::Vec3::splat(0.5)) > 0.0);
        }
    }

    #[test]
    fn procedural_clouds_are_partly_cloudy() {
        let g = CloudGrid::procedural();
        let filled = g.cells.iter().filter(|&&c| c).count() as f32 / g.cells.len() as f32;
        assert!((0.15..0.5).contains(&filled), "{filled}");
    }
}
