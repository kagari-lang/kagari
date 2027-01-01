//! Serialize one immediate field set into a rooted Compact value.

use std::fmt::{self, Display, Write};

use kagari_types::ty::Ty;
use serde::{
    Serialize,
    ser::{Impossible, SerializeStruct, SerializeTuple, SerializeTupleVariant, Serializer},
};

use crate::vm::Fault;

use super::{Error, Shape, check_option, unsupported};
use crate::vm::conversion::{
    ConversionMember, ConversionValue,
    types::{Codec, Conversion, Encode},
};

pub(super) struct Writer<'a, 'scope, 'vm> {
    pub(super) scope: &'a mut Conversion<'scope, 'vm>,
    pub(super) expected: &'a Ty,
    pub(super) depth: usize,
}

impl<'a, 'scope, 'vm> Writer<'a, 'scope, 'vm> {
    fn scalar<T: Codec + Encode>(self, value: T) -> Result<ConversionValue, Error> {
        if self.expected != &T::ty() {
            return Err(unsupported("scalar type"));
        }
        Ok(value.encode(self.scope, self.depth)?)
    }

    fn string(&mut self) -> Result<(), Error> {
        if self.expected != &String::ty() {
            return Err(unsupported("String type"));
        }
        Ok(self.scope.node(self.depth)?)
    }

    fn pack(self, shape: Shape, len: usize) -> Result<Compound<'a, 'scope, 'vm>, Error> {
        if len != shape.fields.len() {
            return Err(unsupported("compound arity"));
        }
        self.compound(shape, len)
    }

    fn compound(self, shape: Shape, announced: usize) -> Result<Compound<'a, 'scope, 'vm>, Error> {
        let len = shape.fields.len();
        self.scope.node(self.depth)?;
        let mut values = Vec::new();
        values
            .try_reserve_exact(len)
            .map_err(|_| Fault::AllocationFailure)?;
        values.resize_with(len, || None);
        Ok(Compound {
            writer: self,
            shape,
            values,
            next: 0,
            remaining: announced,
        })
    }

    fn variant(self, variant: &str, len: usize) -> Result<Compound<'a, 'scope, 'vm>, Error> {
        let shape = Shape::enumeration(self.scope, self.expected, |_, name| name == variant)?;
        self.pack(shape, len)
    }
}

macro_rules! scalars {
    ($($method:ident: $ty:ty),+ $(,)?) => {$(
        fn $method(self, value: $ty) -> Result<ConversionValue, Error> {
            self.scalar(value)
        }
    )+};
}

impl<'a, 'scope, 'vm> Serializer for Writer<'a, 'scope, 'vm> {
    type Ok = ConversionValue;
    type Error = Error;
    type SerializeSeq = Impossible<ConversionValue, Error>;
    type SerializeTuple = Compound<'a, 'scope, 'vm>;
    type SerializeTupleStruct = Impossible<ConversionValue, Error>;
    type SerializeTupleVariant = Compound<'a, 'scope, 'vm>;
    type SerializeMap = Impossible<ConversionValue, Error>;
    type SerializeStruct = Compound<'a, 'scope, 'vm>;
    type SerializeStructVariant = Impossible<ConversionValue, Error>;

    scalars!(
        serialize_bool: bool, serialize_i8: i8, serialize_i16: i16,
        serialize_i32: i32, serialize_i64: i64, serialize_u8: u8, serialize_u16: u16,
        serialize_u32: u32, serialize_u64: u64, serialize_f32: f32, serialize_f64: f64,
        serialize_char: char,
    );

    fn serialize_i128(self, _: i128) -> Result<ConversionValue, Error> {
        Err(unsupported("i128"))
    }

    fn serialize_u128(self, _: u128) -> Result<ConversionValue, Error> {
        Err(unsupported("u128"))
    }

    fn serialize_str(mut self, text: &str) -> Result<ConversionValue, Error> {
        self.string()?;
        self.scope.string_bytes(text.len())?;
        Ok(self.scope.make_string(text)?)
    }

    fn collect_str<T: Display + ?Sized>(mut self, value: &T) -> Result<ConversionValue, Error> {
        self.string()?;
        let mut writer = TextWriter {
            writer: &mut self,
            text: String::new(),
            error: None,
        };
        let result = write!(&mut writer, "{value}");
        if let Some(error) = writer.error {
            return Err(error);
        }
        result.map_err(|_| unsupported("String formatting"))?;
        Ok(writer.writer.scope.make_string(&writer.text)?)
    }

    fn serialize_bytes(self, _: &[u8]) -> Result<ConversionValue, Error> {
        Err(unsupported("byte encoding"))
    }

    fn serialize_none(self) -> Result<ConversionValue, Error> {
        check_option(self.expected)?;
        self.variant("None", 0)?.finish()
    }

    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<ConversionValue, Error> {
        check_option(self.expected)?;
        self.serialize_newtype_variant("", 0, "Some", value)
    }

    fn serialize_unit(self) -> Result<ConversionValue, Error> {
        self.scalar(())
    }

    fn serialize_unit_struct(self, _: &'static str) -> Result<ConversionValue, Error> {
        Err(unsupported("unit struct"))
    }

    fn serialize_unit_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
    ) -> Result<ConversionValue, Error> {
        self.variant(variant, 0)?.finish()
    }

    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: &T,
    ) -> Result<ConversionValue, Error> {
        Err(unsupported("newtype struct"))
    }

    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<ConversionValue, Error> {
        let mut output = self.variant(variant, 1)?;
        output.push(value)?;
        output.finish()
    }

    fn serialize_seq(self, _: Option<usize>) -> Result<Self::SerializeSeq, Error> {
        Err(unsupported("sequence"))
    }

    fn serialize_tuple(self, len: usize) -> Result<Self::SerializeTuple, Error> {
        let shape = Shape::tuple(self.expected, len)?;
        self.pack(shape, len)
    }

    fn serialize_tuple_struct(
        self,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeTupleStruct, Error> {
        Err(unsupported("tuple struct"))
    }

    fn serialize_tuple_variant(
        self,
        _: &'static str,
        _: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Self::SerializeTupleVariant, Error> {
        self.variant(variant, len)
    }

    fn serialize_map(self, _: Option<usize>) -> Result<Self::SerializeMap, Error> {
        Err(unsupported("map"))
    }

    fn serialize_struct(self, _: &'static str, len: usize) -> Result<Self::SerializeStruct, Error> {
        let shape = Shape::structure(self.scope, self.expected)?;
        self.compound(shape, len)
    }

    fn serialize_struct_variant(
        self,
        _: &'static str,
        _: u32,
        _: &'static str,
        _: usize,
    ) -> Result<Self::SerializeStructVariant, Error> {
        Err(unsupported("record variant"))
    }
}

pub(super) struct Compound<'a, 'scope, 'vm> {
    writer: Writer<'a, 'scope, 'vm>,
    shape: Shape,
    values: Vec<Option<ConversionValue>>,
    next: usize,
    remaining: usize,
}

impl Compound<'_, '_, '_> {
    fn write<T: Serialize + ?Sized>(&mut self, index: usize, value: &T) -> Result<(), Error> {
        let expected = self
            .shape
            .fields
            .get(index)
            .ok_or_else(|| unsupported("extra field"))?;
        if self.values[index].is_some() {
            return Err(unsupported("duplicate field"));
        }
        if self.remaining == 0 {
            return Err(unsupported("extra field"));
        }
        let writer = &mut self.writer;
        let converted = value.serialize(Writer {
            scope: writer.scope,
            expected,
            depth: writer.depth + 1,
        })?;
        self.values[index] = Some(converted);
        self.remaining -= 1;
        Ok(())
    }

    fn push<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Error> {
        self.write(self.next, value)
            .map_err(|error| error.at(ConversionMember::Element(self.next)))?;
        self.next += 1;
        Ok(())
    }

    fn finish(self) -> Result<ConversionValue, Error> {
        if self.remaining != 0 {
            return Err(unsupported("missing fields"));
        }
        let values = self
            .values
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| unsupported("missing fields"))?;
        let layout = self.shape.layout(self.writer.expected, self.writer.scope)?;
        Ok(self.writer.scope.construct(&layout, &values)?)
    }
}

impl SerializeStruct for Compound<'_, '_, '_> {
    type Ok = ConversionValue;
    type Error = Error;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        name: &'static str,
        value: &T,
    ) -> Result<(), Error> {
        let index = self
            .shape
            .names
            .iter()
            .position(|field| field == name)
            .ok_or_else(|| unsupported("unknown struct field"))?;
        self.write(index, value)
            .map_err(|error| error.at(ConversionMember::Field(name.into())))
    }

    fn end(self) -> Result<ConversionValue, Error> {
        self.finish()
    }
}

macro_rules! pack {
    ($trait:ident, $method:ident) => {
        impl $trait for Compound<'_, '_, '_> {
            type Ok = ConversionValue;
            type Error = Error;

            fn $method<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), Error> {
                self.push(value)
            }

            fn end(self) -> Result<ConversionValue, Error> {
                self.finish()
            }
        }
    };
}

pack!(SerializeTuple, serialize_element);
pack!(SerializeTupleVariant, serialize_field);

struct TextWriter<'a, 'writer, 'scope, 'vm> {
    writer: &'a mut Writer<'writer, 'scope, 'vm>,
    text: String,
    error: Option<Error>,
}

impl Write for TextWriter<'_, '_, '_, '_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        if self.error.is_some() {
            return Err(fmt::Error);
        }
        if let Err(error) = self.writer.scope.string_bytes(text.len()) {
            self.error = Some(error.into());
            return Err(fmt::Error);
        }
        if self.text.try_reserve(text.len()).is_err() {
            self.error = Some(Fault::AllocationFailure.into());
            return Err(fmt::Error);
        }
        self.text.push_str(text);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
