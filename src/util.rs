//! Small helpers shared across the app.

use chrono::{Local, TimeZone, Utc};

pub fn local_time_now() -> String {
    Local::now().format("%Y-%m-%d %H:%M").to_string()
}

pub fn clock_now() -> String {
    Local::now().format("%H:%M:%S").to_string()
}

pub fn unix_now() -> i64 {
    Utc::now().timestamp()
}

/// "in 3h 20m" / "5m ago" style description of a unix timestamp.
pub fn relative_time(ts: i64) -> String {
    let diff = ts - unix_now();
    let abs = diff.unsigned_abs();
    let text = if abs < 60 {
        format!("{abs}s")
    } else if abs < 3600 {
        format!("{}m", abs / 60)
    } else if abs < 86400 {
        format!("{}h {}m", abs / 3600, (abs % 3600) / 60)
    } else {
        format!("{}d {}h", abs / 86400, (abs % 86400) / 3600)
    };
    if diff >= 0 {
        format!("in {text}")
    } else {
        format!("{text} ago")
    }
}

pub fn format_timestamp(ts: i64) -> String {
    match Local.timestamp_opt(ts, 0) {
        chrono::LocalResult::Single(t) => t.format("%Y-%m-%d %H:%M").to_string(),
        _ => ts.to_string(),
    }
}

/// Split a console line into arguments, honoring double quotes.
pub fn split_args(line: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut had_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if in_quotes && chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            '"' => {
                in_quotes = !in_quotes;
                had_quotes = true;
            }
            c if c.is_whitespace() && !in_quotes => {
                if !cur.is_empty() || had_quotes {
                    args.push(std::mem::take(&mut cur));
                    had_quotes = false;
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() || had_quotes {
        args.push(cur);
    }
    args
}

/// Mask a secret for display: `eyJhbG…X9a`.
pub fn mask_secret(s: &str) -> String {
    let n = s.chars().count();
    if n <= 10 {
        return "•".repeat(n.max(4));
    }
    let start: String = s.chars().take(6).collect();
    let end: String = s.chars().skip(n - 4).collect();
    format!("{start}…{end}")
}

/// Human friendly version of an item/block id: `minecraft:oak_log` → `Oak Log`.
pub fn pretty_id(id: &str) -> String {
    let path = id.rsplit(':').next().unwrap_or(id);
    path.split('_')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args() {
        assert_eq!(
            split_args(r#"click 5 "a b" c"#),
            vec!["click", "5", "a b", "c"]
        );
        assert_eq!(split_args(r#"say "" x"#), vec!["say", "", "x"]);
        assert_eq!(split_args("  a   b "), vec!["a", "b"]);
    }

    #[test]
    fn pretty() {
        assert_eq!(pretty_id("minecraft:oak_log"), "Oak Log");
        assert_eq!(pretty_id("stone"), "Stone");
    }
}
