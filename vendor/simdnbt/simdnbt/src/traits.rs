use std::{collections::HashMap, fmt::Display, hash::Hash, str::FromStr};

use crate::{DeserializeError, borrow, owned};

pub trait Deserialize: Sized {
    fn from_nbt(nbt: &borrow::BaseNbt) -> Result<Self, DeserializeError> {
        Self::from_compound(nbt.as_compound())
    }

    fn from_compound(compound: borrow::NbtCompound) -> Result<Self, DeserializeError>;
}

pub trait Serialize: Sized {
    fn to_nbt(self) -> owned::BaseNbt {
        owned::BaseNbt::new("", self.to_compound())
    }

    fn to_compound(self) -> owned::NbtCompound;
}

pub trait FromNbtTag: Sized {
    fn from_nbt_tag(tag: borrow::NbtTag) -> Option<Self>;
    fn from_optional_nbt_tag(
        tag: Option<borrow::NbtTag>,
    ) -> Result<Option<Self>, DeserializeError> {
        match tag {
            Some(tag) => Ok(Self::from_nbt_tag(tag)),
            None => Err(DeserializeError::MissingField),
        }
    }
}

pub trait ToNbtTag: Sized {
    fn to_nbt_tag(self) -> owned::NbtTag;
    fn to_optional_nbt_tag(self) -> Option<owned::NbtTag> {
        Some(self.to_nbt_tag())
    }
}

impl<K: Display + FromStr + Eq + Hash, V: FromNbtTag> Deserialize for HashMap<K, V> {
    fn from_compound(compound: borrow::NbtCompound) -> Result<Self, DeserializeError> {
        let mut hashmap = HashMap::new();

        for (k, v) in compound.iter() {
            let k_str = k.to_str();
            let k_parsed = k_str
                .parse()
                .map_err(|_| DeserializeError::MismatchedFieldType("key".to_owned()))?;

            let v_parsed = V::from_nbt_tag(v).ok_or_else(|| {
                DeserializeError::MismatchedFieldType(format!("value for key {k_str}"))
            })?;

            hashmap.insert(k_parsed, v_parsed);
        }

        Ok(hashmap)
    }
}
impl<K: Display + FromStr + Eq + Hash, V: ToNbtTag> Serialize for HashMap<K, V> {
    fn to_compound(self) -> owned::NbtCompound {
        let mut compound = owned::NbtCompound::new();

        for (k, v) in self {
            compound.insert(k.to_string(), v.to_nbt_tag());
        }

        compound
    }
}

impl Deserialize for owned::NbtCompound {
    fn from_compound(compound: borrow::NbtCompound) -> Result<Self, DeserializeError> {
        Ok(compound.to_owned())
    }
}
impl Serialize for owned::NbtCompound {
    fn to_compound(self) -> owned::NbtCompound {
        self
    }
}

impl<T: Deserialize> FromNbtTag for T {
    fn from_nbt_tag(tag: borrow::NbtTag) -> Option<Self> {
        tag.compound().and_then(|c| Self::from_compound(c).ok())
    }
}

impl<T: Serialize> ToNbtTag for T {
    fn to_nbt_tag(self) -> owned::NbtTag {
        owned::NbtTag::Compound(self.to_compound())
    }
}

impl FromNbtTag for owned::NbtTag {
    fn from_nbt_tag(tag: borrow::NbtTag) -> Option<Self> {
        Some(tag.to_owned())
    }
}
impl ToNbtTag for owned::NbtTag {
    fn to_nbt_tag(self) -> owned::NbtTag {
        self
    }
}

// Basalt patch: numeric fields accept any numeric NBT tag. The exact tag type
// is always tried first, so data from vanilla servers is read exactly as
// before; the fallback only kicks in for servers (e.g. Pumpkin, Minestom) that
// encode registry numbers with a different tag width (Long instead of Int,
// Double instead of Float, ...).
fn any_int(tag: &borrow::NbtTag) -> Option<i64> {
    tag.long()
        .or_else(|| tag.int().map(i64::from))
        .or_else(|| tag.short().map(i64::from))
        .or_else(|| tag.byte().map(i64::from))
        .or_else(|| {
            let f = tag.double().or_else(|| tag.float().map(f64::from))?;
            (f.fract() == 0.0 && f >= i64::MIN as f64 && f <= i64::MAX as f64).then_some(f as i64)
        })
}
fn any_float(tag: &borrow::NbtTag) -> Option<f64> {
    tag.double()
        .or_else(|| tag.float().map(f64::from))
        .or_else(|| tag.long().map(|v| v as f64))
        .or_else(|| tag.int().map(f64::from))
        .or_else(|| tag.short().map(f64::from))
        .or_else(|| tag.byte().map(f64::from))
}

// standard nbt types
impl FromNbtTag for i8 {
    fn from_nbt_tag(tag: borrow::NbtTag) -> Option<Self> {
        tag.byte().or_else(|| any_int(&tag).and_then(|v| i8::try_from(v).ok()))
    }
}
impl ToNbtTag for i8 {
    fn to_nbt_tag(self) -> owned::NbtTag {
        owned::NbtTag::Byte(self)
    }
}

impl FromNbtTag for i16 {
    fn from_nbt_tag(tag: borrow::NbtTag) -> Option<Self> {
        tag.short().or_else(|| any_int(&tag).and_then(|v| i16::try_from(v).ok()))
    }
}
impl ToNbtTag for i16 {
    fn to_nbt_tag(self) -> owned::NbtTag {
        owned::NbtTag::Short(self)
    }
}

impl FromNbtTag for i32 {
    fn from_nbt_tag(tag: borrow::NbtTag) -> Option<Self> {
        tag.int().or_else(|| any_int(&tag).and_then(|v| i32::try_from(v).ok()))
    }
}
impl ToNbtTag for i32 {
    fn to_nbt_tag(self) -> owned::NbtTag {
        owned::NbtTag::Int(self)
    }
}

impl FromNbtTag for i64 {
    fn from_nbt_tag(tag: borrow::NbtTag) -> Option<Self> {
        tag.long().or_else(|| any_int(&tag))
    }
}
impl ToNbtTag for i64 {
    fn to_nbt_tag(self) -> owned::NbtTag {
        owned::NbtTag::Long(self)
    }
}

impl FromNbtTag for f32 {
    fn from_nbt_tag(tag: borrow::NbtTag) -> Option<Self> {
        tag.float().or_else(|| any_float(&tag).map(|v| v as f32))
    }
}
impl ToNbtTag for f32 {
    fn to_nbt_tag(self) -> owned::NbtTag {
        owned::NbtTag::Float(self)
    }
}

impl FromNbtTag for f64 {
    fn from_nbt_tag(tag: borrow::NbtTag) -> Option<Self> {
        tag.double().or_else(|| any_float(&tag))
    }
}
impl ToNbtTag for f64 {
    fn to_nbt_tag(self) -> owned::NbtTag {
        owned::NbtTag::Double(self)
    }
}

impl FromNbtTag for String {
    fn from_nbt_tag(tag: borrow::NbtTag) -> Option<Self> {
        tag.string().map(|s| s.to_string())
    }
}
impl ToNbtTag for String {
    fn to_nbt_tag(self) -> owned::NbtTag {
        owned::NbtTag::String(self.into())
    }
}

impl ToNbtTag for &str {
    fn to_nbt_tag(self) -> owned::NbtTag {
        owned::NbtTag::String(self.into())
    }
}

// unsigned integers
impl FromNbtTag for u8 {
    fn from_nbt_tag(tag: borrow::NbtTag) -> Option<Self> {
        tag.byte()
            .map(|b| b as u8)
            .or_else(|| any_int(&tag).and_then(|v| u8::try_from(v).ok()))
    }
}
impl ToNbtTag for u8 {
    fn to_nbt_tag(self) -> owned::NbtTag {
        owned::NbtTag::Byte(self as i8)
    }
}

impl FromNbtTag for u16 {
    fn from_nbt_tag(tag: borrow::NbtTag) -> Option<Self> {
        tag.short()
            .map(|s| s as u16)
            .or_else(|| any_int(&tag).and_then(|v| u16::try_from(v).ok()))
    }
}
impl ToNbtTag for u16 {
    fn to_nbt_tag(self) -> owned::NbtTag {
        owned::NbtTag::Short(self as i16)
    }
}

impl FromNbtTag for u32 {
    fn from_nbt_tag(tag: borrow::NbtTag) -> Option<Self> {
        tag.int()
            .map(|i| i as u32)
            .or_else(|| any_int(&tag).and_then(|v| u32::try_from(v).ok()))
    }
}
impl ToNbtTag for u32 {
    fn to_nbt_tag(self) -> owned::NbtTag {
        owned::NbtTag::Int(self as i32)
    }
}

impl FromNbtTag for u64 {
    fn from_nbt_tag(tag: borrow::NbtTag) -> Option<Self> {
        tag.long()
            .map(|l| l as u64)
            .or_else(|| any_int(&tag).and_then(|v| u64::try_from(v).ok()))
    }
}
impl ToNbtTag for u64 {
    fn to_nbt_tag(self) -> owned::NbtTag {
        owned::NbtTag::Long(self as i64)
    }
}

// lists
impl FromNbtTag for Vec<String> {
    fn from_nbt_tag(tag: borrow::NbtTag) -> Option<Self> {
        tag.list().and_then(|l| {
            l.strings()
                .map(|s| s.iter().map(|s| s.to_string()).collect())
        })
    }
}
impl ToNbtTag for Vec<String> {
    fn to_nbt_tag(self) -> owned::NbtTag {
        owned::NbtTag::List(owned::NbtList::String(
            self.into_iter().map(|s| s.into()).collect(),
        ))
    }
}

// slightly less standard types
impl<T: FromNbtTag> FromNbtTag for Option<T> {
    fn from_nbt_tag(tag: borrow::NbtTag) -> Option<Self> {
        Some(T::from_nbt_tag(tag))
    }
    fn from_optional_nbt_tag(
        tag: Option<borrow::NbtTag>,
    ) -> Result<Option<Self>, DeserializeError> {
        match tag {
            Some(tag) => Ok(Some(T::from_nbt_tag(tag))),
            None => Ok(Some(None)),
        }
    }
}
impl<T: ToNbtTag> ToNbtTag for Option<T> {
    fn to_nbt_tag(self) -> owned::NbtTag {
        panic!("Called to_nbt_tag on Option<T>. Use to_optional_nbt_tag instead.")
    }
    fn to_optional_nbt_tag(self) -> Option<owned::NbtTag> {
        self.map(|t| t.to_nbt_tag())
    }
}

impl<T: Deserialize> FromNbtTag for Vec<Option<T>> {
    /// A list of compounds where `None` is an empty compound
    fn from_nbt_tag(tag: borrow::NbtTag) -> Option<Self> {
        let list = tag.list()?;
        let list = list.compounds()?;
        let mut vec = Vec::with_capacity(list.approx_len() as usize);
        for tag in list {
            if tag.is_empty() {
                vec.push(None);
            } else {
                vec.push(Some(T::from_compound(tag).ok()?));
            }
        }

        Some(vec)
    }
}
impl<T: Serialize> ToNbtTag for Vec<Option<T>> {
    fn to_nbt_tag(self) -> owned::NbtTag {
        owned::NbtTag::List(owned::NbtList::Compound(
            self.into_iter()
                .map(|t| match t {
                    Some(t) => t.to_compound(),
                    None => owned::NbtCompound::new(),
                })
                .collect(),
        ))
    }
}

impl<T: Deserialize> FromNbtTag for Vec<T> {
    fn from_nbt_tag(tag: borrow::NbtTag) -> Option<Self> {
        let list = tag.list()?;
        let list = list.compounds()?;
        let mut vec = Vec::with_capacity(list.approx_len() as usize);
        for tag in list {
            vec.push(T::from_compound(tag).ok()?);
        }

        Some(vec)
    }
}
impl<T: Serialize> ToNbtTag for Vec<T> {
    fn to_nbt_tag(self) -> owned::NbtTag {
        owned::NbtTag::List(owned::NbtList::Compound(
            self.into_iter().map(|t| t.to_compound()).collect(),
        ))
    }
}

impl FromNbtTag for bool {
    fn from_nbt_tag(tag: borrow::NbtTag) -> Option<Self> {
        tag.byte().map(|b| b != 0).or_else(|| any_int(&tag).map(|v| v != 0))
    }
}
impl ToNbtTag for bool {
    fn to_nbt_tag(self) -> owned::NbtTag {
        owned::NbtTag::Byte(if self { 1 } else { 0 })
    }
}

impl ToNbtTag for owned::NbtList {
    fn to_nbt_tag(self) -> owned::NbtTag {
        owned::NbtTag::List(self)
    }
}

impl FromNbtTag for () {
    fn from_nbt_tag(_: borrow::NbtTag) -> Option<Self> {
        Some(())
    }
}
impl ToNbtTag for () {
    fn to_nbt_tag(self) -> owned::NbtTag {
        owned::NbtTag::Compound(owned::NbtCompound::new())
    }
}

impl ToNbtTag for owned::Nbt {
    fn to_nbt_tag(self) -> owned::NbtTag {
        owned::NbtTag::Compound((**self).to_owned())
    }
}
impl FromNbtTag for owned::Nbt {
    fn from_nbt_tag(tag: borrow::NbtTag) -> Option<Self> {
        Some(Self::new("".into(), tag.to_owned().into()))
    }
}
