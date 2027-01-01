//! Capture all immediate children before calling a Rust visitor.

use std::vec::IntoIter;

use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use serde::{
    Deserializer,
    de::{
        DeserializeSeed, EnumAccess, MapAccess, SeqAccess, VariantAccess, Visitor,
        value::{StrDeserializer, StringDeserializer},
    },
};

use crate::vm::conversion::{
    ConversionMember, ConversionValue,
    types::{Codec, Conversion, Decode},
};

use super::{Error, Shape, check_option, unsupported};

pub(super) struct Reader<'a, 'scope, 'vm> {
    pub(super) scope: &'a mut Conversion<'scope, 'vm>,
    pub(super) expected: &'a Ty,
    pub(super) value: ConversionValue,
    pub(super) depth: usize,
}

impl<'a, 'scope, 'vm> Reader<'a, 'scope, 'vm> {
    fn scalar<T: Codec + Decode>(self) -> Result<T, Error> {
        if self.expected != &T::ty() {
            return Err(unsupported("scalar type"));
        }
        Ok(T::decode(self.value, self.scope, self.depth)?)
    }

    fn pack(self, shape: Shape) -> Result<Compound<'a, 'scope, 'vm>, Error> {
        self.scope.node(self.depth)?;
        let layout = shape.layout(self.expected, self.scope)?;
        let values = self.scope.snapshot(&layout, self.value)?;
        Ok(Compound {
            scope: self.scope,
            fields: shape.fields.into_iter(),
            values: values.into_iter(),
            names: shape.names.into_iter(),
            pending: None,
            next: 0,
            depth: self.depth + 1,
        })
    }

    fn variant(self) -> Result<(String, Compound<'a, 'scope, 'vm>), Error> {
        let root = self.value.root()?;
        let tag = usize::from(self.scope.enum_tag(root, self.expected)?);
        let mut shape = Shape::enumeration(self.scope, self.expected, |index, _| index == tag)?;
        let name = shape
            .variant
            .take()
            .ok_or_else(|| unsupported("enum variant"))?;
        Ok((name, self.pack(shape)?))
    }
}

macro_rules! scalars {
    ($($method:ident: $ty:ty => $visit:ident),+ $(,)?) => {$(
        fn $method<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
            visitor.$visit(self.scalar::<$ty>()?)
        }
    )+};
}

impl<'de> Deserializer<'de> for Reader<'_, '_, '_> {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.expected.kind() {
            TyKind::Builtin(BuiltinType::Unit) => self.deserialize_unit(visitor),
            TyKind::Builtin(BuiltinType::Bool) => self.deserialize_bool(visitor),
            TyKind::Builtin(BuiltinType::Char) => self.deserialize_char(visitor),
            TyKind::Builtin(BuiltinType::I8) => self.deserialize_i8(visitor),
            TyKind::Builtin(BuiltinType::I16) => self.deserialize_i16(visitor),
            TyKind::Builtin(BuiltinType::I32) => self.deserialize_i32(visitor),
            TyKind::Builtin(BuiltinType::I64) => self.deserialize_i64(visitor),
            TyKind::Builtin(BuiltinType::U8) => self.deserialize_u8(visitor),
            TyKind::Builtin(BuiltinType::U16) => self.deserialize_u16(visitor),
            TyKind::Builtin(BuiltinType::U32) => self.deserialize_u32(visitor),
            TyKind::Builtin(BuiltinType::U64) => self.deserialize_u64(visitor),
            TyKind::Builtin(BuiltinType::F32) => self.deserialize_f32(visitor),
            TyKind::Builtin(BuiltinType::F64) => self.deserialize_f64(visitor),
            TyKind::Builtin(BuiltinType::String) => self.deserialize_string(visitor),
            TyKind::Tuple(fields) => self.deserialize_tuple(fields.len(), visitor),
            TyKind::Struct(_) => self.deserialize_struct("", &[], visitor),
            TyKind::Enum(_) => self.deserialize_enum("", &[], visitor),
            _ => Err(unsupported("dynamic value")),
        }
    }

    scalars!(
        deserialize_bool: bool => visit_bool, deserialize_i8: i8 => visit_i8,
        deserialize_i16: i16 => visit_i16, deserialize_i32: i32 => visit_i32,
        deserialize_i64: i64 => visit_i64, deserialize_u8: u8 => visit_u8,
        deserialize_u16: u16 => visit_u16, deserialize_u32: u32 => visit_u32,
        deserialize_u64: u64 => visit_u64, deserialize_f32: f32 => visit_f32,
        deserialize_f64: f64 => visit_f64, deserialize_char: char => visit_char,
        deserialize_string: String => visit_string,
    );

    fn deserialize_i128<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Error> {
        Err(unsupported("i128"))
    }

    fn deserialize_u128<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Error> {
        Err(unsupported("u128"))
    }

    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_string(visitor)
    }

    fn deserialize_bytes<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Error> {
        Err(unsupported("bytes"))
    }

    fn deserialize_byte_buf<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Error> {
        Err(unsupported("byte buffer"))
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        check_option(self.expected)?;
        let (variant, mut pack) = self.variant()?;
        match (variant.as_str(), pack.fields.len()) {
            ("None", 0) => visitor.visit_none(),
            ("Some", 1) => pack.with_child(|reader| visitor.visit_some(reader)),
            _ => Err(unsupported("Option payload")),
        }
    }

    fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.scalar::<()>()?;
        visitor.visit_unit()
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: V,
    ) -> Result<V::Value, Error> {
        Err(unsupported("unit struct"))
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: V,
    ) -> Result<V::Value, Error> {
        Err(unsupported("newtype struct"))
    }

    fn deserialize_seq<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Error> {
        Err(unsupported("sequence"))
    }

    fn deserialize_tuple<V: Visitor<'de>>(self, len: usize, visitor: V) -> Result<V::Value, Error> {
        let shape = Shape::tuple(self.expected, len)?;
        self.pack(shape)?.sequence(visitor)
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: usize,
        _: V,
    ) -> Result<V::Value, Error> {
        Err(unsupported("tuple struct"))
    }

    fn deserialize_map<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Error> {
        Err(unsupported("map"))
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        let shape = Shape::structure(self.scope, self.expected)?;
        let mut pack = self.pack(shape)?;
        let result = visitor.visit_map(&mut pack)?;
        if pack.pending.is_some() || pack.fields.len() != 0 {
            return Err(unsupported("visitor left unread struct fields"));
        }
        Ok(result)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        let (name, pack) = self.variant()?;
        visitor.visit_enum(Variant { name, pack })
    }

    fn deserialize_identifier<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_string(visitor)
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Error> {
        Err(unsupported("ignored serialized field"))
    }
}

struct Compound<'a, 'scope, 'vm> {
    scope: &'a mut Conversion<'scope, 'vm>,
    fields: IntoIter<Ty>,
    values: IntoIter<ConversionValue>,
    names: IntoIter<String>,
    pending: Option<String>,
    next: usize,
    depth: usize,
}

impl Compound<'_, '_, '_> {
    fn with_child<T>(
        &mut self,
        read: impl FnOnce(Reader<'_, '_, '_>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let expected = self
            .fields
            .next()
            .ok_or_else(|| unsupported("missing child type"))?;
        let value = self
            .values
            .next()
            .ok_or_else(|| unsupported("missing child value"))?;
        self.next += 1;
        read(Reader {
            scope: self.scope,
            expected: &expected,
            value,
            depth: self.depth,
        })
    }

    fn sequence<'de, V: Visitor<'de>>(mut self, visitor: V) -> Result<V::Value, Error> {
        let result = visitor.visit_seq(&mut self)?;
        if self.fields.len() != 0 {
            return Err(unsupported("visitor left unread sequence elements"));
        }
        Ok(result)
    }
}

impl<'de> SeqAccess<'de> for Compound<'_, '_, '_> {
    type Error = Error;

    fn next_element_seed<S: DeserializeSeed<'de>>(
        &mut self,
        seed: S,
    ) -> Result<Option<S::Value>, Error> {
        if self.fields.len() == 0 {
            return Ok(None);
        }
        let index = self.next;
        self.with_child(|reader| seed.deserialize(reader))
            .map(Some)
            .map_err(|error| error.at(ConversionMember::Element(index)))
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.fields.len())
    }
}

impl<'de> MapAccess<'de> for Compound<'_, '_, '_> {
    type Error = Error;

    fn next_key_seed<S: DeserializeSeed<'de>>(
        &mut self,
        seed: S,
    ) -> Result<Option<S::Value>, Error> {
        if self.pending.is_some() {
            return Err(unsupported("key requested before its value"));
        }
        let Some(name) = self.names.next() else {
            return Ok(None);
        };
        let result = seed.deserialize(StringDeserializer::<Error>::new(name.clone()))?;
        self.pending = Some(name);
        Ok(Some(result))
    }

    fn next_value_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<S::Value, Error> {
        let name = self
            .pending
            .take()
            .ok_or_else(|| unsupported("value requested without a key"))?;
        self.with_child(|reader| seed.deserialize(reader))
            .map_err(|error| error.at(ConversionMember::Field(name)))
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.fields.len())
    }
}

struct Variant<'a, 'scope, 'vm> {
    name: String,
    pack: Compound<'a, 'scope, 'vm>,
}

impl<'de> EnumAccess<'de> for Variant<'_, '_, '_> {
    type Error = Error;
    type Variant = Self;

    fn variant_seed<S: DeserializeSeed<'de>>(self, seed: S) -> Result<(S::Value, Self), Error> {
        let name = seed.deserialize(StrDeserializer::<Error>::new(&self.name))?;
        Ok((name, self))
    }
}

impl<'de> VariantAccess<'de> for Variant<'_, '_, '_> {
    type Error = Error;

    fn unit_variant(self) -> Result<(), Error> {
        if self.pack.fields.len() == 0 {
            Ok(())
        } else {
            Err(unsupported("unit variant arity"))
        }
    }

    fn newtype_variant_seed<S: DeserializeSeed<'de>>(mut self, seed: S) -> Result<S::Value, Error> {
        if self.pack.fields.len() != 1 {
            return Err(unsupported("newtype variant arity"));
        }
        self.pack.with_child(|reader| seed.deserialize(reader))
    }

    fn tuple_variant<V: Visitor<'de>>(self, len: usize, visitor: V) -> Result<V::Value, Error> {
        if self.pack.fields.len() != len {
            return Err(unsupported("tuple variant arity"));
        }
        self.pack.sequence(visitor)
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        _: &'static [&'static str],
        _: V,
    ) -> Result<V::Value, Error> {
        Err(unsupported("record variant"))
    }
}
