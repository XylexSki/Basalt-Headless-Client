#[cfg(all(feature = "azalea-buf", feature = "simdnbt"))]
use std::io::{self, Cursor, Write};
use std::{
    fmt::{self, Display},
    sync::LazyLock,
};

#[cfg(all(feature = "azalea-buf", feature = "simdnbt"))]
use azalea_buf::{AzBuf, BufReadError};
use serde::{Deserialize, Deserializer, Serialize, de};

use crate::{
    base_component::BaseComponent,
    style::{ChatFormatting, Style},
    text_component::TextComponent,
    translatable_component::{PrimitiveOrComponent, TranslatableComponent},
};

/// A chat component, basically anything you can see in chat.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum FormattedText {
    Text(TextComponent),
    Translatable(TranslatableComponent),
}

pub static DEFAULT_STYLE: LazyLock<Style> = LazyLock::new(|| Style {
    color: Some(ChatFormatting::White.try_into().unwrap()),
    ..Style::default()
});

/// A chat component
impl FormattedText {
    pub fn get_base_mut(&mut self) -> &mut BaseComponent {
        match self {
            Self::Text(c) => &mut c.base,
            Self::Translatable(c) => &mut c.base,
        }
    }

    pub fn get_base(&self) -> &BaseComponent {
        match self {
            Self::Text(c) => &c.base,
            Self::Translatable(c) => &c.base,
        }
    }

    /// Add a component as a sibling of this one
    fn append(&mut self, sibling: FormattedText) {
        self.get_base_mut().siblings.push(sibling);
    }

    /// Render all components into a single `String`, using your custom
    /// closures to drive styling, text transformation, and final cleanup.
    ///
    /// # Type parameters
    ///
    /// - `F`: `(running, component, default) -> (prefix, suffix)` for
    ///   per-component styling
    /// - `S`: `&str -> String` for text tweaks (escaping, mapping, etc.)
    /// - `C`: `&final_running_style -> String` for any trailing cleanup
    ///
    /// # Arguments
    ///
    /// - `style_formatter`: how to open/close each component's style
    /// - `text_formatter`: how to turn raw text into output text
    /// - `cleanup_formatter`: emit after all components (e.g. reset codes)
    /// - `default_style`: where to reset when a component's `reset` is true
    ///
    /// # Example
    ///
    /// ```rust
    /// use azalea_chat::{FormattedText, DEFAULT_STYLE};
    /// use serde::de::Deserialize;
    ///
    /// let component = FormattedText::deserialize(&serde_json::json!({
    ///    "text": "Hello, world!",
    ///    "color": "red",
    /// })).unwrap();
    ///
    /// let ansi = component.to_custom_format(
    ///     |running, new| (running.compare_ansi(new), "".to_owned()),
    ///     |text| text.to_string(),
    ///     |style| {
    ///         if !style.is_empty() {
    ///             "\u{1b}[m".to_owned()
    ///         } else {
    ///             "".to_owned()
    ///         }
    ///     },
    ///     &DEFAULT_STYLE,
    /// );
    /// println!("{ansi}");
    /// ```
    pub fn to_custom_format<F, S, C>(
        &self,
        mut style_formatter: F,
        mut text_formatter: S,
        mut cleanup_formatter: C,
        default_style: &Style,
    ) -> String
    where
        F: FnMut(&Style, &Style) -> (String, String),
        S: FnMut(&str) -> String,
        C: FnMut(&Style) -> String,
    {
        let mut output = String::new();

        let mut running_style = Style::default();
        self.to_custom_format_recursive(
            &mut output,
            &mut style_formatter,
            &mut text_formatter,
            &default_style.clone(),
            &mut running_style,
        );
        output.push_str(&cleanup_formatter(&running_style));

        output
    }

    fn to_custom_format_recursive<F, S>(
        &self,
        output: &mut String,
        style_formatter: &mut F,
        text_formatter: &mut S,
        parent_style: &Style,
        running_style: &mut Style,
    ) where
        F: FnMut(&Style, &Style) -> (String, String),
        S: FnMut(&str) -> String,
    {
        let component_style = &self.get_base().style;
        let new_style = parent_style.merged_with(component_style);

        let mut append_text = |text: &str| {
            if !text.is_empty() {
                let (formatted_style_prefix, formatted_style_suffix) =
                    style_formatter(running_style, &new_style);
                let formatted_text = text_formatter(text);

                output.push_str(&formatted_style_prefix);
                output.push_str(&formatted_text);
                output.push_str(&formatted_style_suffix);

                *running_style = new_style.clone();
            }
        };

        match &self {
            Self::Text(c) => {
                append_text(&c.text);
            }
            Self::Translatable(c) => match c.read() {
                Ok(c) => {
                    FormattedText::Text(c).to_custom_format_recursive(
                        output,
                        style_formatter,
                        text_formatter,
                        &new_style,
                        running_style,
                    );
                }
                Err(_) => {
                    append_text(&c.key);
                }
            },
        };

        for sibling in &self.get_base().siblings {
            sibling.to_custom_format_recursive(
                output,
                style_formatter,
                text_formatter,
                &new_style,
                running_style,
            );
        }
    }

    /// Convert this component into an
    /// [ANSI string](https://en.wikipedia.org/wiki/ANSI_escape_code).
    ///
    /// This is the same as [`FormattedText::to_ansi`], but you can specify a
    /// default [`Style`] to use.
    pub fn to_ansi_with_custom_style(&self, default_style: &Style) -> String {
        self.to_custom_format(
            |running, new| (running.compare_ansi(new), "".to_owned()),
            |text| text.to_owned(),
            |style| if !style.is_empty() { "\u{1b}[m" } else { "" }.to_owned(),
            default_style,
        )
    }

    /// Convert this component into an
    /// [ANSI string](https://en.wikipedia.org/wiki/ANSI_escape_code), so you
    /// can print it to your terminal and get styling.
    ///
    /// This is technically a shortcut for
    /// [`FormattedText::to_ansi_with_custom_style`] with a default [`Style`]
    /// colored white.
    ///
    /// If you don't want the result to be styled at all, use
    /// [`Self::to_string`](#method.fmt-1).
    ///
    /// # Examples
    ///
    /// ```rust
    /// use azalea_chat::FormattedText;
    /// use serde::de::Deserialize;
    ///
    /// let component = FormattedText::deserialize(&serde_json::json!({
    ///    "text": "Hello, world!",
    ///    "color": "red",
    /// })).unwrap();
    ///
    /// println!("{}", component.to_ansi());
    /// ```
    pub fn to_ansi(&self) -> String {
        self.to_ansi_with_custom_style(&DEFAULT_STYLE)
    }

    /// Similar to [`Self::to_ansi`] but renders the result as HTML instead.
    pub fn to_html(&self) -> String {
        self.to_custom_format(
            |running, new| {
                (
                    format!(
                        "<span style=\"{}\">",
                        running.merged_with(new).get_html_style()
                    ),
                    "</span>".to_owned(),
                )
            },
            |text| {
                text.replace("&", "&amp;")
                    .replace("<", "&lt;")
                    // usually unnecessary but good for compatibility
                    .replace(">", "&gt;")
                    .replace("\n", "<br>")
            },
            |_| "".to_owned(),
            &DEFAULT_STYLE,
        )
    }
}

impl IntoIterator for FormattedText {
    type Item = FormattedText;
    type IntoIter = std::vec::IntoIter<Self::Item>;

    /// Recursively call the function for every component in this component
    fn into_iter(self) -> Self::IntoIter {
        let base = self.get_base();
        let siblings = base.siblings.clone();
        let mut v: Vec<FormattedText> = Vec::with_capacity(siblings.len() + 1);
        v.push(self);
        for sibling in siblings {
            v.extend(sibling);
        }

        v.into_iter()
    }
}

impl<'de> Deserialize<'de> for FormattedText {
    fn deserialize<D>(de: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let json: serde_json::Value = serde::Deserialize::deserialize(de)?;

        // we create a component that we might add siblings to
        let mut component: FormattedText;

        // if it's primitive, make it a text component
        if !json.is_array() && !json.is_object() {
            return Ok(FormattedText::Text(TextComponent::new(
                json.as_str().unwrap_or("").to_owned(),
            )));
        }
        // if it's an object, do things with { text } and stuff
        else if json.is_object() {
            if let Some(text) = json.get("text") {
                let text = text.as_str().unwrap_or("").to_owned();
                component = FormattedText::Text(TextComponent::new(text));
            } else if let Some(translate) = json.get("translate") {
                let translate = translate
                    .as_str()
                    .ok_or_else(|| de::Error::custom("\"translate\" must be a string"))?
                    .into();
                let fallback = if let Some(fallback) = json.get("fallback") {
                    Some(
                        fallback
                            .as_str()
                            .ok_or_else(|| de::Error::custom("\"fallback\" must be a string"))?
                            .to_owned(),
                    )
                } else {
                    None
                };
                if let Some(with) = json.get("with") {
                    let with_array = with
                        .as_array()
                        .ok_or_else(|| de::Error::custom("\"with\" must be an array"))?
                        .iter()
                        .map(|item| {
                            PrimitiveOrComponent::deserialize(item).map_err(de::Error::custom)
                        })
                        .collect::<Result<Vec<PrimitiveOrComponent>, _>>()?;

                    component = FormattedText::Translatable(TranslatableComponent::with_fallback(
                        translate, fallback, with_array,
                    ));
                } else {
                    // if it doesn't have a "with", just have the with_array be empty
                    component = FormattedText::Translatable(TranslatableComponent::with_fallback(
                        translate,
                        fallback,
                        Vec::new(),
                    ));
                }
            } else if let Some(name) = json.get("keybind") {
                let name = name
                    .as_str()
                    .ok_or_else(|| de::Error::custom("\"keybind\" must be a string"))?;
                component = crate::keybind::keybind(name);
            } else if let Some(score) = json.get("score") {
                if score.get("name").is_none() || score.get("objective").is_none() {
                    return Err(de::Error::missing_field(
                        "A score component needs at least a name and an objective",
                    ));
                }
                // only the server can fill these in; the client shows nothing
                component = crate::keybind::plain("");
            } else if let Some(selector) = json.get("selector") {
                let pattern = selector
                    .as_str()
                    .ok_or_else(|| de::Error::custom("\"selector\" must be a string"))?;
                // an unresolved selector shows its pattern
                component = crate::keybind::plain(pattern);
            } else if json.get("nbt").is_some() {
                component = crate::keybind::plain("");
            } else if json.get("object").is_some()
                || json.get("sprite").is_some()
                || json.get("player").is_some()
            {
                let is_player = match json.get("object").and_then(|o| o.as_str()) {
                    Some("player") => true,
                    Some("atlas") => false,
                    Some(_) => return Err(de::Error::custom("unknown object component")),
                    None => json.get("sprite").is_none(),
                };
                let text = if is_player {
                    let player = json.get("player");
                    let name = player.and_then(|p| {
                        p.as_str()
                            .or_else(|| p.get("name").and_then(|n| n.as_str()))
                    });
                    crate::keybind::player_head_description(name)
                } else {
                    let sprite = json
                        .get("sprite")
                        .and_then(|s| s.as_str())
                        .ok_or_else(|| de::Error::custom("\"sprite\" must be a string"))?;
                    crate::keybind::atlas_description(
                        json.get("atlas").and_then(|a| a.as_str()),
                        sprite,
                    )
                };
                component = crate::keybind::plain(text);
            } else {
                return Err(de::Error::custom(
                    format!("Don't know how to turn {json} into a FormattedText").as_str(),
                ));
            }
            if let Some(extra) = json.get("extra") {
                let Some(extra) = extra.as_array() else {
                    return Err(de::Error::custom("Extra isn't an array"));
                };
                if extra.is_empty() {
                    return Err(de::Error::custom("Unexpected empty array of components"));
                }
                for extra_component in extra {
                    let sibling =
                        FormattedText::deserialize(extra_component).map_err(de::Error::custom)?;
                    component.append(sibling);
                }
            }

            let style = Style::deserialize(&json);
            *component.get_base_mut().style = style;

            return Ok(component);
        }
        // ok so it's not an object, if it's an array deserialize every item
        else if !json.is_array() {
            return Err(de::Error::custom(
                format!("Don't know how to turn {json} into a FormattedText").as_str(),
            ));
        }
        let json_array = json.as_array().unwrap();
        if json_array.is_empty() {
            return Ok(FormattedText::default());
        }
        // the first item in the array is the one that we're gonna return, the others
        // are siblings
        let mut component =
            FormattedText::deserialize(&json_array[0]).map_err(de::Error::custom)?;
        for i in 1..json_array.len() {
            component.append(
                FormattedText::deserialize(json_array.get(i).unwrap())
                    .map_err(de::Error::custom)?,
            );
        }
        Ok(component)
    }
}

#[cfg(feature = "simdnbt")]
impl simdnbt::Serialize for FormattedText {
    fn to_compound(self) -> simdnbt::owned::NbtCompound {
        match self {
            FormattedText::Text(c) => c.to_compound(),
            FormattedText::Translatable(c) => c.to_compound(),
        }
    }
}

/// The arguments of a translatable component, from any kind of NBT list.
#[cfg(feature = "simdnbt")]
fn with_args_from_nbt(list: simdnbt::borrow::NbtList) -> Option<Vec<PrimitiveOrComponent>> {
    use simdnbt::FromNbtTag;

    let mut out = Vec::new();
    if list.empty() {
    } else if let Some(items) = list.strings() {
        out.extend(items.iter().map(|s| PrimitiveOrComponent::String(s.to_string())));
    } else if let Some(items) = list.bytes() {
        // booleans travel as bytes; vanilla prints the number
        out.extend(items.iter().map(|b| PrimitiveOrComponent::Short(*b as i16)));
    } else if let Some(items) = list.shorts() {
        out.extend(items.into_iter().map(PrimitiveOrComponent::Short));
    } else if let Some(items) = list.ints() {
        out.extend(items.into_iter().map(PrimitiveOrComponent::Integer));
    } else if let Some(items) = list.longs() {
        out.extend(items.into_iter().map(PrimitiveOrComponent::Long));
    } else if let Some(items) = list.floats() {
        out.extend(items.into_iter().map(PrimitiveOrComponent::Float));
    } else if let Some(items) = list.doubles() {
        out.extend(items.into_iter().map(PrimitiveOrComponent::Double));
    } else if let Some(items) = list.lists() {
        for item in items {
            out.push(PrimitiveOrComponent::FormattedText(FormattedText::from_nbt_list(item)?));
        }
    } else if let Some(items) = list.compounds() {
        for item in items {
            if let Some(primitive) = item.get("") {
                // a heterogeneous list element: {"": value}
                if let Some(b) = primitive.byte() {
                    out.push(PrimitiveOrComponent::Short(b as i16));
                } else if let Some(s) = primitive.short() {
                    out.push(PrimitiveOrComponent::Short(s));
                } else if let Some(i) = primitive.int() {
                    out.push(PrimitiveOrComponent::Integer(i));
                } else if let Some(l) = primitive.long() {
                    out.push(PrimitiveOrComponent::Long(l));
                } else if let Some(f) = primitive.float() {
                    out.push(PrimitiveOrComponent::Float(f));
                } else if let Some(d) = primitive.double() {
                    out.push(PrimitiveOrComponent::Double(d));
                } else if let Some(s) = primitive.string() {
                    out.push(PrimitiveOrComponent::String(s.to_string()));
                } else {
                    out.push(PrimitiveOrComponent::FormattedText(FormattedText::from_nbt_tag(
                        primitive,
                    )?));
                }
            } else {
                out.push(PrimitiveOrComponent::FormattedText(FormattedText::from_nbt_compound(
                    item,
                )?));
            }
        }
    } else {
        return None;
    }
    Some(out)
}

#[cfg(feature = "simdnbt")]
impl simdnbt::FromNbtTag for FormattedText {
    fn from_nbt_tag(tag: simdnbt::borrow::NbtTag) -> Option<Self> {
        // if it's a string, return a text component with that string
        if let Some(string) = tag.string() {
            Some(FormattedText::from_nbt_string(string))
        }
        // if it's a compound, make it do things with { text } and stuff
        // simdnbt::borrow::NbtTag::Compound(compound) => {
        else if let Some(compound) = tag.compound() {
            FormattedText::from_nbt_compound(compound)
        }
        // ok so it's not a compound, if it's a list deserialize every item
        else if let Some(list) = tag.list() {
            FormattedText::from_nbt_list(list)
        } else {
            Some(FormattedText::Text(TextComponent::new("".to_owned())))
        }
    }
}

#[cfg(feature = "simdnbt")]
impl FormattedText {
    fn from_nbt_string(s: &simdnbt::Mutf8Str) -> Self {
        FormattedText::from(s)
    }
    pub fn from_nbt_list(list: simdnbt::borrow::NbtList) -> Option<FormattedText> {
        use tracing::debug;

        let mut component;
        if let Some(compounds) = list.compounds() {
            component = FormattedText::from_nbt_compound(compounds.first()?)?;
            for compound in compounds.into_iter().skip(1) {
                component.append(FormattedText::from_nbt_compound(compound)?);
            }
        } else if let Some(strings) = list.strings() {
            component = FormattedText::from(*(strings.first()?));
            for &string in strings.iter().skip(1) {
                component.append(FormattedText::from(string));
            }
        } else {
            debug!("couldn't parse {list:?} as FormattedText");
            return None;
        }
        Some(component)
    }

    pub fn from_nbt_compound(compound: simdnbt::borrow::NbtCompound) -> Option<Self> {
        use simdnbt::{Deserialize, FromNbtTag};
        use tracing::{trace, warn};

        let mut component: FormattedText;

        // vanilla picks the contents by "type", or else by the first of these
        // keys that's present (ComponentSerialization's fuzzy codec)
        let kind = compound
            .get("type")
            .and_then(|t| t.string())
            .map(|t| t.to_str().into_owned());
        let kind = match kind.as_deref() {
            Some(k) => k.to_owned(),
            None => {
                let found = [
                    ("text", "text"),
                    ("translate", "translatable"),
                    ("keybind", "keybind"),
                    ("score", "score"),
                    ("selector", "selector"),
                    ("nbt", "nbt"),
                    ("object", "object"),
                    ("sprite", "object"),
                    ("player", "object"),
                ]
                .into_iter()
                .find(|(key, _)| compound.get(key).is_some());
                match found {
                    Some((_, kind)) => kind.to_owned(),
                    None => {
                        // a heterogeneous list element: {"": value}
                        if let Some(tag) = compound.get("") {
                            return FormattedText::from_nbt_tag(tag);
                        }
                        trace!("couldn't tell what kind of text component {compound:?} is");
                        return None;
                    }
                }
            }
        };
        match kind.as_str() {
            "text" => {
                let text = compound.get("text")?.string()?.to_string();
                component = FormattedText::Text(TextComponent::new(text));
            }
            "translatable" => {
                let translate = compound.get("translate")?.string()?.to_string();
                let fallback = compound
                    .get("fallback")
                    .and_then(|f| f.string())
                    .map(|f| f.to_string());
                let mut with_array = Vec::new();
                if let Some(with) = compound.get("with") {
                    with_array = with_args_from_nbt(with.list()?)?;
                }
                component = FormattedText::Translatable(TranslatableComponent::with_fallback(
                    translate, fallback, with_array,
                ));
            }
            "keybind" => {
                let name = compound.get("keybind")?.string()?.to_string();
                component = crate::keybind::keybind(&name);
            }
            "score" => {
                let score = compound.compound("score")?;
                score.get("name")?;
                score.get("objective")?;
                // only the server can fill these in; the client shows nothing
                component = crate::keybind::plain("");
            }
            "selector" => {
                let pattern = compound.get("selector")?.string()?.to_string();
                // an unresolved selector shows its pattern
                component = crate::keybind::plain(pattern);
            }
            "nbt" => {
                compound.get("nbt")?.string()?;
                component = crate::keybind::plain("");
            }
            "object" => {
                let object = compound
                    .get("object")
                    .and_then(|o| o.string())
                    .map(|o| o.to_str().into_owned());
                let is_player = match object.as_deref() {
                    Some("player") => true,
                    Some("atlas") => false,
                    Some(_) => return None,
                    None => compound.get("sprite").is_none(),
                };
                let text = if is_player {
                    let player = compound.get("player")?;
                    let name = if let Some(n) = player.string() {
                        Some(n.to_string())
                    } else {
                        player
                            .compound()
                            .and_then(|c| c.get("name").and_then(|n| n.string()).map(|n| n.to_string()))
                    };
                    crate::keybind::player_head_description(name.as_deref())
                } else {
                    let sprite = compound.get("sprite")?.string()?.to_string();
                    let atlas = compound
                        .get("atlas")
                        .and_then(|a| a.string())
                        .map(|a| a.to_string());
                    crate::keybind::atlas_description(atlas.as_deref(), &sprite)
                };
                component = crate::keybind::plain(text);
            }
            other => {
                trace!("unknown text component type {other}");
                return None;
            }
        }
        if let Some(extra) = compound.get("extra") {
            // if it's an array, deserialize every item
            if let Some(items) = extra.list() {
                if let Some(items) = items.compounds() {
                    for item in items {
                        component.append(FormattedText::from_nbt_compound(item)?);
                    }
                } else if let Some(items) = items.strings() {
                    for item in items {
                        component.append(FormattedText::from_nbt_string(item));
                    }
                } else if let Some(items) = items.lists() {
                    for item in items {
                        component.append(FormattedText::from_nbt_list(item)?);
                    }
                } else {
                    warn!(
                        "couldn't parse {items:?} as FormattedText because it's not a list of compounds or strings"
                    );
                }
            } else {
                component.append(FormattedText::from_nbt_tag(extra)?);
            }
        }

        let base_style = Style::from_compound(compound).ok()?;
        let new_style = &mut component.get_base_mut().style;
        **new_style = new_style.merged_with(&base_style);

        Some(component)
    }
}

#[cfg(feature = "simdnbt")]
impl From<&simdnbt::Mutf8Str> for FormattedText {
    fn from(s: &simdnbt::Mutf8Str) -> Self {
        FormattedText::Text(TextComponent::new(s.to_string()))
    }
}

#[cfg(all(feature = "azalea-buf", feature = "simdnbt"))]
impl AzBuf for FormattedText {
    fn azalea_read(buf: &mut Cursor<&[u8]>) -> Result<Self, BufReadError> {
        use simdnbt::FromNbtTag;
        use tracing::trace;

        let nbt = simdnbt::borrow::read_optional_tag(buf)?;
        trace!(
            "Reading NBT for FormattedText: {:?}",
            nbt.as_ref().map(|n| n.as_tag().to_owned())
        );
        match nbt {
            Some(nbt) => FormattedText::from_nbt_tag(nbt.as_tag()).ok_or(BufReadError::Custom(
                "couldn't convert nbt to chat message".to_owned(),
            )),
            _ => Ok(FormattedText::default()),
        }
    }
    fn azalea_write(&self, buf: &mut impl Write) -> io::Result<()> {
        use simdnbt::Serialize;

        let mut out = Vec::new();
        simdnbt::owned::BaseNbt::write_unnamed(&(self.clone().to_compound().into()), &mut out);
        buf.write_all(&out)
    }
}

impl From<String> for FormattedText {
    fn from(s: String) -> Self {
        FormattedText::Text(TextComponent {
            text: s,
            base: BaseComponent::default(),
        })
    }
}
impl From<&str> for FormattedText {
    fn from(s: &str) -> Self {
        Self::from(s.to_owned())
    }
}
impl From<TranslatableComponent> for FormattedText {
    fn from(c: TranslatableComponent) -> Self {
        FormattedText::Translatable(c)
    }
}
impl From<TextComponent> for FormattedText {
    fn from(c: TextComponent) -> Self {
        FormattedText::Text(c)
    }
}

impl Display for FormattedText {
    /// Render the text in the component but without any formatting/styling.
    ///
    /// If you want the text to be styled, consider using [`Self::to_ansi`] or
    /// [`Self::to_html`].
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FormattedText::Text(c) => c.fmt(f),
            FormattedText::Translatable(c) => c.fmt(f),
        }
    }
}

impl Default for FormattedText {
    fn default() -> Self {
        FormattedText::Text(TextComponent::default())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;
    use crate::style::TextColor;

    #[test]
    fn deserialize_translation() {
        let j: Value =
            serde_json::from_str(r#"{"translate": "translation.test.args", "with": ["a", "b"]}"#)
                .unwrap();
        let component = FormattedText::deserialize(&j).unwrap();
        assert_eq!(
            component,
            FormattedText::Translatable(TranslatableComponent::new(
                "translation.test.args".to_owned(),
                vec![
                    PrimitiveOrComponent::String("a".to_owned()),
                    PrimitiveOrComponent::String("b".to_owned())
                ]
            ))
        );
    }

    #[test]
    fn deserialize_translation_invalid_arguments() {
        let j: Value =
            serde_json::from_str(r#"{"translate": "translation.test.args", "with": {}}"#).unwrap();
        assert!(FormattedText::deserialize(&j).is_err());
    }

    #[test]
    fn deserialize_translation_fallback() {
        let j: Value = serde_json::from_str(r#"{"translate": "translation.test.undefined", "fallback": "fallback: %s", "with": ["a"]}"#).unwrap();
        let component = FormattedText::deserialize(&j).unwrap();
        assert_eq!(
            component,
            FormattedText::Translatable(TranslatableComponent::with_fallback(
                "translation.test.undefined".to_owned(),
                Some("fallback: %s".to_owned()),
                vec![PrimitiveOrComponent::String("a".to_owned())]
            ))
        );
    }

    #[test]
    fn deserialize_translation_invalid_fallback() {
        let j: Value = serde_json::from_str(
            r#"{"translate": "translation.test.undefined", "fallback": {"text": "invalid"}}"#,
        )
        .unwrap();
        assert!(FormattedText::deserialize(&j).is_err());
    }
    #[test]
    fn deserialize_translation_primitive_args() {
        let j: Value = serde_json::from_str(
            r#"{"translate":"commands.list.players", "with": [1, 65536, "<players>", {"text": "unused", "color": "red"}]}"#,
        )
        .unwrap();
        assert_eq!(
            FormattedText::deserialize(&j).unwrap(),
            FormattedText::Translatable(TranslatableComponent::new(
                "commands.list.players".to_owned(),
                vec![
                    PrimitiveOrComponent::Short(1),
                    PrimitiveOrComponent::Integer(65536),
                    PrimitiveOrComponent::String("<players>".to_owned()),
                    PrimitiveOrComponent::FormattedText(FormattedText::Text(
                        TextComponent::new("unused")
                            .with_style(Style::new().color(Some(TextColor::parse("red").unwrap())))
                    ))
                ]
            ))
        );
    }

    #[test]
    fn test_translatable_with_color_inheritance() {
        let json = serde_json::json!({
            "translate": "advancements.story.smelt_iron.title",
            "color": "green",
            "with": [{"text": "Acquire Hardware"}]
        });
        let component = FormattedText::deserialize(&json).unwrap();
        let ansi = component.to_ansi();
        assert!(ansi.contains("\u{1b}[38;2;85;255;85m"));
    }
}
