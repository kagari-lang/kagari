//! One serializer for canonical fixed-width fingerprint data and compact
//! transport fields. Word streams, digests and block framing use raw bytes.

use super::Output;
use bincode::{Error, Result};
use serde::{
    Serialize, Serializer,
    ser::{self, Error as SerError},
};
use std::io::Write;

impl Output<'_> {
    pub(super) fn unsigned(&mut self, mut value: u128) -> Result<()> {
        let mut buf = [0; 19];
        let mut n = 0;
        while value >= 128 {
            buf[n] = value as u8 | 128;
            value >>= 7;
            n += 1;
        }
        buf[n] = value as u8;
        self.write_all(&buf[..=n])?;
        Ok(())
    }
}

macro_rules! integer {
    ($method:ident, $ty:ty, $v:ident, $compact:expr) => {
        fn $method(self, $v: $ty) -> Result<()> {
            if self.is_packed() {
                self.unsigned($compact as u128)
            } else {
                self.write_all(&$v.to_le_bytes())?;
                Ok(())
            }
        }
    };
}

impl Serializer for &mut Output<'_> {
    type Ok = ();
    type Error = Error;
    type SerializeSeq = Self;
    type SerializeTuple = Self;
    type SerializeTupleStruct = Self;
    type SerializeTupleVariant = Self;
    type SerializeMap = Self;
    type SerializeStruct = Self;
    type SerializeStructVariant = Self;

    fn is_human_readable(&self) -> bool {
        false
    }

    fn serialize_bool(self, value: bool) -> Result<()> {
        self.serialize_u8(value.into())
    }

    fn serialize_u8(self, value: u8) -> Result<()> {
        self.write_all(&[value])?;
        Ok(())
    }

    fn serialize_i8(self, value: i8) -> Result<()> {
        self.serialize_u8(value as u8)
    }

    integer!(serialize_u16, u16, v, v);
    integer!(serialize_u32, u32, v, v);
    integer!(serialize_u64, u64, v, v);
    integer!(serialize_u128, u128, v, v);
    integer!(serialize_i16, i16, v, ((v << 1) ^ (v >> 15)) as u16);
    integer!(serialize_i32, i32, v, ((v << 1) ^ (v >> 31)) as u32);
    integer!(serialize_i64, i64, v, ((v << 1) ^ (v >> 63)) as u64);
    integer!(serialize_i128, i128, v, ((v << 1) ^ (v >> 127)) as u128);

    fn serialize_f32(self, value: f32) -> Result<()> {
        self.write_all(&value.to_le_bytes())?;
        Ok(())
    }

    fn serialize_f64(self, value: f64) -> Result<()> {
        self.write_all(&value.to_le_bytes())?;
        Ok(())
    }

    fn serialize_char(self, value: char) -> Result<()> {
        self.write_all(value.encode_utf8(&mut [0; 4]).as_bytes())?;
        Ok(())
    }

    fn serialize_bytes(self, value: &[u8]) -> Result<()> {
        self.serialize_u64(value.len() as u64)?;
        self.write_all(value)?;
        Ok(())
    }

    fn serialize_str(self, value: &str) -> Result<()> {
        self.serialize_bytes(value.as_bytes())
    }

    fn serialize_none(self) -> Result<()> {
        self.serialize_u8(0)
    }

    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<()> {
        self.serialize_u8(1)?;
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<()> {
        Ok(())
    }

    fn serialize_unit_struct(self, _: &'static str) -> Result<()> {
        Ok(())
    }

    fn serialize_unit_variant(self, _: &'static str, index: u32, _: &'static str) -> Result<()> {
        self.serialize_u32(index)
    }

    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _: &'static str,
        value: &T,
    ) -> Result<()> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _: &'static str,
        index: u32,
        _: &'static str,
        value: &T,
    ) -> Result<()> {
        self.serialize_u32(index)?;
        value.serialize(self)
    }

    fn serialize_seq(self, len: Option<usize>) -> Result<Self> {
        self.serialize_u64(
            len.ok_or_else(|| <Error as SerError>::custom("missing record count"))? as u64,
        )?;
        Ok(self)
    }

    fn serialize_tuple(self, _: usize) -> Result<Self> {
        Ok(self)
    }

    fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<Self> {
        Ok(self)
    }

    fn serialize_tuple_variant(
        self,
        _: &'static str,
        index: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self> {
        self.serialize_u32(index)?;
        Ok(self)
    }

    fn serialize_map(self, len: Option<usize>) -> Result<Self::SerializeMap> {
        self.serialize_seq(len)
    }

    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Self> {
        Ok(self)
    }

    fn serialize_struct_variant(
        self,
        _: &'static str,
        index: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self> {
        self.serialize_u32(index)?;
        Ok(self)
    }
}

macro_rules! sequence {
    ($kind:ident, $method:ident $(, $name:ident)?) => {
        impl ser::$kind for &mut Output<'_> {
            type Ok = ();
            type Error = Error;

            fn $method<T: ?Sized + Serialize>(&mut self, $($name: &'static str,)? value: &T) -> Result<()> {
                value.serialize(&mut **self)
            }

            fn end(self) -> Result<()> { Ok(()) }
        }
    };
}

sequence!(SerializeSeq, serialize_element);
sequence!(SerializeTuple, serialize_element);
sequence!(SerializeTupleStruct, serialize_field);
sequence!(SerializeTupleVariant, serialize_field);
sequence!(SerializeStruct, serialize_field, _name);
sequence!(SerializeStructVariant, serialize_field, _name);

impl ser::SerializeMap for &mut Output<'_> {
    type Ok = ();
    type Error = Error;

    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<()> {
        key.serialize(&mut **self)
    }

    fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        value.serialize(&mut **self)
    }

    fn end(self) -> Result<()> {
        Ok(())
    }
}
