//! A code editor with simple syntax highlighting for Rhai scripts and macro
//! bodies.

use eframe::egui::{self, Color32, FontId, TextEdit, TextFormat, Ui, text::LayoutJob};

use super::theme;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Rhai,
    Macro,
}

const KEYWORDS: &[&str] = &[
    "let",
    "const",
    "if",
    "else",
    "while",
    "loop",
    "for",
    "in",
    "break",
    "continue",
    "return",
    "fn",
    "switch",
    "do",
    "until",
    "throw",
    "try",
    "catch",
    "import",
    "export",
    "as",
    "private",
    "this",
    "global",
    "is_def_var",
    "is_def_fn",
];
const LITERALS: &[&str] = &["true", "false"];

const C_KEYWORD: Color32 = Color32::from_rgb(0xC6, 0x78, 0xDD);
const C_STRING: Color32 = Color32::from_rgb(0x98, 0xC3, 0x79);
const C_NUMBER: Color32 = Color32::from_rgb(0xD1, 0x9A, 0x66);
const C_COMMENT: Color32 = Color32::from_rgb(0x6A, 0x73, 0x7D);
const C_FUNCTION: Color32 = Color32::from_rgb(0x61, 0xAF, 0xEF);
const C_TEXT: Color32 = Color32::from_rgb(0xD7, 0xDA, 0xE0);
const C_PUNCT: Color32 = Color32::from_rgb(0xAB, 0xB2, 0xBF);
const C_COMMAND: Color32 = Color32::from_rgb(0xFF, 0x93, 0x66);
const C_SERVER_CMD: Color32 = Color32::from_rgb(0x56, 0xB6, 0xC2);
const C_VAR: Color32 = Color32::from_rgb(0xE5, 0xC0, 0x7B);

fn fmt(font: &FontId, color: Color32) -> TextFormat {
    TextFormat {
        font_id: font.clone(),
        color,
        ..Default::default()
    }
}

pub fn highlight(text: &str, lang: Lang, font: &FontId, prefix: &str) -> LayoutJob {
    match lang {
        Lang::Rhai => highlight_rhai(text, font),
        Lang::Macro => highlight_macro(text, font, prefix),
    }
}

fn highlight_rhai(text: &str, font: &FontId) -> LayoutJob {
    let mut job = LayoutJob::default();
    let bytes = text.as_bytes();
    let mut i = 0;
    let push = |job: &mut LayoutJob, s: &str, c: Color32| job.append(s, 0.0, fmt(font, c));
    while i < bytes.len() {
        let rest = &text[i..];
        let c = bytes[i];
        // comments
        if rest.starts_with("//") {
            let end = rest.find('\n').map(|n| i + n).unwrap_or(text.len());
            push(&mut job, &text[i..end], C_COMMENT);
            i = end;
            continue;
        }
        if let Some(body) = rest.strip_prefix("/*") {
            let end = body.find("*/").map(|n| i + 2 + n + 2).unwrap_or(text.len());
            push(&mut job, &text[i..end], C_COMMENT);
            i = end;
            continue;
        }
        // strings: "..." (with escapes), `...` (templates), 'c'
        if c == b'"' || c == b'`' || c == b'\'' {
            let quote = c;
            let mut j = i + 1;
            while j < bytes.len() {
                if bytes[j] == b'\\' {
                    j += 2;
                    continue;
                }
                if bytes[j] == quote {
                    j += 1;
                    break;
                }
                if bytes[j] == b'\n' && quote != b'`' {
                    break;
                }
                j += 1;
            }
            let j = j.min(text.len());
            push(&mut job, &text[i..j], C_STRING);
            i = j;
            continue;
        }
        // numbers
        if c.is_ascii_digit() {
            let mut j = i;
            while j < bytes.len()
                && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'.' || bytes[j] == b'_')
            {
                // don't eat a range operator `0..10`
                if bytes[j] == b'.' && j + 1 < bytes.len() && bytes[j + 1] == b'.' {
                    break;
                }
                j += 1;
            }
            push(&mut job, &text[i..j], C_NUMBER);
            i = j;
            continue;
        }
        // identifiers
        if c.is_ascii_alphabetic() || c == b'_' {
            let mut j = i;
            while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                j += 1;
            }
            let word = &text[i..j];
            let color = if KEYWORDS.contains(&word) {
                C_KEYWORD
            } else if LITERALS.contains(&word) {
                C_NUMBER
            } else if text[j..].trim_start_matches([' ', '\t']).starts_with('(') {
                C_FUNCTION
            } else {
                C_TEXT
            };
            push(&mut job, word, color);
            i = j;
            continue;
        }
        // everything else, one char at a time (keeps UTF-8 intact)
        let ch_len = rest.chars().next().map(char::len_utf8).unwrap_or(1);
        let color = if c.is_ascii_punctuation() {
            C_PUNCT
        } else {
            C_TEXT
        };
        push(&mut job, &text[i..i + ch_len], color);
        i += ch_len;
    }
    job
}

fn highlight_macro(text: &str, font: &FontId, prefix: &str) -> LayoutJob {
    let mut job = LayoutJob::default();
    for (n, line) in text.split_inclusive('\n').enumerate() {
        let _ = n;
        let trimmed = line.trim_start();
        let color = if trimmed.starts_with('#') || trimmed.starts_with("//") {
            C_COMMENT
        } else if !prefix.is_empty() && trimmed.starts_with(prefix) {
            C_COMMAND
        } else if trimmed.starts_with('/') {
            C_SERVER_CMD
        } else {
            C_TEXT
        };
        if color == C_COMMENT {
            job.append(line, 0.0, fmt(font, color));
            continue;
        }
        // highlight $1 and {name} placeholders inside the line
        let mut rest = line;
        while !rest.is_empty() {
            let next_var = rest.find(['$', '{']);
            match next_var {
                Some(pos) => {
                    let (before, after) = rest.split_at(pos);
                    if !before.is_empty() {
                        job.append(before, 0.0, fmt(font, color));
                    }
                    let end = if let Some(digits) = after.strip_prefix('$') {
                        1 + digits.chars().take_while(|c| c.is_ascii_digit()).count()
                    } else {
                        after.find('}').map(|e| e + 1).unwrap_or(1)
                    };
                    let end = end.max(1);
                    let (var, tail) = after.split_at(end);
                    job.append(
                        var,
                        0.0,
                        fmt(font, if var.len() > 1 { C_VAR } else { color }),
                    );
                    rest = tail;
                }
                None => {
                    job.append(rest, 0.0, fmt(font, color));
                    rest = "";
                }
            }
        }
    }
    job
}

/// A multi-line code editor. Returns the response of the text edit.
pub fn code_editor(
    ui: &mut Ui,
    id: egui::Id,
    text: &mut String,
    lang: Lang,
    prefix: &str,
    rows: usize,
) -> egui::Response {
    let font = theme::mono(13.5);
    let prefix = prefix.to_owned();
    let mut layouter = |ui: &Ui, buf: &dyn egui::TextBuffer, wrap_width: f32| {
        let mut job = highlight(buf.as_str(), lang, &font, &prefix);
        job.wrap.max_width = wrap_width;
        ui.painter().layout_job(job)
    };
    ui.add(
        TextEdit::multiline(text)
            .id(id)
            .code_editor()
            .desired_rows(rows)
            .desired_width(f32::INFINITY)
            .lock_focus(true)
            .layouter(&mut layouter),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(job: &LayoutJob) -> String {
        job.text.clone()
    }

    #[test]
    fn highlight_keeps_text() {
        let font = FontId::monospace(12.0);
        let src = "let x = 5; // hi\nchat(`a ${x}`);\nfor i in 0..10 { print(\"é\"); }";
        assert_eq!(plain(&highlight(src, Lang::Rhai, &font, ".")), src);
        let m = "# c\n.goto 1 2 3\n/spawn\nhello $1 {name}\n";
        assert_eq!(plain(&highlight(m, Lang::Macro, &font, ".")), m);
    }
}
