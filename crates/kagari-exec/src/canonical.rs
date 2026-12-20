//! Write-only grammar for ordered identity and comparison keys.
//!
//! Product fields are concatenated in declaration order. Sum tags are u32,
//! option tags and booleans u8, lengths u64, all little endian. Strings use
//! UTF-8 byte lengths. A caller must supply a stable order and a known length
//! for sequences and maps. Storage codecs must never select these bytes.

use crate::record_io::Buffer;
use serde::{
    Serialize, Serializer,
    ser::{
        Error as SerError, SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant,
        SerializeTuple, SerializeTupleStruct, SerializeTupleVariant,
    },
};
use std::{
    error::Error as StdError,
    fmt::{self, Display},
    io::{self, Error as IoError, ErrorKind, Write},
    result,
};

/// Stream a projection into a digest or a bounded output.
pub fn write(out: &mut impl Write, value: &(impl Serialize + ?Sized)) -> io::Result<()> {
    value.serialize(&mut Key(out)).map_err(|e| e.0)
}

/// Materialize only when the caller compares or embeds the key itself.
pub fn bytes(value: &(impl Serialize + ?Sized)) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    write(&mut Buffer::new(&mut out, usize::MAX), value)?;
    Ok(out)
}

struct Key<'a, W>(&'a mut W);

#[derive(Debug)]
struct Error(io::Error);

impl Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl StdError for Error {}

impl SerError for Error {
    fn custom<T: Display>(msg: T) -> Self {
        Self(IoError::new(ErrorKind::InvalidData, msg.to_string()))
    }
}

type Result<T> = result::Result<T, Error>;

macro_rules! scalars {
    ($($method:ident: $ty:ty),*) => {$(
        fn $method(self, value: $ty) -> Result<()> {
            self.0.write_all(&value.to_le_bytes()).map_err(Error)
        }
    )*};
}

impl<W: Write> Serializer for &mut Key<'_, W> {
    type Ok = ();
    type Error = Error;
    type SerializeSeq = Self;
    type SerializeTuple = Self;
    type SerializeTupleStruct = Self;
    type SerializeTupleVariant = Self;
    type SerializeMap = Self;
    type SerializeStruct = Self;
    type SerializeStructVariant = Self;

    scalars!(serialize_u8:u8, serialize_u16:u16, serialize_u32:u32, serialize_u64:u64, serialize_u128:u128,
        serialize_i8:i8, serialize_i16:i16, serialize_i32:i32, serialize_i64:i64, serialize_i128:i128,
        serialize_f32:f32, serialize_f64:f64);

    fn is_human_readable(&self) -> bool {
        false
    }

    fn serialize_bool(self, v: bool) -> Result<()> {
        self.serialize_u8(v.into())
    }

    fn serialize_char(self, v: char) -> Result<()> {
        self.0
            .write_all(v.encode_utf8(&mut [0; 4]).as_bytes())
            .map_err(Error)
    }

    fn serialize_str(self, v: &str) -> Result<()> {
        self.serialize_bytes(v.as_bytes())
    }

    fn serialize_bytes(self, v: &[u8]) -> Result<()> {
        self.serialize_u64(v.len() as u64)?;
        self.0.write_all(v).map_err(Error)
    }

    fn serialize_none(self) -> Result<()> {
        self.serialize_u8(0)
    }

    fn serialize_some<T: Serialize + ?Sized>(self, v: &T) -> Result<()> {
        self.serialize_u8(1)?;
        v.serialize(self)
    }

    fn serialize_unit(self) -> Result<()> {
        Ok(())
    }

    fn serialize_unit_struct(self, _: &'static str) -> Result<()> {
        Ok(())
    }

    fn serialize_unit_variant(self, _: &'static str, tag: u32, _: &'static str) -> Result<()> {
        self.serialize_u32(tag)
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        value: &T,
    ) -> Result<()> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        tag: u32,
        _: &'static str,
        value: &T,
    ) -> Result<()> {
        self.serialize_u32(tag)?;
        value.serialize(self)
    }

    fn serialize_seq(self, len: Option<usize>) -> Result<Self> {
        let n = len.ok_or_else(|| SerError::custom("key requires a collection length"))?;
        self.serialize_u64(n as u64)?;
        Ok(self)
    }

    fn serialize_map(self, len: Option<usize>) -> Result<Self> {
        self.serialize_seq(len)
    }

    fn serialize_tuple(self, _: usize) -> Result<Self> {
        Ok(self)
    }

    fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<Self> {
        Ok(self)
    }

    fn serialize_struct(self, _: &'static str, _: usize) -> Result<Self> {
        Ok(self)
    }

    fn serialize_tuple_variant(
        self,
        _: &'static str,
        tag: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self> {
        self.serialize_u32(tag)?;
        Ok(self)
    }

    fn serialize_struct_variant(
        self,
        name: &'static str,
        tag: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Self> {
        self.serialize_tuple_variant(name, tag, variant, len)
    }
}

macro_rules! product {
    ($trait:ident, $($method:ident $(: $label:ty)?),+) => {
        impl<W: Write> $trait for &mut Key<'_, W> {
            type Ok = ();
            type Error = Error;

            $(fn $method<T: Serialize + ?Sized>(&mut self, $(_: $label,)? value:&T) -> Result<()> {
                value.serialize(&mut **self)
            })+

            fn end(self) -> Result<()> { Ok(()) }
        }
    };
}

product!(SerializeSeq, serialize_element);
product!(SerializeTuple, serialize_element);
product!(SerializeTupleStruct, serialize_field);
product!(SerializeTupleVariant, serialize_field);
product!(SerializeStruct, serialize_field: &'static str);
product!(SerializeStructVariant, serialize_field: &'static str);
product!(SerializeMap, serialize_key, serialize_value);

#[cfg(test)]
mod tests {
    use super::*;
    use kagari_base::identity::{
        DefinitionKind, ModuleIdentity, definition::DefinitionId, wire::PortableDefinitionTable,
    };
    use std::fmt::Write as _;

    #[test]
    fn portable_key_bytes_have_no_storage_dependency() {
        let value = (
            Some("é"),
            vec![-2i16],
            -0.0f32,
            true,
            result::Result::<u16, u8>::Err(7),
        );
        assert_eq!(
            bytes(&value).unwrap(),
            [
                1, 2, 0, 0, 0, 0, 0, 0, 0, 0xc3, 0xa9, 1, 0, 0, 0, 0, 0, 0, 0, 0xfe, 0xff, 0, 0, 0,
                0x80, 1, 1, 0, 0, 0, 7
            ]
        );
    }

    #[test]
    fn portable_definition_key_preserves_reference_order() {
        // Captured from the pre-FA01 table encoder, before deleting that path.
        const KEY_HEX: &str = concat!(
            "02000000000000001400000000000000736f757263652d66696c653a3664363136393665000000000000",
            "00001600000000000000736f757263652d66696c653a3666373436383635373200000000000000000300",
            "0000000000000500000000000000416c70686104000000000000005a6574610200000000000000687007",
            "000000000000000000000000000000010000000000000000000000010000000000000001000000000000",
            "000300000000000000000000000100000000000000030000000100000000000000010000000000000003",
            "000000010000000100000001000000040000000400000002000000000000000000000001000000",
        );
        let root = DefinitionId::root(ModuleIdentity::single_file("main")).unwrap();
        let other = DefinitionId::root(ModuleIdentity::single_file("other")).unwrap();
        let function = root.child(DefinitionKind::Function, "Zeta", 0).unwrap();
        let earlier = root.child(DefinitionKind::Struct, "Zeta", 0).unwrap();
        let later = root.child(DefinitionKind::Struct, "Zeta", 1).unwrap();
        let sibling = root.child(DefinitionKind::Struct, "Alpha", 0).unwrap();
        let field = later.child(DefinitionKind::Field, "hp", 0).unwrap();
        let independent_field =
            DefinitionId::from_segments(field.module().clone(), field.segments()).unwrap();
        let encoding = PortableDefinitionTable::encode([
            &other,
            &field,
            &earlier,
            &sibling,
            &function,
            &independent_field,
        ])
        .unwrap();
        let bytes = bytes(&encoding.table).unwrap();
        let mut hex = String::new();
        for byte in &bytes {
            write!(hex, "{byte:02x}").unwrap();
        }
        assert_eq!(hex, KEY_HEX);
    }
}
