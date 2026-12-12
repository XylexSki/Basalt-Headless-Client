//! Text in the game's own font, for the 3D view's sidebar and player list.
//! Glyphs come from the font sheets in the loaded client jar; characters the
//! sheets don't have (symbols, other scripts) use the UI font instead.

use std::sync::Arc;

use eframe::egui::{
    self, Color32, ColorImage, Pos2, Rect, TextureHandle, TextureOptions, pos2, vec2,
};
use parking_lot::Mutex;

use crate::{
    chat::{Span, StyledText},
    view::mcfont::FontSheets,
};

struct Loaded {
    generation: u64,
    font: Arc<FontSheets>,
    textures: Vec<TextureHandle>,
}

static CACHE: Mutex<Option<Loaded>> = Mutex::new(None);

/// The font sheets as textures (made on first use for each asset load).
fn font(ctx: &egui::Context) -> Option<(Arc<FontSheets>, Vec<egui::TextureId>)> {
    let assets = crate::view::assets().ready()?;
    let font = assets.font.clone()?;
    let mut cache = CACHE.lock();
    if cache
        .as_ref()
        .is_none_or(|c| c.generation != assets.generation)
    {
        let textures = font
            .sheets
            .iter()
            .enumerate()
            .map(|(i, img)| {
                ctx.load_texture(
                    format!("mc_font/{i}"),
                    ColorImage::from_rgba_unmultiplied(
                        [img.width() as usize, img.height() as usize],
                        img.as_raw(),
                    ),
                    TextureOptions::NEAREST,
                )
            })
            .collect();
        *cache = Some(Loaded {
            generation: assets.generation,
            font,
            textures,
        });
    }
    let c = cache.as_ref()?;
    Some((c.font.clone(), c.textures.iter().map(|t| t.id()).collect()))
}

/// Private-use characters only mean something with the server's resource
/// pack (custom icons); they'd come out as Basalt's own icons, so they're
/// left blank (the width of an icon).
pub fn is_private_use(c: char) -> bool {
    matches!(c as u32, 0xE000..=0xF8FF | 0xF0000..=0x10FFFF)
}

const ICON_GAP: f32 = 8.0;

fn fallback_font(s: f32) -> egui::FontId {
    egui::FontId::proportional(8.5 * s)
}

/// One character's advance (GUI pixels).
fn advance(ctx: &egui::Context, font: Option<&FontSheets>, c: char, bold: bool) -> f32 {
    let bold_extra = if bold { 1.0 } else { 0.0 };
    if c == ' ' {
        return 4.0 + bold_extra;
    }
    if c == '\u{200c}' {
        return 0.0;
    }
    if is_private_use(c) {
        return ICON_GAP;
    }
    if let Some(g) = font.and_then(|f| f.glyphs.get(&c)) {
        return g.advance + bold_extra;
    }
    // the UI font at one point per GUI pixel, plus the game's 1 px gap
    let w = ctx.fonts_mut(|f| f.glyph_width(&fallback_font(1.0), c));
    w.round().max(1.0) + 1.0 + bold_extra
}

/// Split text into lines at `\n` (keeping each span's style).
pub fn lines(text: &StyledText) -> Vec<StyledText> {
    let mut out = vec![StyledText::default()];
    for span in &text.spans {
        for (i, part) in span.text.split('\n').enumerate() {
            if i > 0 {
                out.push(StyledText::default());
            }
            let mut s = span.clone();
            s.text = part.to_owned();
            if let Some(line) = out.last_mut() {
                line.push(s);
            }
        }
    }
    if out
        .iter()
        .all(|l| l.spans.iter().all(|s| s.text.is_empty()))
    {
        return Vec::new();
    }
    out
}

/// How wide some text is (GUI pixels).
pub fn width(ctx: &egui::Context, text: &StyledText) -> f32 {
    let loaded = font(ctx);
    let f = loaded.as_ref().map(|(f, _)| f.as_ref());
    text.spans
        .iter()
        .flat_map(|s| s.text.chars().map(move |c| (c, s.bold)))
        .map(|(c, bold)| advance(ctx, f, c, bold))
        .sum()
}

fn span_color(span: &Span) -> Color32 {
    let c = if span.color == crate::chat::KIND_COLOR {
        0xFFFFFF
    } else {
        span.color
    };
    Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

/// Draw text with its top-left at `pos`; `s` is screen pixels per GUI pixel.
/// `color` multiplies every span's own color (`WHITE` keeps them), like the
/// game's text color argument.
pub fn draw(
    painter: &egui::Painter,
    pos: Pos2,
    s: f32,
    text: &StyledText,
    shadow: bool,
    tint: Color32,
) -> f32 {
    let ctx = painter.ctx().clone();
    let loaded = font(&ctx);
    let mut layers: Vec<(f32, bool)> = Vec::new();
    if shadow {
        layers.push((1.0, true));
    }
    layers.push((0.0, false));
    let mut end = pos.x;
    for (offset, is_shadow) in layers {
        let mut x = pos.x + offset * s;
        let y = pos.y + offset * s;
        for span in &text.spans {
            let base = span_color(span);
            let mut color = Color32::from_rgba_unmultiplied(
                (base.r() as u16 * tint.r() as u16 / 255) as u8,
                (base.g() as u16 * tint.g() as u16 / 255) as u8,
                (base.b() as u16 * tint.b() as u16 / 255) as u8,
                tint.a(),
            );
            if is_shadow {
                // ARGB.scaleRGB(color, 0.25)
                color = Color32::from_rgba_unmultiplied(
                    color.r() / 4,
                    color.g() / 4,
                    color.b() / 4,
                    color.a(),
                );
            }
            for c in span.text.chars() {
                let adv = advance(&ctx, loaded.as_ref().map(|(f, _)| f.as_ref()), c, span.bold);
                if c != ' ' && !is_private_use(c) {
                    let passes = if span.bold { 2 } else { 1 };
                    for pass in 0..passes {
                        let px = x + pass as f32 * s;
                        draw_char(painter, &loaded, pos2(px, y), s, c, color, span.italic);
                    }
                }
                if span.underlined || span.strikethrough {
                    let line_y = if span.underlined {
                        y + 9.0 * s
                    } else {
                        y + 4.5 * s
                    };
                    painter.rect_filled(
                        Rect::from_min_size(pos2(x - s, line_y - s), vec2(adv * s + s, s)),
                        0.0,
                        color,
                    );
                }
                x += adv * s;
            }
        }
        if !is_shadow {
            end = x;
        }
    }
    end
}

#[allow(clippy::too_many_arguments)]
fn draw_char(
    painter: &egui::Painter,
    loaded: &Option<(Arc<FontSheets>, Vec<egui::TextureId>)>,
    at: Pos2,
    s: f32,
    c: char,
    color: Color32,
    italic: bool,
) {
    if let Some((font, textures)) = loaded
        && let Some(g) = font.glyphs.get(&c)
        && let Some(tex) = textures.get(g.sheet)
    {
        let sheet = &font.sheets[g.sheet];
        let (sw, sh) = (sheet.width() as f32, sheet.height() as f32);
        let uv = Rect::from_min_max(
            pos2(g.x as f32 / sw, g.y as f32 / sh),
            pos2((g.x + g.w) as f32 / sw, (g.y + g.h) as f32 / sh),
        );
        let rect = Rect::from_min_size(
            pos2(at.x, at.y + g.top * s),
            vec2(g.w as f32 * g.scale * s, g.h as f32 * g.scale * s),
        );
        if italic {
            // the game slants glyphs by moving the top edge right
            let mut mesh = egui::Mesh::with_texture(*tex);
            let skew = 1.0 * s;
            let idx = mesh.vertices.len() as u32;
            mesh.vertices.push(egui::epaint::Vertex {
                pos: rect.left_top() + vec2(skew, 0.0),
                uv: uv.left_top(),
                color,
            });
            mesh.vertices.push(egui::epaint::Vertex {
                pos: rect.right_top() + vec2(skew, 0.0),
                uv: uv.right_top(),
                color,
            });
            mesh.vertices.push(egui::epaint::Vertex {
                pos: rect.right_bottom(),
                uv: uv.right_bottom(),
                color,
            });
            mesh.vertices.push(egui::epaint::Vertex {
                pos: rect.left_bottom(),
                uv: uv.left_bottom(),
                color,
            });
            mesh.indices
                .extend([idx, idx + 1, idx + 2, idx, idx + 2, idx + 3]);
            painter.add(egui::Shape::mesh(mesh));
        } else {
            painter.image(*tex, rect, uv, color);
        }
        return;
    }
    painter.text(
        pos2(at.x, at.y - 0.5 * s),
        egui::Align2::LEFT_TOP,
        c,
        fallback_font(s),
        color,
    );
}
