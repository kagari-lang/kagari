//! Serde visits one checked Compact aggregate at a time.

mod reader;
mod writer;

use std::{error::Error as StdError, fmt, marker::PhantomData};

use kagari_exec::declarations::TypeDef;
use kagari_types::{
    language::binding,
    ty::{Ty, TyKind},
};
use serde::{
    Serialize,
    de::{self, DeserializeOwned},
    ser,
};

use crate::{code::aggregate::FieldTag, vm::Fault};

use super::{
    DtoLayout, DtoMember, DtoValue, at_member,
    element::{Resolve, Types},
    named::{DtoSchema, RegisteredCodec, nominal},
    types::{Codec, Conversion, Decode, Encode, Reference},
};

/// An owned DTO transported through the ordinary Serde visitor protocol. The
/// Rust provider installs its exact script declaration independently of the artifact.
#[derive(Debug, PartialEq, Eq)]
pub struct SerdeDto<S, T>(pub T, PhantomData<fn() -> S>);

impl<S, T> SerdeDto<S, T> {
    pub fn new(value: T) -> Self {
        Self(value, PhantomData)
    }
}

impl<S: DtoSchema, T: 'static> Reference for SerdeDto<S, T> {}

impl<S: DtoSchema, T: 'static> Resolve for SerdeDto<S, T> {
    fn resolve(_: Types<'_>) -> Option<Ty> {
        Some(Self::ty())
    }
}

impl<S: DtoSchema, T: 'static> Codec for SerdeDto<S, T> {
    fn ty() -> Ty {
        nominal(S::declaration())
    }
}

impl<S: DtoSchema, T: Serialize + 'static> Encode for SerdeDto<S, T> {
    fn encode(self, scope: &mut Conversion<'_, '_>, depth: usize) -> Result<DtoValue, Fault> {
        let ty = require_schema::<S>(scope)?;
        self.0
            .serialize(writer::Writer {
                scope,
                expected: &ty,
                depth,
            })
            .map_err(|error| error.0)
    }
}

impl<S: DtoSchema, T: DeserializeOwned + 'static> Decode for SerdeDto<S, T> {
    fn decode(
        value: DtoValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<Self, Fault> {
        let ty = require_schema::<S>(scope)?;
        T::deserialize(reader::Reader {
            scope,
            expected: &ty,
            value,
            depth,
        })
        .map(Self::new)
        .map_err(|error| error.0)
    }
}

impl<T: Serialize + DeserializeOwned> RegisteredCodec<T> for SerdeDto<(), T> {
    fn encode(
        value: T,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
        ty: Ty,
        _: &TypeDef,
    ) -> Result<DtoValue, Fault> {
        value
            .serialize(writer::Writer {
                scope,
                expected: &ty,
                depth,
            })
            .map_err(|error| error.0)
    }

    fn decode(
        value: DtoValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
        ty: Ty,
        _: &TypeDef,
    ) -> Result<T, Fault> {
        T::deserialize(reader::Reader {
            scope,
            expected: &ty,
            value,
            depth,
        })
        .map_err(|error| error.0)
    }
}

fn require_schema<S: DtoSchema>(scope: &Conversion<'_, '_>) -> Result<Ty, Fault> {
    let id = S::declaration();
    scope
        .descriptors
        .dto_schemas
        .definition::<S>(&id)
        .ok_or(Fault::InvalidAggregateLayout)?;
    Ok(nominal(id))
}

#[derive(Debug)]
struct Error(Fault);

impl Error {
    fn at(self, member: DtoMember) -> Self {
        Self(at_member(self.0, member))
    }
}

impl From<Fault> for Error {
    fn from(error: Fault) -> Self {
        Self(error)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl StdError for Error {}

impl ser::Error for Error {
    fn custom<T: fmt::Display>(message: T) -> Self {
        Self(Fault::DtoConversion(message.to_string()))
    }
}

impl de::Error for Error {
    fn custom<T: fmt::Display>(message: T) -> Self {
        Self(Fault::DtoConversion(message.to_string()))
    }
}

fn unsupported(model: &str) -> Error {
    Error(Fault::DtoConversion(format!(
        "unsupported representation or shape: {model}"
    )))
}

struct Shape {
    tag: FieldTag,
    names: Vec<String>,
    fields: Vec<Ty>,
    variant: Option<String>,
}

impl Shape {
    fn tuple(expected: &Ty, count: usize) -> Result<Self, Error> {
        let TyKind::Tuple(fields) = expected.kind() else {
            return Err(unsupported("tuple"));
        };
        if fields.len() != count {
            return Err(unsupported("tuple arity"));
        }
        Ok(Self {
            tag: FieldTag::Tuple,
            fields: fields.clone(),
            names: Vec::new(),
            variant: None,
        })
    }

    fn structure(scope: &Conversion<'_, '_>, expected: &Ty) -> Result<Self, Error> {
        let TyKind::Struct(nominal) = expected.kind() else {
            return Err(unsupported("struct"));
        };
        let definition = scope
            .descriptors
            .dto_schemas
            .for_declaration(&nominal.declaration)
            .filter(|_| nominal.arguments.is_empty() && nominal.associated_types.is_empty())
            .ok_or_else(|| unsupported("unregistered nested struct"))?;
        Ok(Self {
            tag: FieldTag::Struct,
            names: definition
                .fields
                .iter()
                .map(|field| field.name.clone())
                .collect(),
            fields: definition
                .fields
                .iter()
                .map(|field| field.ty.clone())
                .collect(),
            variant: None,
        })
    }

    fn enumeration(
        scope: &Conversion<'_, '_>,
        expected: &Ty,
        select: impl Fn(usize, &str) -> bool,
    ) -> Result<Self, Error> {
        let TyKind::Enum(nominal) = expected.kind() else {
            return Err(unsupported("enum"));
        };
        let result = binding::result_declaration();
        let option = binding::option_declaration();
        if nominal.declaration == option {
            scope.option_tags(expected)?;
        } else if nominal.declaration != result {
            let definition = scope
                .descriptors
                .dto_schemas
                .for_declaration(&nominal.declaration)
                .filter(|_| nominal.arguments.is_empty() && nominal.associated_types.is_empty())
                .ok_or_else(|| unsupported("unregistered nested enum"))?;
            for (index, variant) in definition.variants.iter().enumerate() {
                if select(index, &variant.name) {
                    return Self::variant(
                        index,
                        &variant.name,
                        &variant.payload,
                        variant.shape.labels(),
                    );
                }
            }
            return Err(unsupported("enum variant"));
        }
        let variants = scope
            .descriptors
            .aggregates
            .variants(expected)
            .map_err(|_| unsupported("Core enum layout"))?;
        for (index, variant) in variants.iter().enumerate() {
            let name = variant
                .declaration
                .name()
                .ok_or_else(|| unsupported("Core enum variant"))?;
            if select(index, name) {
                return Self::variant(index, name, &variant.payload, variant.shape.labels());
            }
        }
        Err(unsupported("enum variant"))
    }

    fn variant(
        index: usize,
        name: &str,
        fields: &[Ty],
        labels: Option<&[String]>,
    ) -> Result<Self, Error> {
        if labels.is_some() {
            return Err(unsupported("named variant payload"));
        }
        let index = u16::try_from(index).map_err(|_| unsupported("variant index"))?;
        Ok(Self {
            tag: FieldTag::Enum(index),
            fields: fields.to_vec(),
            names: Vec::new(),
            variant: Some(name.to_owned()),
        })
    }

    fn layout(&self, ty: &Ty, scope: &Conversion<'_, '_>) -> Result<DtoLayout, Error> {
        Ok(DtoLayout::new(
            ty.clone(),
            self.tag,
            self.fields.iter().cloned(),
            &scope.descriptors.storage_layouts,
            scope.execution.cancel,
        )?)
    }
}

fn check_option(ty: &Ty) -> Result<(), Error> {
    if matches!(ty.kind(), TyKind::Enum(nominal) if nominal.declaration == binding::option_declaration())
    {
        Ok(())
    } else {
        Err(unsupported("Option"))
    }
}
