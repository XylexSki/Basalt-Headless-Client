//! Item icons (flat textures or small isometric block renders) and GUI
//! sprites, prepared once when textures load.

use std::collections::HashMap;

use image::{Rgba, RgbaImage};
use serde_json::Value;

use super::{
    assets::ResourcePack,
    blocks::BlockTable,
    model::{Baker, Dir, ModelRef, Quad, TextureSet},
};

/// Icon size in pixels.
pub const ICON: u32 = 48;

/// The model (and tint colors per layer) an item definition shows in the
/// inventory.
fn item_model(def: &Value) -> Option<(String, Vec<u32>)> {
    let mut queue = vec![&def["model"]];
    while let Some(v) = (!queue.is_empty()).then(|| queue.remove(0)) {
        let Some(obj) = v.as_object() else {
            continue;
        };
        let ty = obj.get("type").and_then(|t| t.as_str()).unwrap_or_default();
        match ty {
            "minecraft:model" | "model" => {
                let model = obj.get("model")?.as_str()?.to_owned();
                let tints = obj
                    .get("tints")
                    .and_then(|t| t.as_array())
                    .map(|a| a.iter().map(tint_color).collect())
                    .unwrap_or_default();
                return Some((model, tints));
            }
            "minecraft:special" | "special" => {
                if let Some(base) = obj.get("base").and_then(|b| b.as_str()) {
                    return Some((base.to_owned(), Vec::new()));
                }
            }
            _ => {}
        }
        for key in ["fallback", "on_false", "on_true", "model"] {
            if let Some(next) = obj.get(key) {
                queue.push(next);
            }
        }
        for key in ["cases", "entries"] {
            if let Some(list) = obj.get(key).and_then(|l| l.as_array()) {
                for e in list {
                    queue.push(&e["model"]);
                }
            }
        }
    }
    None
}

fn tint_color(t: &Value) -> u32 {
    let ty = t["type"].as_str().unwrap_or_default();
    if ty.ends_with("grass") {
        return 0x91BD59;
    }
    if ty.ends_with("foliage") {
        return 0x77AB2F;
    }
    let v = t.get("default").or_else(|| t.get("value"));
    match v.and_then(|v| v.as_i64()) {
        Some(argb) => (argb as u32) & 0xFFFFFF,
        None => 0xFFFFFF,
    }
}

/// Render every item's inventory icon.
pub fn render_item_icons(pack: &ResourcePack, table: &BlockTable) -> HashMap<String, RgbaImage> {
    let mut baker = Baker::new(pack);
    let mut out = HashMap::new();
    let mut ids: Vec<&String> = pack.items.keys().collect();
    ids.sort();
    for id in ids {
        let Some((model, tints)) = item_model(&pack.items[id]) else {
            continue;
        };
        let icon = if let Some(layers) = baker.item_layers(&model) {
            flat_icon(pack, &layers, &tints)
        } else if baker.has_elements(&model) {
            let quads = baker.bake(
                &ModelRef {
                    model: model.clone(),
                    x: 0,
                    y: 0,
                    uvlock: false,
                    weight: 1,
                },
                tints.first().copied().unwrap_or(0xFFFFFF),
            );
            Some(iso_icon(&quads, &baker.textures))
        } else {
            // drawn by code in vanilla (chests, beds, heads): use the block
            block_icon(id, table)
        };
        if let Some(icon) = icon {
            out.insert(id.clone(), icon);
        }
    }
    out
}

/// The icon of a block placed in the world, from the block table.
fn block_icon(id: &str, table: &BlockTable) -> Option<RgbaImage> {
    let kind: azalea::registry::builtin::BlockKind = id.parse().ok()?;
    let state = azalea::block::BlockState::from(kind);
    let info = table.get(state);
    let quads: Vec<Quad> = info
        .parts
        .iter()
        .filter_map(|alts| alts.first())
        .flat_map(|(_, q)| q.iter().cloned())
        .collect();
    if quads.is_empty() {
        return None;
    }
    Some(iso_icon(&quads, &table.textures))
}

fn flat_icon(pack: &ResourcePack, layers: &[String], tints: &[u32]) -> Option<RgbaImage> {
    let mut out: Option<RgbaImage> = None;
    for (i, layer) in layers.iter().enumerate() {
        let Some(img) = pack.image(layer) else {
            continue;
        };
        let img = if img.width() == 16 {
            img
        } else {
            image::imageops::resize(&img, 16, 16, image::imageops::FilterType::Nearest)
        };
        let tint = tints.get(i).copied().unwrap_or(0xFFFFFF);
        let base = out.get_or_insert_with(|| RgbaImage::new(16, 16));
        for (x, y, px) in img.enumerate_pixels() {
            if px[3] == 0 {
                continue;
            }
            let c = mul(*px, tint, 1.0);
            let dst = base.get_pixel_mut(x, y);
            *dst = blend(*dst, c);
        }
    }
    out.map(|img| image::imageops::resize(&img, ICON, ICON, image::imageops::FilterType::Nearest))
}

fn mul(px: Rgba<u8>, tint: u32, shade: f32) -> Rgba<u8> {
    let f = |c: u8, t: u32| ((c as f32) * (t as f32 / 255.0) * shade).round().min(255.0) as u8;
    Rgba([
        f(px[0], (tint >> 16) & 255),
        f(px[1], (tint >> 8) & 255),
        f(px[2], tint & 255),
        px[3],
    ])
}

fn blend(dst: Rgba<u8>, src: Rgba<u8>) -> Rgba<u8> {
    let a = src[3] as f32 / 255.0;
    let mix = |d: u8, s: u8| (s as f32 * a + d as f32 * (1.0 - a)).round() as u8;
    Rgba([
        mix(dst[0], src[0]),
        mix(dst[1], src[1]),
        mix(dst[2], src[2]),
        (src[3] as f32 + dst[3] as f32 * (1.0 - a))
            .round()
            .min(255.0) as u8,
    ])
}

/// Project a model like the inventory does (30° down, turned 225°).
fn project(p: [f32; 3]) -> [f32; 3] {
    let (x, y, z) = (p[0] - 0.5, p[1] - 0.5, p[2] - 0.5);
    // around Y by 225°
    let (s, c) = 225f32.to_radians().sin_cos();
    let (x, z) = (x * c + z * s, -x * s + z * c);
    // around X by 30°
    let (s, c) = 30f32.to_radians().sin_cos();
    let (y, z) = (y * c - z * s, y * s + z * c);
    [x, y, z]
}

/// A small software render of a block model.
pub fn iso_icon(quads: &[Quad], textures: &TextureSet) -> RgbaImage {
    let size = ICON as f32;
    // a full cube spans √2 wide after the 45° turn; fit it with a margin
    let scale = size / 1.62;
    let mut img = RgbaImage::new(ICON, ICON);
    let mut depth = vec![f32::MIN; (ICON * ICON) as usize];
    let to_screen = |p: [f32; 3]| {
        let q = project(p);
        [size / 2.0 + q[0] * scale, size / 2.0 - q[1] * scale, q[2]]
    };
    for q in quads {
        // vanilla's inventory lighting: top bright, sides darker
        let shade = match q.face {
            Dir::Up => 1.0,
            Dir::Down => 0.45,
            Dir::North | Dir::South => 0.8,
            Dir::West | Dir::East => 0.62,
        };
        let pts: Vec<[f32; 3]> = q.pos.iter().map(|p| to_screen(*p)).collect();
        for tri in [[0usize, 1, 2], [0, 2, 3]] {
            raster(
                &mut img,
                &mut depth,
                [pts[tri[0]], pts[tri[1]], pts[tri[2]]],
                [q.uv[tri[0]], q.uv[tri[1]], q.uv[tri[2]]],
                textures,
                q.tex,
                q.color,
                shade,
            );
        }
    }
    img
}

#[allow(clippy::too_many_arguments)]
fn raster(
    img: &mut RgbaImage,
    depth: &mut [f32],
    p: [[f32; 3]; 3],
    uv: [[f32; 2]; 3],
    textures: &TextureSet,
    tex: u32,
    tint: u32,
    shade: f32,
) {
    let area =
        (p[1][0] - p[0][0]) * (p[2][1] - p[0][1]) - (p[2][0] - p[0][0]) * (p[1][1] - p[0][1]);
    if area.abs() < 1e-6 {
        return;
    }
    let min_x = p
        .iter()
        .map(|v| v[0])
        .fold(f32::MAX, f32::min)
        .floor()
        .max(0.0) as u32;
    let max_x = p
        .iter()
        .map(|v| v[0])
        .fold(f32::MIN, f32::max)
        .ceil()
        .min(ICON as f32 - 1.0) as u32;
    let min_y = p
        .iter()
        .map(|v| v[1])
        .fold(f32::MAX, f32::min)
        .floor()
        .max(0.0) as u32;
    let max_y = p
        .iter()
        .map(|v| v[1])
        .fold(f32::MIN, f32::max)
        .ceil()
        .min(ICON as f32 - 1.0) as u32;
    let layer = textures
        .layers
        .get(tex as usize)
        .unwrap_or(&textures.layers[0]);
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
            let w0 = ((p[1][0] - px) * (p[2][1] - py) - (p[2][0] - px) * (p[1][1] - py)) / area;
            let w1 = ((p[2][0] - px) * (p[0][1] - py) - (p[0][0] - px) * (p[2][1] - py)) / area;
            let w2 = 1.0 - w0 - w1;
            if w0 < -1e-4 || w1 < -1e-4 || w2 < -1e-4 {
                continue;
            }
            let z = w0 * p[0][2] + w1 * p[1][2] + w2 * p[2][2];
            let di = (y * ICON + x) as usize;
            if z <= depth[di] {
                continue;
            }
            let u = w0 * uv[0][0] + w1 * uv[1][0] + w2 * uv[2][0];
            let v = w0 * uv[0][1] + w1 * uv[1][1] + w2 * uv[2][1];
            let tx = ((u.rem_euclid(1.0)) * 16.0).floor().clamp(0.0, 15.0) as usize;
            let ty = ((v.rem_euclid(1.0)) * 16.0).floor().clamp(0.0, 15.0) as usize;
            let o = (ty * 16 + tx) * 4;
            let texel = Rgba([layer[o], layer[o + 1], layer[o + 2], layer[o + 3]]);
            if texel[3] < 128 {
                continue;
            }
            depth[di] = z;
            let c = mul(Rgba([texel[0], texel[1], texel[2], 255]), tint, shade);
            img.put_pixel(x, y, c);
        }
    }
}

/// HUD sprites and container backgrounds.
pub fn gui_sprites(pack: &ResourcePack) -> HashMap<String, RgbaImage> {
    let mut out = HashMap::new();
    for name in pack.textures.keys() {
        if name.starts_with("gui/sprites/hud/")
            || name.starts_with("gui/sprites/icon/ping")
            || name.starts_with("gui/container/")
            || name.starts_with("entity/player/")
        {
            // full images (container backgrounds aren't animated)
            let Some(bytes) = pack.textures.get(name) else {
                continue;
            };
            if let Ok(img) = image::load_from_memory_with_format(bytes, image::ImageFormat::Png) {
                out.insert(name.clone(), img.into_rgba8());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_item_models() {
        let def = serde_json::json!({"model": {"type": "minecraft:model", "model": "minecraft:item/apple"}});
        assert_eq!(item_model(&def).unwrap().0, "minecraft:item/apple");
        let def = serde_json::json!({"model": {"type": "minecraft:select", "cases": [],
            "fallback": {"type": "minecraft:model", "model": "minecraft:item/leather_helmet",
            "tints": [{"type": "minecraft:dye", "default": -6265536}]}}});
        let (m, t) = item_model(&def).unwrap();
        assert_eq!(m, "minecraft:item/leather_helmet");
        assert_eq!(t, vec![0xA06540]);
    }

    #[test]
    fn renders_icons() {
        let Some(jar) = super::super::assets::tests::test_jar() else {
            return;
        };
        let pack = ResourcePack::load(&jar).unwrap();
        let table = BlockTable::from_pack(&pack);
        let icons = render_item_icons(&pack, &table);
        for id in [
            "diamond_sword",
            "stone",
            "oak_stairs",
            "chest",
            "leather_helmet",
            "torch",
        ] {
            let icon = icons.get(id).unwrap_or_else(|| panic!("no icon for {id}"));
            let opaque = icon.pixels().filter(|p| p[3] > 0).count();
            assert!(opaque > 100, "{id} icon is nearly empty ({opaque} px)");
        }
        if let Ok(dir) = std::env::var("BASALT_ICON_DUMP") {
            for id in [
                "stone",
                "grass_block",
                "furnace",
                "oak_stairs",
                "chest",
                "diamond_sword",
                "oak_fence",
            ] {
                icons[id].save(format!("{dir}/{id}.png")).unwrap();
            }
        }
    }
}
