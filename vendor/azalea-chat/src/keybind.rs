//! What the vanilla client shows for the text components that only it can
//! fill in: keybinds (the key bound to an action, with the default
//! controls), and selector/score/nbt/object components that weren't
//! resolved by the server.
//!
//! Vanilla turns a `{"keybind": "key.jump"}` component into the name of the
//! bound key ("Space"); letter and digit keys are shown as the character
//! itself, other keys and mouse buttons as their translated name. Unknown
//! keybinds become a translatable component of their own name.

use crate::{
    FormattedText, text_component::TextComponent, translatable_component::TranslatableComponent,
};

enum Key {
    /// A keyboard key, by GLFW key code.
    Sym(u16),
    /// A mouse button (0 = left).
    Mouse(u8),
    Unbound,
}

/// The default key of every keybind in vanilla 1.21.11 (`Options`).
fn default_key(name: &str) -> Option<Key> {
    use Key::*;
    Some(match name {
        "key.attack" => Mouse(0),
        "key.use" => Mouse(1),
        "key.forward" => Sym(87),
        "key.left" => Sym(65),
        "key.back" => Sym(83),
        "key.right" => Sym(68),
        "key.jump" => Sym(32),
        "key.sneak" => Sym(340),
        "key.sprint" => Sym(341),
        "key.drop" => Sym(81),
        "key.inventory" => Sym(69),
        "key.chat" => Sym(84),
        "key.playerlist" => Sym(258),
        "key.pickItem" => Mouse(2),
        "key.command" => Sym(47),
        "key.socialInteractions" => Sym(80),
        "key.toggleGui" => Sym(290),
        "key.toggleSpectatorShaderEffects" => Sym(293),
        "key.screenshot" => Sym(291),
        "key.togglePerspective" => Sym(294),
        "key.smoothCamera" => Unbound,
        "key.fullscreen" => Sym(300),
        "key.spectatorOutlines" => Unbound,
        "key.spectatorHotbar" => Mouse(2),
        "key.swapOffhand" => Sym(70),
        "key.saveToolbarActivator" => Sym(67),
        "key.loadToolbarActivator" => Sym(88),
        "key.advancements" => Sym(76),
        "key.quickActions" => Sym(71),
        "key.debug.overlay" => Sym(292),
        "key.debug.modifier" => Sym(292),
        "key.debug.reloadChunk" => Sym(65),
        "key.debug.showHitboxes" => Sym(66),
        "key.debug.clearChat" => Sym(68),
        "key.debug.crash" => Sym(67),
        "key.debug.showChunkBorders" => Sym(71),
        "key.debug.showAdvancedTooltips" => Sym(72),
        "key.debug.copyRecreateCommand" => Sym(73),
        "key.debug.spectate" => Sym(78),
        "key.debug.switchGameMode" => Sym(293),
        "key.debug.debugOptions" => Sym(295),
        "key.debug.focusPause" => Sym(80),
        "key.debug.dumpDynamicTextures" => Sym(83),
        "key.debug.reloadResourcePacks" => Sym(84),
        "key.debug.profiling" => Sym(76),
        "key.debug.copyLocation" => Sym(67),
        "key.debug.dumpVersion" => Sym(86),
        "key.debug.profilingChart" => Sym(49),
        "key.debug.fpsCharts" => Sym(50),
        "key.debug.networkCharts" => Sym(51),
        _ => {
            let n = name.strip_prefix("key.hotbar.")?.parse::<u16>().ok()?;
            if !(1..=9).contains(&n) {
                return None;
            }
            Sym(48 + n)
        }
    })
}

fn translatable(key: &str) -> FormattedText {
    FormattedText::Translatable(TranslatableComponent::new(key.to_owned(), Vec::new()))
}

fn literal(text: String) -> FormattedText {
    FormattedText::Text(TextComponent::new(text))
}

/// The component vanilla shows in place of `{"keybind": name}`.
pub fn keybind(name: &str) -> FormattedText {
    match default_key(name) {
        None => translatable(name),
        Some(Key::Unbound) => translatable("key.keyboard.unknown"),
        Some(Key::Mouse(b)) => translatable(match b {
            0 => "key.mouse.left",
            1 => "key.mouse.right",
            _ => "key.mouse.middle",
        }),
        Some(Key::Sym(code)) => match code {
            // GLFW names printable keys after the character they type (US
            // layout); vanilla upper-cases it
            48..=57 | 65..=90 | 47 => literal((code as u8 as char).to_ascii_uppercase().to_string()),
            32 => translatable("key.keyboard.space"),
            258 => translatable("key.keyboard.tab"),
            340 => translatable("key.keyboard.left.shift"),
            341 => translatable("key.keyboard.left.control"),
            290..=301 => translatable(&format!("key.keyboard.f{}", code - 289)),
            _ => translatable("key.keyboard.unknown"),
        },
    }
}

/// `minecraft:stone` → `stone`, other namespaces stay.
fn short_name(id: &str) -> &str {
    id.strip_prefix("minecraft:").unwrap_or(id)
}

fn with_namespace(id: &str) -> String {
    if id.contains(':') {
        id.to_owned()
    } else {
        format!("minecraft:{id}")
    }
}

/// What vanilla shows for an `object` component (sprites and player heads).
pub fn atlas_description(atlas: Option<&str>, sprite: &str) -> String {
    let sprite = with_namespace(sprite);
    let atlas = atlas.map(with_namespace);
    match atlas.as_deref() {
        None | Some("minecraft:blocks") => format!("[{}]", short_name(&sprite)),
        Some(atlas) => format!("[{}@{}]", short_name(&sprite), short_name(atlas)),
    }
}

pub fn player_head_description(name: Option<&str>) -> String {
    match name {
        Some(n) => format!("[{n} head]"),
        None => "[unknown player head]".to_owned(),
    }
}

/// Plain text for the contents vanilla can only show as-is on the client.
pub fn plain(text: impl Into<String>) -> FormattedText {
    literal(text.into())
}
