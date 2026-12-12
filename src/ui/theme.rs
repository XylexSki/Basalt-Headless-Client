//! Colors, fonts and the egui style.
//!
//! Colors come from a runtime [`Palette`] (a preset, optionally customized
//! on the Settings page), so every widget reads them through the accessor
//! functions below instead of constants.

use std::sync::Arc;

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Stroke,
    TextStyle, Visuals,
    style::{Selection, WidgetVisuals, Widgets},
};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

/// An RGB color as stored in the config.
pub type Rgb = [u8; 3];

/// All colors the interface uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Palette {
    /// Dark or light: decides text colors for Minecraft chat and code.
    pub dark: bool,
    /// Deepest background: consoles, editors, the page background.
    pub bg0: Rgb,
    /// Side bar and status bar.
    pub bg1: Rgb,
    /// Cards and windows.
    pub bg2: Rgb,
    /// Buttons, inputs, slots.
    pub bg3: Rgb,
    /// Hovered buttons.
    pub bg4: Rgb,
    pub border: Rgb,
    pub text: Rgb,
    pub text_dim: Rgb,
    pub text_faint: Rgb,
    pub accent: Rgb,
    pub success: Rgb,
    pub warning: Rgb,
    pub error: Rgb,
    pub info: Rgb,
}

const fn hex(c: u32) -> Rgb {
    [(c >> 16) as u8, (c >> 8) as u8, c as u8]
}

const DARK_STATUS: (Rgb, Rgb, Rgb, Rgb) =
    (hex(0x3FB950), hex(0xE3A72F), hex(0xF85149), hex(0x58A6FF));
const LIGHT_STATUS: (Rgb, Rgb, Rgb, Rgb) =
    (hex(0x1A7F37), hex(0x9A6700), hex(0xCF222E), hex(0x0969DA));

#[allow(clippy::too_many_arguments)]
const fn dark(
    bg0: u32,
    bg1: u32,
    bg2: u32,
    bg3: u32,
    bg4: u32,
    border: u32,
    text: u32,
    text_dim: u32,
    text_faint: u32,
    accent: u32,
) -> Palette {
    Palette {
        dark: true,
        bg0: hex(bg0),
        bg1: hex(bg1),
        bg2: hex(bg2),
        bg3: hex(bg3),
        bg4: hex(bg4),
        border: hex(border),
        text: hex(text),
        text_dim: hex(text_dim),
        text_faint: hex(text_faint),
        accent: hex(accent),
        success: DARK_STATUS.0,
        warning: DARK_STATUS.1,
        error: DARK_STATUS.2,
        info: DARK_STATUS.3,
    }
}

impl Palette {
    pub const BASALT: Palette = dark(
        0x0F1115, 0x14171C, 0x1A1E24, 0x22272F, 0x2B313A, 0x262B34, 0xE4E7EB, 0x9AA3AE, 0x67707C,
        0xFF7A45,
    );
    pub const MIDNIGHT: Palette = dark(
        0x0B0E17, 0x10141F, 0x161B29, 0x1E2435, 0x272E42, 0x232A3C, 0xE2E6F0, 0x97A0B8, 0x5F6884,
        0x7C93FF,
    );
    pub const GRAPHITE: Palette = dark(
        0x101010, 0x151515, 0x1B1B1B, 0x242424, 0x2E2E2E, 0x2A2A2A, 0xE8E8E8, 0xA0A0A0, 0x6B6B6B,
        0x2DD4BF,
    );
    pub const FOREST: Palette = dark(
        0x0C110E, 0x111814, 0x161F1A, 0x1E2922, 0x27342C, 0x233029, 0xE1EAE4, 0x93A69A, 0x5E7366,
        0x4ADE80,
    );
    pub const AMETHYST: Palette = dark(
        0x110E17, 0x16121E, 0x1C1726, 0x251E32, 0x2F273E, 0x2B2338, 0xE9E4F2, 0xA79CBB, 0x6E6385,
        0xC084FC,
    );
    pub const NETHER: Palette = dark(
        0x130C0C, 0x191010, 0x201515, 0x2A1C1C, 0x352424, 0x312121, 0xF0E4E2, 0xB89C98, 0x856460,
        0xF05252,
    );
    pub const HIGH_CONTRAST: Palette = dark(
        0x000000, 0x0A0A0A, 0x121212, 0x1C1C1C, 0x2A2A2A, 0x6A6A6A, 0xFFFFFF, 0xDADADA, 0xB0B0B0,
        0xFFD60A,
    );
    pub const LIGHT: Palette = Palette {
        dark: false,
        bg0: hex(0xF6F7F9),
        bg1: hex(0xEDEFF2),
        bg2: hex(0xFFFFFF),
        bg3: hex(0xF0F2F5),
        bg4: hex(0xE3E6EB),
        border: hex(0xD5DAE0),
        text: hex(0x1B1F24),
        text_dim: hex(0x57606A),
        text_faint: hex(0x8A929C),
        accent: hex(0xE8590C),
        success: LIGHT_STATUS.0,
        warning: LIGHT_STATUS.1,
        error: LIGHT_STATUS.2,
        info: LIGHT_STATUS.3,
    };
    pub const LIGHT_SKY: Palette = Palette {
        accent: hex(0x2563EB),
        ..Palette::LIGHT
    };

    /// The editable colors, for the settings page.
    pub fn fields_mut(&mut self) -> [(&'static str, &mut Rgb); 14] {
        [
            ("Accent", &mut self.accent),
            ("Background", &mut self.bg0),
            ("Side bar", &mut self.bg1),
            ("Cards", &mut self.bg2),
            ("Controls", &mut self.bg3),
            ("Hover", &mut self.bg4),
            ("Borders", &mut self.border),
            ("Text", &mut self.text),
            ("Secondary text", &mut self.text_dim),
            ("Faint text", &mut self.text_faint),
            ("Success", &mut self.success),
            ("Warning", &mut self.warning),
            ("Error", &mut self.error),
            ("Info", &mut self.info),
        ]
    }
}

/// The built-in themes: (id, name, palette).
pub const PRESETS: &[(&str, &str, Palette)] = &[
    ("basalt", "Basalt", Palette::BASALT),
    ("midnight", "Midnight", Palette::MIDNIGHT),
    ("graphite", "Graphite", Palette::GRAPHITE),
    ("forest", "Forest", Palette::FOREST),
    ("amethyst", "Amethyst", Palette::AMETHYST),
    ("nether", "Nether", Palette::NETHER),
    ("high_contrast", "High contrast", Palette::HIGH_CONTRAST),
    ("light", "Light", Palette::LIGHT),
    ("light_sky", "Light (blue)", Palette::LIGHT_SKY),
];

pub fn preset(id: &str) -> Palette {
    PRESETS
        .iter()
        .find(|(pid, _, _)| *pid == id)
        .map(|(_, _, p)| *p)
        .unwrap_or(Palette::BASALT)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Density {
    #[default]
    Comfortable,
    Compact,
}

/// Appearance settings saved in the config.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeSettings {
    /// One of [`PRESETS`].
    pub preset: String,
    /// A customized palette (based on a preset); `None` uses the preset.
    pub custom: Option<Palette>,
    /// Corner roundness in pixels.
    pub corner_radius: u8,
    pub density: Density,
}

impl Default for ThemeSettings {
    fn default() -> Self {
        Self {
            preset: "basalt".into(),
            custom: None,
            corner_radius: 6,
            density: Density::Comfortable,
        }
    }
}

impl ThemeSettings {
    pub fn palette(&self) -> Palette {
        self.custom.unwrap_or_else(|| preset(&self.preset))
    }
}

struct Active {
    palette: Palette,
    radius: u8,
}

static ACTIVE: RwLock<Active> = RwLock::new(Active {
    palette: Palette::BASALT,
    radius: 6,
});

pub fn palette() -> Palette {
    ACTIVE.read().palette
}

pub fn rgb(c: u32) -> Color32 {
    Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

fn c(v: Rgb) -> Color32 {
    Color32::from_rgb(v[0], v[1], v[2])
}

pub fn is_dark() -> bool {
    ACTIVE.read().palette.dark
}
pub fn bg0() -> Color32 {
    c(ACTIVE.read().palette.bg0)
}
pub fn bg1() -> Color32 {
    c(ACTIVE.read().palette.bg1)
}
pub fn bg2() -> Color32 {
    c(ACTIVE.read().palette.bg2)
}
pub fn bg3() -> Color32 {
    c(ACTIVE.read().palette.bg3)
}
pub fn bg4() -> Color32 {
    c(ACTIVE.read().palette.bg4)
}
pub fn border() -> Color32 {
    c(ACTIVE.read().palette.border)
}
pub fn text() -> Color32 {
    c(ACTIVE.read().palette.text)
}
pub fn text_dim() -> Color32 {
    c(ACTIVE.read().palette.text_dim)
}
pub fn text_faint() -> Color32 {
    c(ACTIVE.read().palette.text_faint)
}
pub fn accent() -> Color32 {
    c(ACTIVE.read().palette.accent)
}
pub fn success() -> Color32 {
    c(ACTIVE.read().palette.success)
}
pub fn warning() -> Color32 {
    c(ACTIVE.read().palette.warning)
}
pub fn error() -> Color32 {
    c(ACTIVE.read().palette.error)
}
pub fn info() -> Color32 {
    c(ACTIVE.read().palette.info)
}
/// Script output in consoles.
pub fn purple() -> Color32 {
    if is_dark() {
        rgb(0xC792EA)
    } else {
        rgb(0x8250DF)
    }
}

/// The accent, a bit brighter (dark themes) or darker (light themes).
pub fn accent_hover() -> Color32 {
    let a = accent();
    if is_dark() {
        mix(a, Color32::WHITE, 0.18)
    } else {
        mix(a, Color32::BLACK, 0.12)
    }
}

/// A subtle accent-tinted background.
pub fn accent_dim() -> Color32 {
    mix(bg2(), accent(), 0.28)
}

/// A translucent version of a color for backgrounds behind colored text.
pub fn tint(color: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

/// Readable text on top of the accent color.
pub fn on_accent() -> Color32 {
    on_color(accent())
}

/// Readable text on top of any color.
pub fn on_color(bg: Color32) -> Color32 {
    if luminance(bg) > 0.45 {
        rgb(0x14110F)
    } else {
        Color32::WHITE
    }
}

pub fn radius() -> u8 {
    ACTIVE.read().radius
}

/// Corner radius for small controls.
pub fn r_small() -> CornerRadius {
    CornerRadius::same(radius().min(10))
}

/// Corner radius for cards and panels.
pub fn r_card() -> CornerRadius {
    CornerRadius::same((radius() as u16 + 4).min(16) as u8)
}

/// Relative luminance (0-1).
pub fn luminance(c: Color32) -> f32 {
    let f = |v: u8| {
        let v = v as f32 / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
}

/// Linear blend of two colors (t = 0 → a, t = 1 → b).
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()))
}

/// A Minecraft text color adjusted so it stays readable on the current
/// background (pure white is harsh on dark themes, yellow is invisible on
/// light ones).
pub fn mc_color(color: u32) -> Color32 {
    let col = rgb(color);
    if is_dark() {
        match color {
            0xFFFFFF => text(),
            0x000000 => rgb(0x5A5A5A),
            _ => col,
        }
    } else {
        match color {
            0xFFFFFF => text(),
            0x000000 => rgb(0x1B1F24),
            _ if luminance(col) > 0.35 => mix(col, Color32::BLACK, 0.45),
            _ => col,
        }
    }
}

pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "phosphor".into(),
        Arc::new(FontData::from_static(include_bytes!(
            "../../assets/fonts/Phosphor.ttf"
        ))),
    );
    // Phosphor only uses private-use codepoints, so it goes right after the
    // main font: then no emoji font can shadow an icon.
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        let list = fonts.families.entry(family).or_default();
        let at = list.len().min(1);
        list.insert(at, "phosphor".into());
    }
    // Hack covers symbols (● ▒ → ...) that the proportional font lacks. It
    // comes after Phosphor so its private-use glyphs never shadow the icons.
    if fonts.font_data.contains_key("Hack") {
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .push("Hack".into());
    }
    ctx.set_fonts(fonts);
}

fn widget(bg: Color32, stroke: Color32, fg: Color32, radius: CornerRadius) -> WidgetVisuals {
    WidgetVisuals {
        bg_fill: bg,
        weak_bg_fill: bg,
        bg_stroke: Stroke::new(1.0, stroke),
        corner_radius: radius,
        fg_stroke: Stroke::new(1.0, fg),
        expansion: 0.0,
    }
}

/// Apply appearance settings and the interface scale.
pub fn apply(ctx: &egui::Context, settings: &ThemeSettings, scale: f32) {
    let p = settings.palette();
    {
        let mut active = ACTIVE.write();
        active.palette = p;
        active.radius = settings.corner_radius.min(14);
    }
    ctx.set_zoom_factor(scale.clamp(0.5, 3.0));
    let theme = if p.dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    };
    ctx.set_theme(theme);

    let small = r_small();
    let mut visuals = if p.dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    visuals.dark_mode = p.dark;
    visuals.override_text_color = None;
    visuals.panel_fill = bg1();
    visuals.window_fill = bg2();
    visuals.extreme_bg_color = if p.dark { bg0() } else { bg2() };
    visuals.text_edit_bg_color = Some(if p.dark { bg0() } else { bg2() });
    visuals.faint_bg_color = bg3();
    visuals.code_bg_color = bg0();
    visuals.hyperlink_color = info();
    visuals.warn_fg_color = warning();
    visuals.error_fg_color = error();
    visuals.window_stroke = Stroke::new(1.0, border());
    visuals.window_corner_radius = r_card();
    visuals.menu_corner_radius = r_card();
    visuals.window_shadow = egui::epaint::Shadow {
        offset: [0, 6],
        blur: 22,
        spread: 0,
        color: Color32::from_black_alpha(if p.dark { 110 } else { 40 }),
    };
    visuals.popup_shadow = visuals.window_shadow;
    visuals.selection = Selection {
        bg_fill: tint(accent(), if p.dark { 80 } else { 60 }),
        stroke: Stroke::new(1.0, accent()),
    };
    let control_stroke = mix(border(), text(), 0.08);
    visuals.widgets = Widgets {
        noninteractive: widget(bg2(), border(), text(), small),
        inactive: widget(bg3(), control_stroke, text(), small),
        hovered: widget(bg4(), mix(border(), text(), 0.2), text(), small),
        active: widget(accent_dim(), accent(), text(), small),
        open: widget(bg3(), border(), text(), small),
    };
    visuals.slider_trailing_fill = true;
    visuals.striped = false;
    visuals.indent_has_left_vline = false;
    visuals.handle_shape = egui::style::HandleShape::Circle;

    ctx.set_visuals_of(egui::Theme::Dark, visuals.clone());
    ctx.set_visuals_of(egui::Theme::Light, visuals);

    let compact = settings.density == Density::Compact;
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = if compact {
            egui::vec2(6.0, 4.0)
        } else {
            egui::vec2(8.0, 6.0)
        };
        style.spacing.button_padding = if compact {
            egui::vec2(8.0, 3.0)
        } else {
            egui::vec2(10.0, 5.0)
        };
        style.spacing.interact_size.y = if compact { 22.0 } else { 26.0 };
        style.spacing.window_margin = Margin::same(if compact { 10 } else { 14 });
        style.spacing.menu_margin = Margin::same(6);
        style.spacing.combo_width = 140.0;
        style.spacing.text_edit_width = 200.0;
        style.spacing.scroll.bar_width = 8.0;
        style.spacing.scroll.floating = true;
        style.text_styles = [
            (
                TextStyle::Heading,
                FontId::new(19.0, FontFamily::Proportional),
            ),
            (TextStyle::Body, FontId::new(14.0, FontFamily::Proportional)),
            (
                TextStyle::Button,
                FontId::new(14.0, FontFamily::Proportional),
            ),
            (
                TextStyle::Small,
                FontId::new(11.5, FontFamily::Proportional),
            ),
            (
                TextStyle::Monospace,
                FontId::new(13.0, FontFamily::Monospace),
            ),
        ]
        .into();
        style.interaction.tooltip_delay = 0.25;
        style.url_in_tooltip = false;
    });
}

/// Spacing inside cards.
pub fn card_margin() -> Margin {
    Margin::same(14)
}

pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

pub fn prop(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_are_readable() {
        for (id, _, p) in PRESETS {
            let bg = c(p.bg2);
            let fg = c(p.text);
            let (hi, lo) = {
                let (a, b) = (luminance(bg), luminance(fg));
                if a > b { (a, b) } else { (b, a) }
            };
            let contrast = (hi + 0.05) / (lo + 0.05);
            assert!(contrast > 7.0, "{id}: text contrast {contrast:.1}");
            assert_eq!(p.dark, luminance(c(p.bg0)) < 0.2, "{id}: dark flag");
        }
    }

    #[test]
    fn mc_colors_readable_on_light() {
        let settings = ThemeSettings {
            preset: "light".into(),
            ..Default::default()
        };
        ACTIVE.write().palette = settings.palette();
        // yellow (§e) must be darkened on white
        assert!(luminance(mc_color(0xFFFF55)) < 0.35);
        ACTIVE.write().palette = Palette::BASALT;
    }
}
