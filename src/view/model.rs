//! Minecraft's JSON block models: choosing a model for a block state and
//! "baking" it into textured quads.

use std::{collections::HashMap, sync::Arc};

use serde_json::Value;

use super::assets::{ResourcePack, strip_ns};

/// A block face direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Dir {
    Down = 0,
    Up = 1,
    North = 2,
    South = 3,
    West = 4,
    East = 5,
}

impl Dir {
    pub const ALL: [Dir; 6] = [
        Dir::Down,
        Dir::Up,
        Dir::North,
        Dir::South,
        Dir::West,
        Dir::East,
    ];

    pub fn from_name(s: &str) -> Option<Dir> {
        Some(match s {
            "down" | "bottom" => Dir::Down,
            "up" | "top" => Dir::Up,
            "north" => Dir::North,
            "south" => Dir::South,
            "west" => Dir::West,
            "east" => Dir::East,
            _ => return None,
        })
    }

    pub fn normal(self) -> [i32; 3] {
        match self {
            Dir::Down => [0, -1, 0],
            Dir::Up => [0, 1, 0],
            Dir::North => [0, 0, -1],
            Dir::South => [0, 0, 1],
            Dir::West => [-1, 0, 0],
            Dir::East => [1, 0, 0],
        }
    }

    pub fn opposite(self) -> Dir {
        match self {
            Dir::Down => Dir::Up,
            Dir::Up => Dir::Down,
            Dir::North => Dir::South,
            Dir::South => Dir::North,
            Dir::West => Dir::East,
            Dir::East => Dir::West,
        }
    }

    /// The direction closest to a vector.
    pub fn from_vector(v: [f32; 3]) -> Dir {
        let [x, y, z] = v;
        let (ax, ay, az) = (x.abs(), y.abs(), z.abs());
        if ay >= ax && ay >= az {
            if y >= 0.0 { Dir::Up } else { Dir::Down }
        } else if ax >= az {
            if x >= 0.0 { Dir::East } else { Dir::West }
        } else if z >= 0.0 {
            Dir::South
        } else {
            Dir::North
        }
    }

    /// Vanilla's directional shading.
    pub fn shade(self) -> f32 {
        match self {
            Dir::Up => 1.0,
            Dir::Down => 0.5,
            Dir::North | Dir::South => 0.8,
            Dir::West | Dir::East => 0.6,
        }
    }
}

/// A textured quad in block space (0..1).
#[derive(Clone, Debug, PartialEq)]
pub struct Quad {
    pub pos: [[f32; 3]; 4],
    pub uv: [[f32; 2]; 4],
    /// Texture layer (0 is plain white).
    pub tex: u32,
    /// RGB multiplier (biome tint or the fallback color).
    pub color: u32,
    /// Skip the quad when the neighbor in this direction hides it.
    pub cull: Option<Dir>,
    /// Which way the quad faces (for shading and lighting).
    pub face: Dir,
    pub shade: bool,
}

impl Quad {
    /// Whether this quad covers its whole block face, flush with the block's
    /// boundary.
    pub fn covers_full_face(&self) -> bool {
        let axis = match self.face {
            Dir::Down | Dir::Up => 1,
            Dir::North | Dir::South => 2,
            Dir::West | Dir::East => 0,
        };
        let edge = if matches!(self.face, Dir::Up | Dir::South | Dir::East) {
            1.0
        } else {
            0.0
        };
        if self.pos.iter().any(|p| (p[axis] - edge).abs() > 1e-4) {
            return false;
        }
        let (a, b) = match axis {
            0 => (1, 2),
            1 => (0, 2),
            _ => (0, 1),
        };
        let min_a = self.pos.iter().map(|p| p[a]).fold(f32::MAX, f32::min);
        let max_a = self.pos.iter().map(|p| p[a]).fold(f32::MIN, f32::max);
        let min_b = self.pos.iter().map(|p| p[b]).fold(f32::MAX, f32::min);
        let max_b = self.pos.iter().map(|p| p[b]).fold(f32::MIN, f32::max);
        min_a < 1e-4 && max_a > 1.0 - 1e-4 && min_b < 1e-4 && max_b > 1.0 - 1e-4
    }
}

/// How a texture's pixels are blended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Layer {
    Solid = 0,
    Cutout = 1,
    Translucent = 2,
}

/// Block textures collected while baking, indexed by layer number.
pub struct TextureSet {
    /// RGBA pixels per layer (16×16). Layer 0 is white.
    pub layers: Vec<Vec<u8>>,
    pub kind: Vec<Layer>,
    index: HashMap<String, u32>,
}

pub const TEX_SIZE: u32 = 16;

impl Default for TextureSet {
    fn default() -> Self {
        Self {
            layers: vec![vec![255; (TEX_SIZE * TEX_SIZE * 4) as usize]],
            kind: vec![Layer::Solid],
            index: HashMap::new(),
        }
    }
}

impl TextureSet {
    /// The layer for a texture name, loading it on first use (`None` if the
    /// pack doesn't have it).
    pub fn get_or_load(&mut self, pack: &ResourcePack, name: &str) -> Option<u32> {
        let name = strip_ns(name);
        if let Some(&i) = self.index.get(name) {
            return Some(i);
        }
        let img = pack.image(name)?;
        Some(self.add_image(name, img))
    }

    /// Add an image under a name (resized to a layer), or return the layer
    /// already added under that name.
    pub fn add_image(&mut self, name: &str, img: image::RgbaImage) -> u32 {
        if let Some(&i) = self.index.get(name) {
            return i;
        }
        let img = if img.dimensions() == (TEX_SIZE, TEX_SIZE) {
            img
        } else {
            image::imageops::resize(
                &img,
                TEX_SIZE,
                TEX_SIZE,
                image::imageops::FilterType::Nearest,
            )
        };
        let mut kind = Layer::Solid;
        for px in img.pixels() {
            match px[3] {
                255 => {}
                0 => kind = kind.max(Layer::Cutout),
                _ => kind = Layer::Translucent,
            }
        }
        let i = self.layers.len() as u32;
        self.layers.push(img.into_raw());
        self.kind.push(kind);
        self.index.insert(name.to_owned(), i);
        i
    }

    pub fn index_of(&self, name: &str) -> Option<u32> {
        self.index.get(strip_ns(name)).copied()
    }
}

/// A model with its parents' textures and elements merged in.
struct Resolved {
    textures: HashMap<String, String>,
    elements: Option<Arc<Vec<Value>>>,
    ambient_occlusion: bool,
    /// Built from flat texture layers (item/generated).
    generated: bool,
}

/// One model reference from a blockstate (with rotation).
#[derive(Clone, Debug, PartialEq)]
pub struct ModelRef {
    pub model: String,
    pub x: i32,
    pub y: i32,
    pub uvlock: bool,
    pub weight: u32,
}

impl ModelRef {
    fn parse(v: &Value) -> Option<ModelRef> {
        Some(ModelRef {
            model: v["model"].as_str()?.to_owned(),
            x: v["x"].as_i64().unwrap_or(0) as i32,
            y: v["y"].as_i64().unwrap_or(0) as i32,
            uvlock: v["uvlock"].as_bool().unwrap_or(false),
            weight: v["weight"].as_u64().unwrap_or(1).max(1) as u32,
        })
    }

    fn list(v: &Value) -> Vec<ModelRef> {
        match v {
            Value::Array(a) => a.iter().filter_map(ModelRef::parse).collect(),
            other => ModelRef::parse(other).into_iter().collect(),
        }
    }
}

/// Which models make up a block state: each inner vec is a list of weighted
/// alternatives (one is chosen per position); all groups are drawn.
pub fn select_models(blockstate: &Value, props: &HashMap<&str, &str>) -> Vec<Vec<ModelRef>> {
    if let Some(variants) = blockstate["variants"].as_object() {
        for (key, value) in variants {
            if variant_matches(key, props) {
                return vec![ModelRef::list(value)];
            }
        }
        return Vec::new();
    }
    let mut out = Vec::new();
    if let Some(parts) = blockstate["multipart"].as_array() {
        for part in parts {
            let applies = match part.get("when") {
                None => true,
                Some(when) => when_matches(when, props),
            };
            if applies {
                let models = ModelRef::list(&part["apply"]);
                if !models.is_empty() {
                    out.push(models);
                }
            }
        }
    }
    out
}

fn variant_matches(key: &str, props: &HashMap<&str, &str>) -> bool {
    if key.is_empty() || key == "normal" {
        return true;
    }
    key.split(',').all(|cond| match cond.split_once('=') {
        Some((k, v)) => props.get(k).is_some_and(|actual| *actual == v),
        None => true,
    })
}

fn when_matches(when: &Value, props: &HashMap<&str, &str>) -> bool {
    let Some(obj) = when.as_object() else {
        return false;
    };
    if let Some(any) = obj.get("OR").and_then(|v| v.as_array()) {
        return any.iter().any(|w| when_matches(w, props));
    }
    if let Some(all) = obj.get("AND").and_then(|v| v.as_array()) {
        return all.iter().all(|w| when_matches(w, props));
    }
    obj.iter().all(|(k, v)| {
        let wanted = match v {
            Value::String(s) => s.clone(),
            Value::Bool(b) => b.to_string(),
            Value::Number(n) => n.to_string(),
            _ => return false,
        };
        let negate = wanted.starts_with('!');
        let wanted = wanted.trim_start_matches('!');
        let hit = props
            .get(k.as_str())
            .is_some_and(|actual| wanted.split('|').any(|w| w == *actual));
        hit != negate
    })
}

/// Turns models into quads, caching resolved models and baked results.
pub struct Baker<'a> {
    pack: &'a ResourcePack,
    pub textures: TextureSet,
    resolved: HashMap<String, Option<Arc<Resolved>>>,
    baked: HashMap<BakeKey, Arc<Vec<Quad>>>,
}

/// Model name, x/y rotation, uvlock and tint.
type BakeKey = (String, i32, i32, bool, u32);

impl<'a> Baker<'a> {
    pub fn new(pack: &'a ResourcePack) -> Self {
        Self {
            pack,
            textures: TextureSet::default(),
            resolved: HashMap::new(),
            baked: HashMap::new(),
        }
    }

    fn resolve(&mut self, name: &str, depth: u32) -> Option<Arc<Resolved>> {
        let name = strip_ns(name).to_owned();
        if let Some(r) = self.resolved.get(&name) {
            return r.clone();
        }
        if depth > 16 {
            return None;
        }
        if name == "builtin/generated" {
            let r = Some(Arc::new(Resolved {
                textures: HashMap::new(),
                elements: None,
                ambient_occlusion: false,
                generated: true,
            }));
            self.resolved.insert(name, r.clone());
            return r;
        }
        let json = self.pack.models.get(&name).cloned();
        let result = json.map(|json| {
            let parent = json["parent"]
                .as_str()
                .and_then(|p| self.resolve(p, depth + 1));
            let mut textures = parent
                .as_ref()
                .map(|p| p.textures.clone())
                .unwrap_or_default();
            if let Some(t) = json["textures"].as_object() {
                for (k, v) in t {
                    if let Some(v) = v.as_str() {
                        textures.insert(k.clone(), v.to_owned());
                    }
                }
            }
            let elements = match json["elements"].as_array() {
                Some(e) => Some(Arc::new(e.clone())),
                None => parent.as_ref().and_then(|p| p.elements.clone()),
            };
            let ambient_occlusion = json["ambientocclusion"]
                .as_bool()
                .unwrap_or_else(|| parent.as_ref().is_none_or(|p| p.ambient_occlusion));
            let generated = parent.as_ref().is_some_and(|p| p.generated);
            Arc::new(Resolved {
                textures,
                elements,
                ambient_occlusion,
                generated,
            })
        });
        self.resolved.insert(name, result.clone());
        result
    }

    /// Resolve "#side" style references to a texture name.
    fn texture_name(textures: &HashMap<String, String>, reference: &str) -> Option<String> {
        let mut r = reference.to_owned();
        for _ in 0..12 {
            match r.strip_prefix('#') {
                Some(var) => r = textures.get(var)?.clone(),
                None => return Some(r),
            }
        }
        None
    }

    /// The particle texture of a model (used for blocks drawn by code in
    /// vanilla, like chests and signs).
    pub fn particle(&mut self, model: &str) -> Option<u32> {
        let resolved = self.resolve(model, 0)?;
        let name = Self::texture_name(&resolved.textures, "#particle")?;
        self.textures.get_or_load(self.pack, &name)
    }

    /// For flat item models (item/generated): their texture layers in
    /// order (layer0, layer1, ...). `None` for 3D models.
    pub fn item_layers(&mut self, model: &str) -> Option<Vec<String>> {
        let resolved = self.resolve(model, 0)?;
        if !resolved.generated {
            return None;
        }
        let mut layers = Vec::new();
        for i in 0..8 {
            match Self::texture_name(&resolved.textures, &format!("#layer{i}")) {
                Some(t) => layers.push(t),
                None => break,
            }
        }
        Some(layers)
    }

    /// Whether a model exists and has its own geometry.
    pub fn has_elements(&mut self, model: &str) -> bool {
        self.resolve(model, 0).is_some_and(|r| r.elements.is_some())
    }

    pub fn pack(&self) -> &'a ResourcePack {
        self.pack
    }

    /// Whether a model wants ambient occlusion.
    pub fn ambient_occlusion(&mut self, model: &str) -> bool {
        self.resolve(model, 0).is_none_or(|r| r.ambient_occlusion)
    }

    /// Bake one model reference. `tint` colors faces that have a tint index.
    pub fn bake(&mut self, r: &ModelRef, tint: u32) -> Arc<Vec<Quad>> {
        let key = (strip_ns(&r.model).to_owned(), r.x, r.y, r.uvlock, tint);
        if let Some(b) = self.baked.get(&key) {
            return b.clone();
        }
        let quads = Arc::new(self.bake_uncached(r, tint));
        self.baked.insert(key, quads.clone());
        quads
    }

    fn bake_uncached(&mut self, r: &ModelRef, tint: u32) -> Vec<Quad> {
        let Some(model) = self.resolve(&r.model, 0) else {
            return Vec::new();
        };
        let Some(elements) = model.elements.clone() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for el in elements.iter() {
            let (Some(from), Some(to)) = (vec3(&el["from"]), vec3(&el["to"])) else {
                continue;
            };
            let shade = el["shade"].as_bool().unwrap_or(true);
            let rotation = ElementRotation::parse(&el["rotation"]);
            let Some(faces) = el["faces"].as_object() else {
                continue;
            };
            for (face_name, face) in faces {
                let Some(dir) = Dir::from_name(face_name) else {
                    continue;
                };
                let Some(tex_ref) = face["texture"].as_str() else {
                    continue;
                };
                let tex = Self::texture_name(&model.textures, tex_ref)
                    .and_then(|name| self.textures.get_or_load(self.pack, &name))
                    .unwrap_or(0);
                let uv_rect = face["uv"]
                    .as_array()
                    .filter(|a| a.len() == 4)
                    .map(|a| {
                        [
                            a[0].as_f64().unwrap_or(0.0) as f32,
                            a[1].as_f64().unwrap_or(0.0) as f32,
                            a[2].as_f64().unwrap_or(16.0) as f32,
                            a[3].as_f64().unwrap_or(16.0) as f32,
                        ]
                    })
                    .unwrap_or_else(|| default_uv(dir, from, to));
                let uv_rotation = face["rotation"].as_i64().unwrap_or(0) as i32;
                let cull = face["cullface"].as_str().and_then(Dir::from_name);
                let tinted = face.get("tintindex").is_some_and(|t| !t.is_null());

                let mut pos = face_positions(dir, from, to);
                if let Some(rot) = &rotation {
                    for p in &mut pos {
                        *p = rot.apply(*p);
                    }
                }
                let mut uv = face_uvs(uv_rect, uv_rotation);
                // block-space positions
                let mut pos = pos.map(|p| [p[0] / 16.0, p[1] / 16.0, p[2] / 16.0]);
                let mut face_dir = dir;
                let mut cull_dir = cull;
                if r.x != 0 || r.y != 0 {
                    for p in &mut pos {
                        *p = rotate_block(*p, r.x, r.y);
                    }
                    face_dir = rotate_dir(dir, r.x, r.y);
                    cull_dir = cull.map(|c| rotate_dir(c, r.x, r.y));
                    if r.uvlock {
                        // keep textures aligned to the world, not the model
                        uv = locked_uvs(face_dir, &pos, uv_rect, uv);
                    }
                }
                // the closest axis decides shading for rotated quads
                let normal = quad_normal(&pos);
                let shade_dir = if rotation.is_some() {
                    Dir::from_vector(normal)
                } else {
                    face_dir
                };
                out.push(Quad {
                    pos,
                    uv,
                    tex,
                    color: if tinted { tint } else { 0xFFFFFF },
                    cull: cull_dir,
                    face: shade_dir,
                    shade,
                });
            }
        }
        out
    }
}

fn vec3(v: &Value) -> Option<[f32; 3]> {
    let a = v.as_array()?;
    if a.len() != 3 {
        return None;
    }
    Some([
        a[0].as_f64()? as f32,
        a[1].as_f64()? as f32,
        a[2].as_f64()? as f32,
    ])
}

/// UVs vanilla derives from the element's shape when a face has none.
fn default_uv(dir: Dir, from: [f32; 3], to: [f32; 3]) -> [f32; 4] {
    match dir {
        Dir::Down => [from[0], 16.0 - to[2], to[0], 16.0 - from[2]],
        Dir::Up => [from[0], from[2], to[0], to[2]],
        Dir::North => [16.0 - to[0], 16.0 - to[1], 16.0 - from[0], 16.0 - from[1]],
        Dir::South => [from[0], 16.0 - to[1], to[0], 16.0 - from[1]],
        Dir::West => [from[2], 16.0 - to[1], to[2], 16.0 - from[1]],
        Dir::East => [16.0 - to[2], 16.0 - to[1], 16.0 - from[2], 16.0 - from[1]],
    }
}

/// The four corners of a face, in vanilla's vertex order (FaceInfo).
fn face_positions(dir: Dir, from: [f32; 3], to: [f32; 3]) -> [[f32; 3]; 4] {
    let (x0, y0, z0) = (from[0], from[1], from[2]);
    let (x1, y1, z1) = (to[0], to[1], to[2]);
    match dir {
        Dir::Down => [[x0, y0, z1], [x0, y0, z0], [x1, y0, z0], [x1, y0, z1]],
        Dir::Up => [[x0, y1, z0], [x0, y1, z1], [x1, y1, z1], [x1, y1, z0]],
        Dir::North => [[x1, y1, z0], [x1, y0, z0], [x0, y0, z0], [x0, y1, z0]],
        Dir::South => [[x0, y1, z1], [x0, y0, z1], [x1, y0, z1], [x1, y1, z1]],
        Dir::West => [[x0, y1, z0], [x0, y0, z0], [x0, y0, z1], [x0, y1, z1]],
        Dir::East => [[x1, y1, z1], [x1, y0, z1], [x1, y0, z0], [x1, y1, z0]],
    }
}

/// Per-vertex UVs (0..1) for a face's uv rect and rotation (BlockFaceUV).
fn face_uvs(rect: [f32; 4], rotation: i32) -> [[f32; 2]; 4] {
    let shift = (rotation.rem_euclid(360) / 90) as usize;
    let mut out = [[0.0; 2]; 4];
    for (i, uv) in out.iter_mut().enumerate() {
        let s = (i + shift) % 4;
        let u = if s == 0 || s == 1 { rect[0] } else { rect[2] };
        let v = if s == 0 || s == 3 { rect[1] } else { rect[3] };
        *uv = [u / 16.0, v / 16.0];
    }
    out
}

/// UVs that stay aligned with the world after a model rotation (uvlock):
/// recomputed from where the vertices ended up.
fn locked_uvs(
    dir: Dir,
    pos: &[[f32; 3]; 4],
    rect: [f32; 4],
    fallback: [[f32; 2]; 4],
) -> [[f32; 2]; 4] {
    let _ = rect;
    let mut out = fallback;
    for (i, p) in pos.iter().enumerate() {
        let (x, y, z) = (p[0], p[1], p[2]);
        out[i] = match dir {
            Dir::Down => [x, 1.0 - z],
            Dir::Up => [x, z],
            Dir::North => [1.0 - x, 1.0 - y],
            Dir::South => [x, 1.0 - y],
            Dir::West => [z, 1.0 - y],
            Dir::East => [1.0 - z, 1.0 - y],
        };
    }
    out
}

struct ElementRotation {
    origin: [f32; 3],
    axis: usize,
    cos: f32,
    sin: f32,
    rescale: Option<f32>,
}

impl ElementRotation {
    fn parse(v: &Value) -> Option<ElementRotation> {
        let origin = vec3(&v["origin"]).unwrap_or([8.0, 8.0, 8.0]);
        let axis = match v["axis"].as_str()? {
            "x" => 0,
            "y" => 1,
            "z" => 2,
            _ => return None,
        };
        let angle = v["angle"].as_f64()? as f32;
        if angle == 0.0 {
            return None;
        }
        let rad = angle.to_radians();
        let rescale = v["rescale"]
            .as_bool()
            .unwrap_or(false)
            .then(|| 1.0 / rad.cos().abs().max(1e-3));
        Some(ElementRotation {
            origin,
            axis,
            cos: rad.cos(),
            sin: rad.sin(),
            rescale,
        })
    }

    fn apply(&self, p: [f32; 3]) -> [f32; 3] {
        let mut d = [
            p[0] - self.origin[0],
            p[1] - self.origin[1],
            p[2] - self.origin[2],
        ];
        let (c, s) = (self.cos, self.sin);
        d = match self.axis {
            // vanilla rotates elements counter-clockwise around the axis
            0 => [d[0], d[1] * c - d[2] * s, d[1] * s + d[2] * c],
            1 => [d[0] * c + d[2] * s, d[1], -d[0] * s + d[2] * c],
            _ => [d[0] * c - d[1] * s, d[0] * s + d[1] * c, d[2]],
        };
        if let Some(k) = self.rescale {
            for (i, v) in d.iter_mut().enumerate() {
                if i != self.axis {
                    *v *= k;
                }
            }
        }
        [
            d[0] + self.origin[0],
            d[1] + self.origin[1],
            d[2] + self.origin[2],
        ]
    }
}

/// Rotate a block-space point by a blockstate's x then y rotation
/// (multiples of 90°, around the block center).
pub fn rotate_block(p: [f32; 3], x: i32, y: i32) -> [f32; 3] {
    let mut v = [p[0] - 0.5, p[1] - 0.5, p[2] - 0.5];
    for _ in 0..(x.rem_euclid(360) / 90) {
        // up → north
        v = [v[0], v[2], -v[1]];
    }
    for _ in 0..(y.rem_euclid(360) / 90) {
        // north → east
        v = [-v[2], v[1], v[0]];
    }
    [v[0] + 0.5, v[1] + 0.5, v[2] + 0.5]
}

pub fn rotate_dir(d: Dir, x: i32, y: i32) -> Dir {
    let n = d.normal();
    let r = rotate_block(
        [
            n[0] as f32 * 0.5 + 0.5,
            n[1] as f32 * 0.5 + 0.5,
            n[2] as f32 * 0.5 + 0.5,
        ],
        x,
        y,
    );
    Dir::from_vector([r[0] - 0.5, r[1] - 0.5, r[2] - 0.5])
}

fn quad_normal(p: &[[f32; 3]; 4]) -> [f32; 3] {
    let a = [p[1][0] - p[0][0], p[1][1] - p[0][1], p[1][2] - p[0][2]];
    let b = [p[2][0] - p[0][0], p[2][1] - p[0][1], p[2][2] - p[0][2]];
    // vanilla vertex order is counter-clockwise seen from outside
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotations_follow_vanilla() {
        // y=90 turns north-facing things east
        assert_eq!(rotate_dir(Dir::North, 0, 90), Dir::East);
        assert_eq!(rotate_dir(Dir::East, 0, 90), Dir::South);
        // x=90 turns the top to the north; x=270 turns north to the top
        assert_eq!(rotate_dir(Dir::Up, 90, 0), Dir::North);
        assert_eq!(rotate_dir(Dir::North, 270, 0), Dir::Up);
        assert_eq!(rotate_dir(Dir::Up, 0, 90), Dir::Up);
    }

    #[test]
    fn face_normals_point_outwards() {
        for dir in Dir::ALL {
            let p = face_positions(dir, [0.0; 3], [16.0; 3]);
            let n = quad_normal(&p);
            assert_eq!(Dir::from_vector(n), dir, "{dir:?}");
        }
    }

    #[test]
    fn variant_and_multipart_matching() {
        let props: HashMap<&str, &str> =
            [("facing", "east"), ("half", "bottom"), ("north", "true")]
                .into_iter()
                .collect();
        assert!(variant_matches("facing=east,half=bottom", &props));
        assert!(!variant_matches("facing=west,half=bottom", &props));
        assert!(variant_matches("", &props));
        let when: Value = serde_json::json!({"OR": [{"north": "false"}, {"facing": "west|east"}]});
        assert!(when_matches(&when, &props));
        let when: Value = serde_json::json!({"north": "true", "half": "top"});
        assert!(!when_matches(&when, &props));
    }

    #[test]
    fn bakes_real_models() {
        let Some(jar) = super::super::assets::tests::test_jar() else {
            return;
        };
        let pack = ResourcePack::load(&jar).unwrap();
        let mut baker = Baker::new(&pack);
        let stone = baker.bake(
            &ModelRef {
                model: "minecraft:block/stone".into(),
                x: 0,
                y: 0,
                uvlock: false,
                weight: 1,
            },
            0xFFFFFF,
        );
        assert_eq!(stone.len(), 6);
        assert!(
            stone
                .iter()
                .all(|q| q.covers_full_face() && q.cull == Some(q.face))
        );
        assert!(stone.iter().all(|q| q.tex != 0));
        // a slab's top isn't at the block boundary, the bottom is
        let slab = baker.bake(
            &ModelRef {
                model: "block/oak_slab".into(),
                x: 0,
                y: 0,
                uvlock: false,
                weight: 1,
            },
            0xFFFFFF,
        );
        let top = slab.iter().find(|q| q.face == Dir::Up).unwrap();
        assert!(!top.covers_full_face());
        assert!(
            slab.iter()
                .find(|q| q.face == Dir::Down)
                .unwrap()
                .covers_full_face()
        );
        // grass is tinted and uses a cutout texture for its side overlay
        let grass = baker.bake(
            &ModelRef {
                model: "block/grass_block".into(),
                x: 0,
                y: 0,
                uvlock: false,
                weight: 1,
            },
            0x91BD59,
        );
        assert!(
            grass
                .iter()
                .any(|q| q.color == 0x91BD59 && q.face == Dir::Up)
        );
        let overlay = baker
            .textures
            .index_of("block/grass_block_side_overlay")
            .unwrap();
        assert_eq!(baker.textures.kind[overlay as usize], Layer::Cutout);
    }
}
