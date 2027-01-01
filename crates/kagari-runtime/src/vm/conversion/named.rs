//! Typed access to a host-authorized nominal record in one Compact execution.

use std::{fmt, marker::PhantomData};

#[cfg(feature = "serde")]
use kagari_base::identity::DefinitionKind;
use kagari_base::identity::definition::DefinitionId;
use kagari_exec::declarations::{TypeDef, TypeDefKind};
use kagari_types::ty::Ty;

use crate::{
    code::{aggregate::FieldTag, entry::CollectionCodec},
    native::binding::NativeFault,
    vm::Fault,
};

use super::{
    ConversionLayout, ConversionMember, ConversionValue, at_member,
    derive::{RecordDefinition, RecordKind},
    element::{Element, Read, Resolve, Types, Write},
    schema::RecordSchemas,
    types::{Codec, Conversion, Decode, Encode, Reference},
};

/// Select one exact, closed script declaration. Providers authorize its full
/// contract separately with `HostPackage::bind_record`.
pub trait RecordSchema: 'static {
    fn declaration() -> DefinitionId;
}

/// A Rust codec associated with an independently installed script schema.
pub struct NamedRecord<S, T>(pub T, PhantomData<fn() -> S>);

impl<S, T> NamedRecord<S, T> {
    pub fn new(value: T) -> Self {
        Self(value, PhantomData)
    }
}

impl<S, T: Clone> Clone for NamedRecord<S, T> {
    fn clone(&self) -> Self {
        Self::new(self.0.clone())
    }
}

impl<S, T: fmt::Debug> fmt::Debug for NamedRecord<S, T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl<S, T: PartialEq> PartialEq for NamedRecord<S, T> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl<S, T: Eq> Eq for NamedRecord<S, T> {}

/// Convert a Rust record using bounded, typed access to its immediate fields.
/// An owned record cannot be borrowed as a Native payload. A Native receiver
/// must have registered edge-free storage with the exact Native declaration.
///
/// ```compile_fail,E0277
/// use kagari_derive::KagariValue;
/// use kagari_base::cancellation::CancellationToken;
/// use kagari_runtime::compact::{MutableReceiver, NativeFault, NativeLoanFn, SharedReceiver};
///
/// #[derive(KagariValue)]
/// struct Player { hp: i32 }
///
/// struct Inspect;
/// impl NativeLoanFn for Inspect {
///     type Receiver = SharedReceiver<Player>;
///     type Args = ();
///     type Output = i32;
///     fn call(_: &CancellationToken, player: &Player, (): ()) -> Result<i32, NativeFault> {
///         Ok(player.hp)
///     }
/// }
///
/// struct Damage;
/// impl NativeLoanFn for Damage {
///     type Receiver = MutableReceiver<Player>;
///     type Args = ();
///     type Output = ();
///     fn call(_: &CancellationToken, player: &mut Player, (): ()) -> Result<(), NativeFault> {
///         player.hp -= 1;
///         Ok(())
///     }
/// }
/// ```
pub trait Record: Sized + 'static {
    const RECORD_KIND: RecordKind;

    /// Unit and payload enum variants select their authored name. Structs return `None`.
    fn variant(&self) -> Option<&'static str> {
        None
    }

    fn write(self, fields: &mut RecordWriter<'_, '_, '_>) -> Result<(), NativeFault>;

    fn read(fields: &mut RecordReader<'_, '_, '_>) -> Result<Self, NativeFault>;
}

pub struct RecordWriter<'a, 'scope, 'vm> {
    scope: &'a mut Conversion<'scope, 'vm>,
    fields: &'a Members,
    children: Vec<Option<ConversionValue>>,
    depth: usize,
}

#[allow(
    private_bounds,
    reason = "only checked field codecs may cross a record boundary"
)]
impl RecordWriter<'_, '_, '_> {
    /// Write an exact field once in a script struct.
    pub fn field<T: Write>(&mut self, name: &str, value: T) -> Result<(), NativeFault> {
        let index = self.fields.index(name)?;
        self.write(index, value)
            .map_err(|error| at_member(error, ConversionMember::Field(name.into())).into())
    }

    /// Write one field through its registered batch constructor.
    pub fn collection<T: Write>(&mut self, name: &str, value: T) -> Result<(), NativeFault> {
        self.write_collection(name, value)
            .map_err(|error| at_member(error, ConversionMember::Field(name.into())).into())
    }

    fn write_collection<T: Write>(&mut self, name: &str, value: T) -> Result<(), Fault> {
        let (index, adapter) = self.fields.collection::<T>(name, self.scope)?;
        if self.children[index].is_some() {
            return Err(Fault::RecordDuplicateMember);
        }
        self.children[index] = Some(adapter.construct(value, self.scope, self.depth)?);
        Ok(())
    }

    /// Write one exact positional element in an enum payload.
    pub fn element<T: Write>(&mut self, index: usize, value: T) -> Result<(), NativeFault> {
        self.write(index, value)
            .map_err(|error| at_member(error, ConversionMember::Element(index)).into())
    }

    fn write<T: Write>(&mut self, index: usize, value: T) -> Result<(), Fault> {
        let slot = member(
            T::checked(self.scope)?,
            &self.fields.types,
            &mut self.children,
            index,
        )?;
        *slot = Some(value.write(self.scope, self.depth)?);
        Ok(())
    }
}

pub struct RecordReader<'a, 'scope, 'vm> {
    scope: &'a mut Conversion<'scope, 'vm>,
    fields: &'a Members,
    children: Vec<Option<ConversionValue>>,
    depth: usize,
}

#[allow(
    private_bounds,
    reason = "only checked field codecs may cross a record boundary"
)]
impl RecordReader<'_, '_, '_> {
    pub fn variant(&self) -> Option<&str> {
        self.fields.variant.as_deref()
    }

    /// Copy an exact field from the captured script struct.
    pub fn field<T: Read>(&mut self, name: &str) -> Result<T, NativeFault> {
        let index = self.fields.index(name)?;
        self.read(index)
            .map_err(|error| at_member(error, ConversionMember::Field(name.into())).into())
    }

    /// Read one field through its registered batch exporter.
    pub fn collection<T: Read>(&mut self, name: &str) -> Result<T, NativeFault> {
        self.read_collection(name)
            .map_err(|error| at_member(error, ConversionMember::Field(name.into())).into())
    }

    fn read_collection<T: Read>(&mut self, name: &str) -> Result<T, Fault> {
        let (index, adapter) = self.fields.collection::<T>(name, self.scope)?;
        let child = self.children[index]
            .take()
            .ok_or(Fault::RecordDuplicateMember)?;
        adapter.export(child, self.scope, self.depth)
    }

    /// Copy an exact positional element from the captured enum payload.
    pub fn element<T: Read>(&mut self, index: usize) -> Result<T, NativeFault> {
        self.read(index)
            .map_err(|error| at_member(error, ConversionMember::Element(index)).into())
    }

    fn read<T: Read>(&mut self, index: usize) -> Result<T, Fault> {
        if self.fields.types.get(index) != Some(&T::checked(self.scope)?) {
            return Err(Fault::InvalidAggregateLayout);
        }
        let child = self.children[index]
            .take()
            .ok_or(Fault::RecordDuplicateMember)?;
        T::read(child, self.scope, self.depth)
    }
}

fn member<'a>(
    ty: Ty,
    types: &[Ty],
    children: &'a mut [Option<ConversionValue>],
    index: usize,
) -> Result<&'a mut Option<ConversionValue>, Fault> {
    if types.get(index) != Some(&ty) {
        return Err(Fault::InvalidAggregateLayout);
    }
    if children[index].is_some() {
        return Err(Fault::RecordDuplicateMember);
    }
    Ok(&mut children[index])
}

struct Members {
    owner: Ty,
    tag: FieldTag,
    names: Vec<String>,
    types: Vec<Ty>,
    variant: Option<String>,
}

impl Members {
    fn new(owner: Ty, schema: &TypeDef, ordinal: Option<usize>) -> Result<Self, Fault> {
        if let Some(ordinal) = ordinal {
            let variant = schema
                .variants
                .get(ordinal)
                .ok_or(Fault::InvalidAggregateLayout)?;
            if variant.shape.labels().is_some() {
                return Err(Fault::InvalidAggregateLayout);
            }
            Ok(Self {
                owner,
                tag: FieldTag::Enum(
                    u16::try_from(ordinal).map_err(|_| Fault::InvalidAggregateLayout)?,
                ),
                names: Vec::new(),
                types: variant.payload.clone(),
                variant: Some(variant.name.clone()),
            })
        } else if matches!(schema.kind, TypeDefKind::Struct | TypeDefKind::ValueStruct) {
            Ok(Self {
                owner,
                tag: FieldTag::Struct,
                names: schema
                    .fields
                    .iter()
                    .map(|field| field.name.clone())
                    .collect(),
                types: schema.fields.iter().map(|field| field.ty.clone()).collect(),
                variant: None,
            })
        } else {
            Err(Fault::InvalidAggregateLayout)
        }
    }

    fn index(&self, name: &str) -> Result<usize, Fault> {
        self.names
            .iter()
            .position(|field| field == name)
            .ok_or(Fault::InvalidAggregateLayout)
    }

    fn collection<T: Element>(
        &self,
        name: &str,
        scope: &Conversion<'_, '_>,
    ) -> Result<(usize, CollectionCodec), Fault> {
        let index = self.index(name)?;
        let adapter = scope
            .descriptors
            .collections
            .field(&self.owner, name)
            .ok_or(Fault::InvalidAggregateLayout)?;
        if self.types[index] != adapter.collection || T::checked(scope)? != adapter.entries {
            return Err(Fault::InvalidAggregateLayout);
        }
        Ok((index, adapter.clone()))
    }

    fn layout(&self, scope: &Conversion<'_, '_>) -> Result<ConversionLayout, Fault> {
        ConversionLayout::new(
            self.owner.clone(),
            self.tag,
            self.types.iter().cloned(),
            &scope.descriptors.storage_layouts,
            scope.execution.cancel,
        )
    }
}

#[cfg(feature = "serde")]
pub(super) fn nominal(declaration: DefinitionId) -> Ty {
    // Serde is restricted to ordinary structs and enums.
    let kind = if declaration.kind() == Some(DefinitionKind::Enum) {
        RecordKind::Enum
    } else {
        RecordKind::Struct
    };
    kind.ty(declaration)
}

impl<S: RecordSchema, T: Record> Reference for NamedRecord<S, T> {}

impl<S: RecordSchema, T: Record> Resolve for NamedRecord<S, T> {
    fn resolve(_: Types<'_>) -> Option<Ty> {
        Some(Self::ty())
    }
}

impl<S: RecordSchema, T: Record> Codec for NamedRecord<S, T> {
    fn ty() -> Ty {
        T::RECORD_KIND.ty(S::declaration())
    }
}

fn named_schema<S: RecordSchema, T: Record>(
    schemas: &RecordSchemas,
) -> Result<(Ty, &TypeDef), Fault> {
    let id = S::declaration();
    let schema = schemas
        .definition_for_value::<S, T>(&id)
        .ok_or(Fault::InvalidAggregateLayout)?;
    if schema.kind != T::RECORD_KIND.definition() {
        return Err(Fault::InvalidAggregateLayout);
    }
    Ok((T::RECORD_KIND.ty(id), schema))
}

impl<S: RecordSchema, T: Record> Encode for NamedRecord<S, T> {
    fn encode(
        self,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<ConversionValue, Fault> {
        scope.node(depth)?;
        let descriptors = scope.descriptors.clone();
        let (ty, schema) = named_schema::<S, T>(&descriptors.record_schemas)?;
        encode_record(self.0, scope, depth, ty, schema)
    }
}

fn encode_record<T: Record>(
    value: T,
    scope: &mut Conversion<'_, '_>,
    depth: usize,
    ty: Ty,
    schema: &TypeDef,
) -> Result<ConversionValue, Fault> {
    let ordinal = value
        .variant()
        .map(|name| {
            schema
                .variants
                .iter()
                .position(|variant| variant.name == name)
                .ok_or(Fault::InvalidAggregateLayout)
        })
        .transpose()?;
    let fields = Members::new(ty, schema, ordinal)?;
    let layout = fields.layout(scope)?;
    let mut writer = RecordWriter {
        scope,
        fields: &fields,
        children: (0..fields.types.len()).map(|_| None).collect(),
        depth: depth + 1,
    };
    value.write(&mut writer).map_err(NativeFault::into_fault)?;
    let children = writer
        .children
        .into_iter()
        .collect::<Option<Vec<_>>>()
        .ok_or(Fault::RecordMissingMember)?;
    writer.scope.construct(&layout, &children)
}

impl<S: RecordSchema, T: Record> Decode for NamedRecord<S, T> {
    fn decode(
        value: ConversionValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<Self, Fault> {
        scope.node(depth)?;
        let descriptors = scope.descriptors.clone();
        let (ty, schema) = named_schema::<S, T>(&descriptors.record_schemas)?;
        decode_record(value, scope, depth, ty, schema).map(Self::new)
    }
}

fn decode_record<T: Record>(
    value: ConversionValue,
    scope: &mut Conversion<'_, '_>,
    depth: usize,
    ty: Ty,
    schema: &TypeDef,
) -> Result<T, Fault> {
    let root = value.root()?;
    let ordinal = (schema.kind == TypeDefKind::Enum)
        .then(|| scope.enum_tag(root, &ty).map(usize::from))
        .transpose()?;
    let fields = Members::new(ty, schema, ordinal)?;
    let layout = fields.layout(scope)?;
    let children = scope
        .snapshot(&layout, value)?
        .into_iter()
        .map(Some)
        .collect();
    let mut reader = RecordReader {
        scope,
        fields: &fields,
        children,
        depth: depth + 1,
    };
    let result = T::read(&mut reader).map_err(NativeFault::into_fault)?;
    if reader.children.iter().any(Option::is_some) {
        return Err(Fault::RecordMissingMember);
    }
    Ok(result)
}

/// The derive selects the checked codec. Authority still comes from this
/// publication's independent Rust-type registration, never the Rust shape alone.
pub(crate) trait RegisteredCodec<T> {
    fn encode(
        value: T,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
        ty: Ty,
        schema: &TypeDef,
    ) -> Result<ConversionValue, Fault>;

    fn decode(
        value: ConversionValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
        ty: Ty,
        schema: &TypeDef,
    ) -> Result<T, Fault>;
}

impl<T: Record> RegisteredCodec<T> for T {
    fn encode(
        value: T,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
        ty: Ty,
        schema: &TypeDef,
    ) -> Result<ConversionValue, Fault> {
        scope.node(depth)?;
        encode_record(value, scope, depth, ty, schema)
    }

    fn decode(
        value: ConversionValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
        ty: Ty,
        schema: &TypeDef,
    ) -> Result<T, Fault> {
        scope.node(depth)?;
        decode_record(value, scope, depth, ty, schema)
    }
}

pub(crate) fn encode_registered<T: RecordDefinition>(
    value: T,
    scope: &mut Conversion<'_, '_>,
    depth: usize,
) -> Result<ConversionValue, Fault>
where
    T::Codec: RegisteredCodec<T>,
{
    let descriptors = scope.descriptors.clone();
    let (ty, schema) = registered::<T>(&descriptors.record_schemas)?;
    <T::Codec as RegisteredCodec<T>>::encode(value, scope, depth, ty, schema)
}

pub(crate) fn decode_registered<T: RecordDefinition>(
    value: ConversionValue,
    scope: &mut Conversion<'_, '_>,
    depth: usize,
) -> Result<T, Fault>
where
    T::Codec: RegisteredCodec<T>,
{
    let descriptors = scope.descriptors.clone();
    let (ty, schema) = registered::<T>(&descriptors.record_schemas)?;
    <T::Codec as RegisteredCodec<T>>::decode(value, scope, depth, ty, schema)
}

fn registered<T: RecordDefinition>(schemas: &RecordSchemas) -> Result<(Ty, &TypeDef), Fault> {
    let id = schemas.target::<T>().ok_or(Fault::InvalidAggregateLayout)?;
    let schema = schemas
        .for_declaration(id)
        .ok_or(Fault::InvalidAggregateLayout)?;
    Ok((T::KIND.ty(id.clone()), schema))
}
