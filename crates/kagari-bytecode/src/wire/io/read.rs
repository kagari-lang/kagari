//! Packed transport decoder. Reject non-minimal integer encodings before
//! resolving indices. Only fixed-schema records and counted vectors are used.

use super::Input;
use bincode::{Error, ErrorKind::InvalidUtf8Encoding, Result};
use serde::de::{
    DeserializeSeed, Deserializer, EnumAccess, Error as DeError, MapAccess, SeqAccess,
    VariantAccess, Visitor, value::U32Deserializer,
};

fn invalid(detail: &'static str) -> Error {
    DeError::custom(detail)
}

impl<'de> Input<'de, '_> {
    fn byte(&mut self) -> Result<u8> {
        Ok(self.take_bytes(1)?[0])
    }

    fn unsigned(&mut self, bits: u32) -> Result<u128> {
        let mut value = 0;
        for shift in (0..bits).step_by(7) {
            let byte = self.byte()?;
            if (shift != 0 && byte == 0)
                || (bits - shift < 8 && u32::from(byte) >= 1 << (bits - shift))
            {
                return Err(invalid("noncanonical packed integer"));
            }
            value |= u128::from(byte & 127) << shift;
            if byte < 128 {
                return Ok(value);
            }
        }
        Err(invalid("packed integer overflow"))
    }

    fn signed(&mut self, bits: u32) -> Result<i128> {
        let n = self.unsigned(bits)?;
        Ok(((n >> 1) as i128) ^ -((n & 1) as i128))
    }

    fn length(&mut self) -> Result<usize> {
        let len = self.unsigned(64)?;
        // Every element of a variable-length wire sequence consumes at
        // least one byte. Never advertise an unbacked allocation hint.
        if len > self.bytes.len() as u128 {
            return Err(invalid("packed length exceeds record"));
        }
        Ok(len as usize)
    }

    fn tag(&mut self) -> Result<bool> {
        match self.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(invalid("invalid packed tag")),
        }
    }
}

macro_rules! number {
    ($method:ident,$visit:ident,$read:ident,$ty:ty) => {
        fn $method<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
            v.$visit(self.$read(<$ty>::BITS)? as $ty)
        }
    };
}

impl<'de> Deserializer<'de> for &mut Input<'de, '_> {
    type Error = Error;

    fn is_human_readable(&self) -> bool {
        false
    }

    fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value> {
        Err(invalid("unsupported packed record"))
    }

    serde::forward_to_deserialize_any! {identifier ignored_any}

    fn deserialize_map<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        let left = self.length()?;
        let mut entries = Items { input: self, left };
        let value = v.visit_map(&mut entries)?;
        if entries.left != 0 {
            return Err(invalid("incomplete map"));
        }
        Ok(value)
    }

    number!(deserialize_u16, visit_u16, unsigned, u16);
    number!(deserialize_u32, visit_u32, unsigned, u32);
    number!(deserialize_u64, visit_u64, unsigned, u64);
    number!(deserialize_u128, visit_u128, unsigned, u128);
    number!(deserialize_i16, visit_i16, signed, i16);
    number!(deserialize_i32, visit_i32, signed, i32);
    number!(deserialize_i64, visit_i64, signed, i64);
    number!(deserialize_i128, visit_i128, signed, i128);

    fn deserialize_bool<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        v.visit_bool(self.tag()?)
    }

    fn deserialize_u8<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        v.visit_u8(self.byte()?)
    }

    fn deserialize_i8<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        v.visit_i8(self.byte()? as i8)
    }

    fn deserialize_f32<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        v.visit_f32(f32::from_le_bytes(self.take_bytes(4)?.try_into().unwrap()))
    }

    fn deserialize_f64<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        v.visit_f64(f64::from_le_bytes(self.take_bytes(8)?.try_into().unwrap()))
    }

    fn deserialize_char<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        let n = match self.bytes.first().map(|b| b.leading_ones()) {
            Some(0) => 1,
            Some(n @ 2..=4) => n as usize,
            _ => return Err(invalid("invalid character")),
        };
        let s = str::from_utf8(self.take_bytes(n)?).map_err(InvalidUtf8Encoding)?;
        v.visit_char(s.chars().next().unwrap())
    }

    fn deserialize_str<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        let len = self.length()?;
        v.visit_borrowed_str(str::from_utf8(self.take_bytes(len)?).map_err(InvalidUtf8Encoding)?)
    }

    fn deserialize_string<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        self.deserialize_str(v)
    }

    fn deserialize_bytes<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        let len = self.length()?;
        v.visit_borrowed_bytes(self.take_bytes(len)?)
    }

    fn deserialize_byte_buf<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        self.deserialize_bytes(v)
    }

    fn deserialize_option<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        if self.tag()? {
            v.visit_some(self)
        } else {
            v.visit_none()
        }
    }

    fn deserialize_unit<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        v.visit_unit()
    }

    fn deserialize_unit_struct<V: Visitor<'de>>(self, _: &'static str, v: V) -> Result<V::Value> {
        v.visit_unit()
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        v: V,
    ) -> Result<V::Value> {
        v.visit_newtype_struct(self)
    }

    fn deserialize_seq<V: Visitor<'de>>(self, v: V) -> Result<V::Value> {
        let len = self.length()?;
        self.deserialize_tuple(len, v)
    }

    fn deserialize_tuple<V: Visitor<'de>>(self, len: usize, v: V) -> Result<V::Value> {
        let mut seq = Items {
            input: self,
            left: len,
        };
        let value = v.visit_seq(&mut seq)?;
        if seq.left != 0 {
            return Err(invalid("incomplete packed sequence"));
        }
        Ok(value)
    }

    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        len: usize,
        v: V,
    ) -> Result<V::Value> {
        self.deserialize_tuple(len, v)
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        fields: &'static [&'static str],
        v: V,
    ) -> Result<V::Value> {
        self.deserialize_tuple(fields.len(), v)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        v: V,
    ) -> Result<V::Value> {
        v.visit_enum(self)
    }
}

struct Items<'a, 'de, 'c> {
    input: &'a mut Input<'de, 'c>,
    left: usize,
}

impl<'de> SeqAccess<'de> for Items<'_, 'de, '_> {
    type Error = Error;

    fn next_element_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>> {
        if self.left == 0 {
            return Ok(None);
        }
        self.left -= 1;
        seed.deserialize(&mut *self.input).map(Some)
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.left)
    }
}

impl<'de> EnumAccess<'de> for &mut Input<'de, '_> {
    type Error = Error;
    type Variant = Self;

    fn variant_seed<V: DeserializeSeed<'de>>(self, seed: V) -> Result<(V::Value, Self)> {
        let index = self.unsigned(32)? as u32;
        Ok((
            seed.deserialize(U32Deserializer::<Error>::new(index))?,
            self,
        ))
    }
}

impl<'de> VariantAccess<'de> for &mut Input<'de, '_> {
    type Error = Error;

    fn unit_variant(self) -> Result<()> {
        Ok(())
    }

    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value> {
        seed.deserialize(self)
    }

    fn tuple_variant<V: Visitor<'de>>(self, len: usize, v: V) -> Result<V::Value> {
        self.deserialize_tuple(len, v)
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        v: V,
    ) -> Result<V::Value> {
        self.deserialize_tuple(fields.len(), v)
    }
}

impl<'de> MapAccess<'de> for Items<'_, 'de, '_> {
    type Error = Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>> {
        self.next_element_seed(seed)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value> {
        seed.deserialize(&mut *self.input)
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.left)
    }
}
