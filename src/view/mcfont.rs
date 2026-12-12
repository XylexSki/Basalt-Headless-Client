//! The game's text font: the bitmap sheets listed in
//! `font/include/default.json` (ascii, accented, non-Latin European), with
//! each glyph's size and advance worked out like `BitmapProvider` does.

use std::collections::HashMap;

use image::RgbaImage;

use super::assets::{ResourcePack, strip_ns};

#[derive(Clone, Copy, Debug)]
pub struct Glyph {
    pub sheet: usize,
    /// The glyph's cell in the sheet (pixels).
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    /// Screen pixels per sheet pixel (`height / cell height`).
    pub scale: f32,
    /// How far the next glyph starts (GUI pixels).
    pub advance: f32,
    /// Where the glyph's top is, below the line's top (GUI pixels).
    pub top: f32,
}

pub struct FontSheets {
    pub sheets: Vec<RgbaImage>,
    pub glyphs: HashMap<char, Glyph>,
}

/// `BitmapProvider.Definition.getActualGlyphWidth`: the rightmost column with
/// a visible pixel, plus one.
fn actual_width(img: &RgbaImage, cw: u32, ch: u32, col: u32, row: u32) -> u32 {
    for x in (0..cw).rev() {
        for y in 0..ch {
            if img.get_pixel(col * cw + x, row * ch + y)[3] != 0 {
                return x + 1;
            }
        }
    }
    0
}

impl FontSheets {
    pub fn load(pack: &ResourcePack) -> Option<FontSheets> {
        let def = pack.fonts.get("include/default")?;
        let mut out = FontSheets {
            sheets: Vec::new(),
            glyphs: HashMap::new(),
        };
        for provider in def["providers"].as_array()? {
            if provider["type"].as_str() != Some("bitmap") {
                continue;
            }
            let Some(file) = provider["file"].as_str() else {
                continue;
            };
            let key = strip_ns(file).trim_end_matches(".png");
            let Some(bytes) = pack.textures.get(key) else {
                continue;
            };
            let Ok(img) = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
            else {
                continue;
            };
            let img = img.into_rgba8();
            let rows: Vec<Vec<char>> = provider["chars"]
                .as_array()
                .map(|r| {
                    r.iter()
                        .filter_map(|s| s.as_str())
                        .map(|s| s.chars().collect())
                        .collect()
                })
                .unwrap_or_default();
            let cols = rows.first().map_or(0, |r| r.len()) as u32;
            if rows.is_empty() || cols == 0 {
                continue;
            }
            let cw = img.width() / cols;
            let ch = img.height() / rows.len() as u32;
            if cw == 0 || ch == 0 {
                continue;
            }
            let height = provider["height"].as_f64().unwrap_or(8.0) as f32;
            let ascent = provider["ascent"].as_f64().unwrap_or(7.0) as f32;
            let scale = height / ch as f32;
            let sheet = out.sheets.len();
            for (row, chars) in rows.iter().enumerate() {
                for (col, &c) in chars.iter().enumerate() {
                    // the first provider with a character wins
                    if c == '\0' || out.glyphs.contains_key(&c) {
                        continue;
                    }
                    let width = actual_width(&img, cw, ch, col as u32, row as u32);
                    out.glyphs.insert(
                        c,
                        Glyph {
                            sheet,
                            x: col as u32 * cw,
                            y: row as u32 * ch,
                            w: cw,
                            h: ch,
                            scale,
                            advance: (0.5 + width as f32 * scale).floor() + 1.0,
                            top: 7.0 - ascent,
                        },
                    );
                }
            }
            out.sheets.push(img);
        }
        (!out.glyphs.is_empty()).then_some(out)
    }
}
