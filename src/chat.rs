//! Converting Minecraft text components into simple styled spans that the UI
//! and the terminal can render.

use std::cell::RefCell;

use azalea::FormattedText;
use azalea_chat::style::{ChatFormatting, Style};

/// Default text color (Minecraft's "white" is a bit too bright on a dark UI,
/// so the UI maps it; here we keep the real value).
pub const WHITE: u32 = 0xFFFFFF;
/// Sentinel color: "use the default color for this kind of console line".
pub const KIND_COLOR: u32 = u32::MAX;

#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub text: String,
    pub color: u32,
    pub bold: bool,
    pub italic: bool,
    pub underlined: bool,
    pub strikethrough: bool,
    pub obfuscated: bool,
}

impl Span {
    pub fn plain(text: impl Into<String>, color: u32) -> Self {
        Self {
            text: text.into(),
            color,
            bold: false,
            italic: false,
            underlined: false,
            strikethrough: false,
            obfuscated: false,
        }
    }
}

/// A line of styled text.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StyledText {
    pub spans: Vec<Span>,
}

impl StyledText {
    pub fn plain(text: impl Into<String>, color: u32) -> Self {
        Self {
            spans: vec![Span::plain(text, color)],
        }
    }

    pub fn to_plain(&self) -> String {
        self.spans.iter().map(|s| s.text.as_str()).collect()
    }

    pub fn push(&mut self, span: Span) {
        if span.text.is_empty() {
            return;
        }
        if let Some(last) = self.spans.last_mut()
            && last.color == span.color
            && last.bold == span.bold
            && last.italic == span.italic
            && last.underlined == span.underlined
            && last.strikethrough == span.strikethrough
            && last.obfuscated == span.obfuscated
        {
            last.text.push_str(&span.text);
            return;
        }
        self.spans.push(span);
    }

    /// Convert to a string with ANSI escape codes for terminals.
    pub fn to_ansi(&self) -> String {
        let mut out = String::new();
        for span in &self.spans {
            if span.color == KIND_COLOR {
                out.push_str("\x1b[0m");
            } else {
                let r = (span.color >> 16) & 0xFF;
                let g = (span.color >> 8) & 0xFF;
                let b = span.color & 0xFF;
                out.push_str(&format!("\x1b[0;38;2;{r};{g};{b}m"));
            }
            if span.bold {
                out.push_str("\x1b[1m");
            }
            if span.italic {
                out.push_str("\x1b[3m");
            }
            if span.underlined {
                out.push_str("\x1b[4m");
            }
            if span.strikethrough {
                out.push_str("\x1b[9m");
            }
            out.push_str(&span.text);
        }
        out.push_str("\x1b[0m");
        out
    }
}

impl From<&str> for StyledText {
    fn from(text: &str) -> Self {
        StyledText::plain(text, KIND_COLOR)
    }
}

impl From<String> for StyledText {
    fn from(text: String) -> Self {
        StyledText::plain(text, KIND_COLOR)
    }
}

impl From<&String> for StyledText {
    fn from(text: &String) -> Self {
        StyledText::plain(text.clone(), KIND_COLOR)
    }
}

/// Convert a [`FormattedText`] into styled spans, also handling legacy `§`
/// color codes that many servers still put inside plain text.
pub fn from_formatted(text: &FormattedText) -> StyledText {
    let current: RefCell<Style> = RefCell::new(Style::default());
    let out: RefCell<StyledText> = RefCell::new(StyledText::default());
    let default_style = Style::default();
    text.to_custom_format(
        |_running, new| {
            *current.borrow_mut() = new.clone();
            (String::new(), String::new())
        },
        |t| {
            let style = current.borrow().clone();
            let base = span_from_style(&style);
            push_legacy(&mut out.borrow_mut(), t, &base);
            String::new()
        },
        |_| String::new(),
        &default_style,
    );
    out.into_inner()
}

/// Parse a string containing legacy `§` formatting codes.
pub fn from_legacy(text: &str) -> StyledText {
    let mut out = StyledText::default();
    push_legacy(&mut out, text, &Span::plain("", WHITE));
    out
}

fn span_from_style(style: &Style) -> Span {
    Span {
        text: String::new(),
        color: style.color.as_ref().map(|c| c.value).unwrap_or(WHITE),
        bold: style.bold.unwrap_or(false),
        italic: style.italic.unwrap_or(false),
        underlined: style.underlined.unwrap_or(false),
        strikethrough: style.strikethrough.unwrap_or(false),
        obfuscated: style.obfuscated.unwrap_or(false),
    }
}

fn push_legacy(out: &mut StyledText, text: &str, base: &Span) {
    if !text.contains('§') {
        let mut s = base.clone();
        s.text = text.to_owned();
        out.push(s);
        return;
    }
    let mut cur = base.clone();
    cur.text.clear();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '§' {
            let Some(code) = chars.next() else { break };
            if let Some(fmt) = ChatFormatting::from_code(code.to_ascii_lowercase()) {
                // flush current text
                if !cur.text.is_empty() {
                    out.push(cur.clone());
                    cur.text.clear();
                }
                if let Some(color) = fmt.color() {
                    // a color code resets formatting, like vanilla
                    cur = Span::plain("", color);
                } else {
                    match fmt {
                        ChatFormatting::Bold => cur.bold = true,
                        ChatFormatting::Italic => cur.italic = true,
                        ChatFormatting::Underline => cur.underlined = true,
                        ChatFormatting::Strikethrough => cur.strikethrough = true,
                        ChatFormatting::Obfuscated => cur.obfuscated = true,
                        ChatFormatting::Reset => cur = Span::plain("", base.color),
                        _ => {}
                    }
                }
            }
            continue;
        }
        cur.text.push(c);
    }
    if !cur.text.is_empty() {
        out.push(cur);
    }
}

/// Remove legacy `§` codes from a string.
pub fn strip_legacy(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '§' {
            chars.next();
            continue;
        }
        out.push(c);
    }
    out
}

/// Plain text of a component, without any formatting codes.
pub fn plain(text: &FormattedText) -> String {
    strip_legacy(&text.to_string())
}

/// The translation keys a component is made of (its own, its arguments' and
/// its siblings'), e.g. `multiplayer.disconnect.kicked`. Servers with a
/// resource pack use their own keys for their messages.
pub fn translation_keys(text: &FormattedText) -> Vec<String> {
    fn walk(text: &FormattedText, out: &mut Vec<String>, depth: usize) {
        // (components from a server: don't follow absurd nesting)
        if depth > 16 || out.len() >= 32 {
            return;
        }
        if let FormattedText::Translatable(t) = text {
            if !t.key.is_empty() && !out.contains(&t.key) {
                out.push(t.key.clone());
            }
            for arg in &t.args {
                if let azalea_chat::translatable_component::PrimitiveOrComponent::FormattedText(
                    inner,
                ) = arg
                {
                    walk(inner, out, depth + 1);
                }
            }
        }
        for sibling in &text.get_base().siblings {
            walk(sibling, out, depth + 1);
        }
    }
    let mut out = Vec::new();
    walk(text, &mut out, 0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_codes() {
        let t = from_legacy("§aHello §l§cWorld§r!");
        assert_eq!(t.to_plain(), "Hello World!");
        assert_eq!(t.spans[0].color, 0x55FF55);
        assert_eq!(t.spans[1].color, 0xFF5555);
        assert!(!t.spans[1].bold, "color code after bold resets formatting");
        assert_eq!(strip_legacy("§aA§bB"), "AB");
    }

    #[test]
    fn translation_keys_are_collected() {
        let json = serde_json::json!({
            "translate": "server.limbo.joined",
            "with": [{"translate": "server.name"}, "plain"],
            "extra": [{"text": "x"}, {"translate": "server.limbo.joined"}, {"translate": "tail.key"}]
        });
        let ft: FormattedText = serde::Deserialize::deserialize(&json).unwrap();
        assert_eq!(
            translation_keys(&ft),
            ["server.limbo.joined", "server.name", "tail.key"]
        );
        assert!(translation_keys(&FormattedText::from("hello")).is_empty());
    }

    #[test]
    fn json_component() {
        let json = serde_json::json!({
            "text": "Hi ",
            "color": "gold",
            "extra": [{"text": "there", "bold": true, "color": "aqua"}]
        });
        let ft: FormattedText = serde::Deserialize::deserialize(&json).unwrap();
        let t = from_formatted(&ft);
        assert_eq!(t.to_plain(), "Hi there");
        assert_eq!(t.spans[0].color, 0xFFAA00);
        assert_eq!(t.spans[1].color, 0x55FFFF);
        assert!(t.spans[1].bold);
    }
}
