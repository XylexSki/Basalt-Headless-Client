//! Text the way the vanilla client turns it into a plain string
//! (`Component.getString()`), with the same translations: Minecraft's
//! `en_us`, the client's deprecated-key rules, and the translations of the
//! server resource packs the bot loaded.
//!
//! Servers use this to tell clients apart: they put translation keys on a
//! sign or an item name and look at the text the client sends back.

use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
};

use azalea::FormattedText;
use azalea_chat::translatable_component::{PrimitiveOrComponent, java_double, java_float};
use regex::Regex;

use super::lang_deprecated::{REMOVED, RENAMED};

/// Translations added by server resource packs, newest pack last.
#[derive(Clone, Debug, Default)]
pub struct PackTranslations {
    packs: Vec<(uuid::Uuid, HashMap<String, String>)>,
}

impl PackTranslations {
    pub fn add(&mut self, id: uuid::Uuid, strings: HashMap<String, String>) {
        self.packs.retain(|(p, _)| *p != id);
        if !strings.is_empty() {
            self.packs.push((id, strings));
        }
    }

    /// A server removed a pack (`None`: all of them).
    pub fn remove(&mut self, id: Option<uuid::Uuid>) {
        match id {
            Some(id) => self.packs.retain(|(p, _)| *p != id),
            None => self.packs.clear(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.packs.is_empty()
    }

    fn raw(&self, key: &str) -> Option<String> {
        for (_, strings) in self.packs.iter().rev() {
            if let Some(v) = strings.get(key) {
                return Some(v.clone());
            }
        }
        azalea_language::get(key).map(str::to_owned)
    }

    /// The text for a key, or `None` when the client doesn't know it.
    pub fn get(&self, key: &str) -> Option<String> {
        let d = &*DEPRECATED;
        let after_removal = |k: &str| {
            if d.removed.contains(k) {
                None
            } else {
                self.raw(k)
            }
        };
        if d.old.contains(key) {
            return None;
        }
        if let Some(olds) = d.targets.get(key) {
            let mut value = after_removal(key);
            for old in olds {
                value = after_removal(old);
            }
            return value;
        }
        after_removal(key)
    }
}

struct Deprecated {
    removed: HashSet<&'static str>,
    old: HashSet<&'static str>,
    /// New key → the old keys renamed to it, in order.
    targets: HashMap<&'static str, Vec<&'static str>>,
}

static DEPRECATED: LazyLock<Deprecated> = LazyLock::new(|| {
    let mut targets: HashMap<&'static str, Vec<&'static str>> = HashMap::new();
    for (old, new) in RENAMED {
        targets.entry(*new).or_default().push(*old);
    }
    Deprecated {
        removed: REMOVED.iter().copied().collect(),
        old: RENAMED.iter().map(|(o, _)| *o).collect(),
        targets,
    }
});

/// Read a resource pack's `lang/en_us.json` files (any namespace), like
/// `Language.loadFromJson`: `%d`/`%f` formats become `%s`, non-string
/// values are skipped with the rest of that file.
pub fn read_pack_translations(zip_bytes: &[u8]) -> HashMap<String, String> {
    static UNSUPPORTED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"%(\d+\$)?[\d.]*[df]").expect("valid regex"));
    let mut out = HashMap::new();
    let Ok(mut zip) = zip::ZipArchive::new(std::io::Cursor::new(zip_bytes)) else {
        return out;
    };
    let mut names: Vec<String> = zip
        .file_names()
        .filter(|n| {
            let parts: Vec<&str> = n.split('/').collect();
            parts.len() == 4
                && parts[0] == "assets"
                && parts[2] == "lang"
                && parts[3].eq_ignore_ascii_case("en_us.json")
        })
        .map(str::to_owned)
        .collect();
    names.sort();
    for name in names {
        let Ok(mut file) = zip.by_name(&name) else {
            continue;
        };
        let mut text = String::new();
        if std::io::Read::read_to_string(&mut file, &mut text).is_err() {
            continue;
        }
        let Ok(serde_json::Value::Object(map)) =
            serde_json::from_str::<serde_json::Value>(text.trim_start_matches('\u{feff}'))
        else {
            continue;
        };
        for (k, v) in map {
            let s = match v {
                serde_json::Value::String(s) => s,
                serde_json::Value::Number(n) => n.to_string(),
                serde_json::Value::Bool(b) => b.to_string(),
                // GsonHelper.convertToString fails: the rest of the file is skipped
                _ => break,
            };
            out.insert(k, UNSUPPORTED.replace_all(&s, "%${1}s").into_owned());
        }
    }
    out
}

/// `Component.getString()` of the vanilla client.
pub fn plain_string(text: &FormattedText, lang: &PackTranslations) -> String {
    let mut out = String::new();
    append(text, lang, &mut out);
    out
}

fn append(text: &FormattedText, lang: &PackTranslations, out: &mut String) {
    match text {
        FormattedText::Text(t) => out.push_str(&t.text),
        FormattedText::Translatable(t) => {
            let template = match &t.fallback {
                Some(fallback) => lang.get(&t.key).unwrap_or_else(|| fallback.clone()),
                None => lang.get(&t.key).unwrap_or_else(|| t.key.clone()),
            };
            match decompose(&template, &t.args, lang) {
                Some(s) => out.push_str(&s),
                // TranslatableFormatException: the template as it is
                None => out.push_str(&template),
            }
        }
    }
    for sibling in &text.get_base().siblings {
        append(sibling, lang, out);
    }
}

fn arg_string(arg: &PrimitiveOrComponent, lang: &PackTranslations) -> String {
    match arg {
        PrimitiveOrComponent::FormattedText(t) => plain_string(t, lang),
        PrimitiveOrComponent::Float(f) => java_float(*f),
        PrimitiveOrComponent::Double(d) => java_double(*d),
        other => other.to_string(),
    }
}

/// `TranslatableContents.decomposeTemplate`: `%s`, `%1$s` and `%%`;
/// anything else, a stray `%` or a missing argument fails.
fn decompose(
    template: &str,
    args: &[PrimitiveOrComponent],
    lang: &PackTranslations,
) -> Option<String> {
    // %(?:(\d+)\$)?([A-Za-z%]|$)
    let bytes = template.as_bytes();
    let mut out = String::new();
    let mut next_arg = 0usize;
    let mut i = 0usize;
    let mut literal_start = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'%' {
            i += 1;
            continue;
        }
        let start = i;
        let mut j = i + 1;
        let mut index: Option<usize> = None;
        // optional "<digits>$"
        let mut k = j;
        while k < bytes.len() && bytes[k].is_ascii_digit() {
            k += 1;
        }
        if k > j && k < bytes.len() && bytes[k] == b'$' {
            index = template[j..k].parse::<usize>().ok();
            index?;
            j = k + 1;
        }
        // conversion: a letter, '%' or the end of the string
        let conversion = if j < bytes.len() {
            let c = bytes[j];
            if c.is_ascii_alphabetic() || c == b'%' {
                Some(c)
            } else {
                // not a format at all: the regex doesn't match here, so this
                // '%' ends up inside a literal part, which is an error
                return None;
            }
        } else {
            None
        };
        out.push_str(&template[literal_start..start]);
        let end = j + conversion.map_or(0, |_| 1);
        let whole = &template[start..end];
        match conversion {
            Some(b'%') if whole == "%%" => out.push('%'),
            Some(b's') => {
                let n = match index {
                    Some(n) => n.checked_sub(1)?,
                    None => {
                        next_arg += 1;
                        next_arg - 1
                    }
                };
                out.push_str(&arg_string(args.get(n)?, lang));
            }
            _ => return None,
        }
        i = end;
        literal_start = end;
    }
    out.push_str(&template[literal_start..]);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use azalea_chat::{
        text_component::TextComponent, translatable_component::TranslatableComponent,
    };

    fn tr(key: &str, args: Vec<PrimitiveOrComponent>) -> FormattedText {
        FormattedText::Translatable(TranslatableComponent::new(key.to_owned(), args))
    }

    fn pack(files: &[(&str, &str)]) -> Vec<u8> {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, text) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn pack_language_files_like_vanilla() {
        let bytes = pack(&[
            (
                "assets/minecraft/lang/en_us.json",
                "\u{feff}{\"a.b\": \"Hello %s\", \"n\": 5, \"fmt\": \"%d and %2$.2f\", \"bad\": [1], \"after\": \"never\"}",
            ),
            (
                "assets/mymod/lang/EN_US.json",
                "{\"mod.key\": \"Mod text\"}",
            ),
            // other languages and other places aren't read
            ("assets/mymod/lang/de_de.json", "{\"de.key\": \"Hallo\"}"),
            ("lang/en_us.json", "{\"loose\": \"x\"}"),
            ("assets/broken/lang/en_us.json", "{not json"),
        ]);
        let t = read_pack_translations(&bytes);
        assert_eq!(t.get("a.b").map(String::as_str), Some("Hello %s"));
        assert_eq!(t.get("n").map(String::as_str), Some("5"));
        // %d and %f are read as %s, like Language.loadFromJson
        assert_eq!(t.get("fmt").map(String::as_str), Some("%s and %2$s"));
        // a value that isn't text stops the rest of that file
        assert!(!t.contains_key("bad") && !t.contains_key("after"));
        assert_eq!(t.get("mod.key").map(String::as_str), Some("Mod text"));
        assert!(!t.contains_key("de.key") && !t.contains_key("loose"));
        assert!(read_pack_translations(b"not a zip").is_empty());
    }

    #[test]
    fn translates_like_vanilla() {
        let lang = PackTranslations::default();
        assert_eq!(plain_string(&tr("key.jump", vec![]), &lang), "Jump");
        // unknown keys come back unchanged, or as their fallback
        assert_eq!(
            plain_string(&tr("sodium.option_impact.low", vec![]), &lang),
            "sodium.option_impact.low"
        );
        let with_fallback = FormattedText::Translatable(TranslatableComponent::with_fallback(
            "meteor.key".into(),
            Some("plain".into()),
            vec![],
        ));
        assert_eq!(plain_string(&with_fallback, &lang), "plain");
        // arguments, numbered arguments and %%
        assert_eq!(
            plain_string(
                &tr(
                    "chat.type.text",
                    vec![
                        PrimitiveOrComponent::String("Steve".into()),
                        PrimitiveOrComponent::String("hi".into())
                    ]
                ),
                &lang
            ),
            "<Steve> hi"
        );
        let mut pack = HashMap::new();
        pack.insert("t.num".to_owned(), "%2$s/%1$s %% %s".to_owned());
        let mut lang = PackTranslations::default();
        lang.add(uuid::Uuid::nil(), pack);
        assert_eq!(
            plain_string(
                &tr(
                    "t.num",
                    vec![
                        PrimitiveOrComponent::Integer(1),
                        PrimitiveOrComponent::Double(2.0)
                    ]
                ),
                &lang
            ),
            "2.0/1 % 1"
        );
    }

    #[test]
    fn format_errors_give_the_template() {
        let mut pack = HashMap::new();
        pack.insert("t.bad".to_owned(), "100% sure %s".to_owned());
        pack.insert("t.missing".to_owned(), "a %s b".to_owned());
        pack.insert("t.d".to_owned(), "%d items".to_owned());
        let mut lang = PackTranslations::default();
        lang.add(uuid::Uuid::nil(), pack);
        assert_eq!(plain_string(&tr("t.bad", vec![]), &lang), "100% sure %s");
        assert_eq!(plain_string(&tr("t.missing", vec![]), &lang), "a %s b");
        assert_eq!(
            plain_string(&tr("t.d", vec![PrimitiveOrComponent::Integer(3)]), &lang),
            "%d items"
        );
        // a trailing '%' is the "end of string" conversion, which isn't 's'
        let mut pack = HashMap::new();
        pack.insert("t.end".to_owned(), "50%".to_owned());
        lang.add(uuid::Uuid::from_u128(1), pack);
        assert_eq!(plain_string(&tr("t.end", vec![]), &lang), "50%");
    }

    #[test]
    fn deprecated_keys_like_vanilla() {
        let lang = PackTranslations::default();
        // removed: vanilla shows the key
        assert_eq!(
            plain_string(&tr("block.minecraft.grass", vec![]), &lang),
            "block.minecraft.grass"
        );
        // renamed: the old key's text moved to the new key
        assert_eq!(
            lang.get("item.minecraft.dune_armor_trim_smithing_template")
                .as_deref(),
            Some("Dune Armor Trim")
        );
        assert_eq!(
            lang.get("item.minecraft.dune_armor_trim_smithing_template.new"),
            None
        );
        assert_eq!(
            lang.get("debug.crash.message").as_deref(),
            Some("%s + %s is held down. This will crash the game unless released.")
        );
    }

    #[test]
    fn components_vanilla_resolves_on_the_client() {
        let lang = PackTranslations::default();
        let parse = |nbt: simdnbt::owned::NbtCompound| {
            let mut buf = Vec::new();
            simdnbt::owned::Nbt::Some(simdnbt::owned::BaseNbt::new("", nbt))
                .write_unnamed(&mut buf);
            let borrowed =
                simdnbt::borrow::read_unnamed(&mut std::io::Cursor::new(&buf[..])).unwrap();
            let simdnbt::borrow::Nbt::Some(base) = borrowed else {
                panic!()
            };
            FormattedText::from_nbt_compound(base.as_compound()).unwrap()
        };
        use simdnbt::owned::{NbtCompound, NbtTag};
        let c = |pairs: Vec<(&str, NbtTag)>| {
            NbtCompound::from_values(pairs.into_iter().map(|(k, v)| (k.into(), v)).collect())
        };
        let keybind = parse(c(vec![("keybind", NbtTag::String("key.forward".into()))]));
        assert_eq!(plain_string(&keybind, &lang), "W");
        let keybind = parse(c(vec![("keybind", NbtTag::String("key.sneak".into()))]));
        assert_eq!(plain_string(&keybind, &lang), "Left Shift");
        let modded = parse(c(vec![(
            "keybind",
            NbtTag::String("key.meteor-client.open-gui".into()),
        )]));
        assert_eq!(plain_string(&modded, &lang), "key.meteor-client.open-gui");
        let selector = parse(c(vec![("selector", NbtTag::String("@p".into()))]));
        assert_eq!(plain_string(&selector, &lang), "@p");
        let fallback = parse(c(vec![
            ("translate", NbtTag::String("flashback.marker".into())),
            ("fallback", NbtTag::String("Marker".into())),
        ]));
        assert_eq!(plain_string(&fallback, &lang), "Marker");
        let text = FormattedText::Text(TextComponent::new("a"));
        assert_eq!(plain_string(&text, &lang), "a");
        assert_eq!(java_double(1.0e10), "1.0E10");
        assert_eq!(java_double(0.5), "0.5");
        assert_eq!(java_float(3.0), "3.0");
    }
}
