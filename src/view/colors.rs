//! Colors for blocks and items when no textures are available.

use super::colors_data::{BLOCK_COLORS, ITEM_COLORS};

fn strip(id: &str) -> &str {
    id.strip_prefix("minecraft:").unwrap_or(id)
}

/// (top, side) colors of a block, if known.
pub fn block_colors(id: &str) -> Option<(u32, u32)> {
    let id = strip(id);
    BLOCK_COLORS
        .binary_search_by(|(name, _, _)| (*name).cmp(id))
        .ok()
        .map(|i| (BLOCK_COLORS[i].1, BLOCK_COLORS[i].2))
}

/// A representative color for an item or block id.
pub fn name_color(id: &str) -> u32 {
    let id = strip(id);
    if let Ok(i) = ITEM_COLORS.binary_search_by(|(name, _)| (*name).cmp(id)) {
        return ITEM_COLORS[i].1;
    }
    if let Some((_, side)) = block_colors(id) {
        return side;
    }
    // stable pseudo-random color for anything unknown
    let h = id
        .bytes()
        .fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32);
    let hue = (h % 360) as f32;
    hsv(hue, 0.35, 0.8)
}

fn hsv(h: f32, s: f32, v: f32) -> u32 {
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match (h / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let f = |v: f32| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u32;
    (f(r) << 16) | (f(g) << 8) | f(b)
}

/// Colors for entity boxes in the 3D view.
pub fn entity_color(kind: &str) -> u32 {
    let k = strip(kind);
    let table: &[(&str, u32)] = &[
        ("zombie", 0x3F7A3A),
        ("husk", 0x8C7B55),
        ("drowned", 0x4A8C8C),
        ("skeleton", 0xC8C8C8),
        ("stray", 0x9FB3B5),
        ("wither_skeleton", 0x2E2E2E),
        ("creeper", 0x4CB33A),
        ("spider", 0x3A2F2A),
        ("cave_spider", 0x1F3C4A),
        ("enderman", 0x161616),
        ("slime", 0x6BC25A),
        ("magma_cube", 0x8A2F12),
        ("witch", 0x4D2A63),
        ("blaze", 0xE8A82F),
        ("ghast", 0xF0F0F0),
        ("piglin", 0xD9967A),
        ("zombified_piglin", 0xC98A7A),
        ("hoglin", 0xA86A55),
        ("pillager", 0x5A5A5A),
        ("vindicator", 0x4A4A55),
        ("evoker", 0x3A3A44),
        ("phantom", 0x3D4A7A),
        ("warden", 0x0F2A33),
        ("cow", 0x4A3426),
        ("mooshroom", 0xA22A2A),
        ("pig", 0xF0A0A0),
        ("sheep", 0xE8E8E8),
        ("chicken", 0xF4F4F4),
        ("horse", 0x8A5A33),
        ("donkey", 0x7A6A5A),
        ("mule", 0x5A4030),
        ("wolf", 0xD8D2CC),
        ("cat", 0xD9A35A),
        ("ocelot", 0xE0C060),
        ("fox", 0xE07A2E),
        ("rabbit", 0xA8865A),
        ("villager", 0x7A5A3D),
        ("wandering_trader", 0x3D4E7A),
        ("iron_golem", 0xC8C3B8),
        ("snow_golem", 0xF4F8FF),
        ("bee", 0xE8C33A),
        ("parrot", 0xE03A2E),
        ("squid", 0x2E4A6A),
        ("glow_squid", 0x2EA8A0),
        ("dolphin", 0x8A9EB3),
        ("turtle", 0x4A8C3A),
        ("axolotl", 0xF0A0C0),
        ("frog", 0xC0803A),
        ("goat", 0xE0DCD0),
        ("llama", 0xD8C8A8),
        ("panda", 0xF0F0F0),
        ("polar_bear", 0xF4F4EE),
        ("bat", 0x3A3028),
        ("armor_stand", 0xB08A5A),
        ("item_frame", 0xA67A4E),
        ("boat", 0x9A7448),
        ("minecart", 0x7A7A80),
        ("experience_orb", 0x9BE05A),
        ("arrow", 0xB8B8B8),
        ("tnt", 0xD9412B),
        ("falling_block", 0xB0A890),
        ("end_crystal", 0xC88AE0),
        ("ender_dragon", 0x1E1A24),
        ("wither", 0x2A2A2A),
    ];
    for (name, color) in table {
        if k == *name {
            return *color;
        }
    }
    for (name, color) in table {
        if k.contains(name) {
            return *color;
        }
    }
    0xA0A0A0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_are_sorted_for_binary_search() {
        assert!(BLOCK_COLORS.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(ITEM_COLORS.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(block_colors("minecraft:stone").is_some());
        assert!(block_colors("grass_block").is_some());
        assert_ne!(name_color("diamond_sword"), name_color("stone"));
    }
}
