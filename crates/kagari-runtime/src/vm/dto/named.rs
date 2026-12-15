//! Typed access to a host-authorized nominal DTO in one Compact execution.

use std::{fmt, marker::PhantomData};

use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_exec::declarations::{TypeDef, TypeDefKind};
use kagari_types::ty::{NominalTy, Ty};

use crate::{
    api::value::NativeRoot,
    code::aggregate::FieldTag,
    native::{
        binding::NativeFault,
        managed::{ModuleRelative, NativeIdentity},
        payload::NativeData,
    },
    vm::Fault,
};

use super::{
    DtoLayout, DtoMember, DtoValue, at_member,
    derive::DtoDefinition,
    schema::DtoSchemas,
    types::{Codec, Conversion, Decode, DtoDecode, DtoEncode, DtoType, Encode, Reference},
};

/// Select one exact, closed script declaration. Providers authorize its full
/// contract separately with `HostPackage::bind_dto`.
pub trait DtoSchema: 'static {
    fn declaration() -> DefinitionId;
}

/// A Rust codec associated with an independently installed script schema.
pub struct NamedDto<S, T>(pub T, PhantomData<fn() -> S>);

impl<S, T> NamedDto<S, T> {
    pub fn new(value: T) -> Self {
        Self(value, PhantomData)
    }
}

impl<S, T: Clone> Clone for NamedDto<S, T> {
    fn clone(&self) -> Self {
        Self::new(self.0.clone())
    }
}

impl<S, T: fmt::Debug> fmt::Debug for NamedDto<S, T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl<S, T: PartialEq> PartialEq for NamedDto<S, T> {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl<S, T: Eq> Eq for NamedDto<S, T> {}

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
pub trait DtoRecord: Sized + 'static {
    /// Unit and payload enum variants select their authored name. Structs return `None`.
    fn variant(&self) -> Option<&'static str> {
        None
    }

    fn write(self, fields: &mut DtoWriter<'_, '_, '_>) -> Result<(), NativeFault>;

    fn read(fields: &mut DtoReader<'_, '_, '_>) -> Result<Self, NativeFault>;
}

// The marker distinguishes built-in structural carriers from independently
// registered records. Callers cannot implement either conversion mechanism.
trait Field<K> {
    fn field_type(scope: &Conversion<'_, '_>) -> Result<Ty, Fault>;
}

trait WriteField<K>: Field<K> {
    fn write_field(self, scope: &mut Conversion<'_, '_>, depth: usize) -> Result<DtoValue, Fault>;
}

trait ReadField<K>: Field<K> + Sized {
    fn read_field(
        value: DtoValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<Self, Fault>;
}

impl<T: DtoType> Field<()> for T {
    fn field_type(_: &Conversion<'_, '_>) -> Result<Ty, Fault> {
        Ok(<T as Codec>::ty())
    }
}

impl<T: DtoEncode> WriteField<()> for T {
    fn write_field(self, scope: &mut Conversion<'_, '_>, depth: usize) -> Result<DtoValue, Fault> {
        self.encode(scope, depth)
    }
}

impl<T: DtoDecode> ReadField<()> for T {
    fn read_field(
        value: DtoValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<Self, Fault> {
        T::decode(value, scope, depth)
    }
}

// A module-relative root has no context-free Codec type. Select its
// declaration from the active image, keeping the ordinary root checks.
impl<T: NativeData + NativeIdentity<Origin = ModuleRelative>> Field<ModuleRelative>
    for NativeRoot<T>
{
    fn field_type(scope: &Conversion<'_, '_>) -> Result<Ty, Fault> {
        scope
            .execution
            .image
            .native_storage()
            .payload_type::<T>()
            .ok_or(Fault::InvalidAggregateLayout)
    }
}

impl<T: NativeData + NativeIdentity<Origin = ModuleRelative>> WriteField<ModuleRelative>
    for NativeRoot<T>
{
    fn write_field(self, scope: &mut Conversion<'_, '_>, depth: usize) -> Result<DtoValue, Fault> {
        self.encode_payload(scope, depth)
    }
}

impl<T: NativeData + NativeIdentity<Origin = ModuleRelative>> ReadField<ModuleRelative>
    for NativeRoot<T>
{
    fn read_field(
        value: DtoValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<Self, Fault> {
        Self::decode_payload(value, scope, depth)
    }
}

impl<T: DtoDefinition> Field<((),)> for T {
    fn field_type(scope: &Conversion<'_, '_>) -> Result<Ty, Fault> {
        registered::<T>(&scope.lease.dto_schemas).map(|(ty, _)| ty)
    }
}

impl<T: DtoDefinition> WriteField<((),)> for T
where
    T::Codec: RegisteredCodec<T>,
{
    fn write_field(self, scope: &mut Conversion<'_, '_>, depth: usize) -> Result<DtoValue, Fault> {
        encode_registered(self, scope, depth)
    }
}

impl<T: DtoDefinition> ReadField<((),)> for T
where
    T::Codec: RegisteredCodec<T>,
{
    fn read_field(
        value: DtoValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<Self, Fault> {
        decode_registered(value, scope, depth)
    }
}

pub struct DtoWriter<'a, 'scope, 'vm> {
    scope: &'a mut Conversion<'scope, 'vm>,
    fields: &'a Members,
    children: Vec<Option<DtoValue>>,
    depth: usize,
}

#[allow(
    private_bounds,
    reason = "only checked field codecs may cross a DTO boundary"
)]
impl DtoWriter<'_, '_, '_> {
    /// Write an exact field once in a script struct.
    pub fn field<T: WriteField<K>, K>(&mut self, name: &str, value: T) -> Result<(), NativeFault> {
        let index = self.fields.index(name)?;
        self.write(index, value)
            .map_err(|error| at_member(error, DtoMember::Field(name.into())).into())
    }

    /// Write one exact positional element in an enum payload.
    pub fn element<T: WriteField<K>, K>(
        &mut self,
        index: usize,
        value: T,
    ) -> Result<(), NativeFault> {
        self.write(index, value)
            .map_err(|error| at_member(error, DtoMember::Element(index)).into())
    }

    fn write<T: WriteField<K>, K>(&mut self, index: usize, value: T) -> Result<(), Fault> {
        let slot = member(
            T::field_type(self.scope)?,
            &self.fields.types,
            &mut self.children,
            index,
        )?;
        *slot = Some(value.write_field(self.scope, self.depth)?);
        Ok(())
    }
}

pub struct DtoReader<'a, 'scope, 'vm> {
    scope: &'a mut Conversion<'scope, 'vm>,
    fields: &'a Members,
    children: Vec<Option<DtoValue>>,
    depth: usize,
}

#[allow(
    private_bounds,
    reason = "only checked field codecs may cross a DTO boundary"
)]
impl DtoReader<'_, '_, '_> {
    pub fn variant(&self) -> Option<&str> {
        self.fields.variant.as_deref()
    }

    /// Copy an exact field from the captured script struct.
    pub fn field<T: ReadField<K>, K>(&mut self, name: &str) -> Result<T, NativeFault> {
        let index = self.fields.index(name)?;
        self.read(index)
            .map_err(|error| at_member(error, DtoMember::Field(name.into())).into())
    }

    /// Copy an exact positional element from the captured enum payload.
    pub fn element<T: ReadField<K>, K>(&mut self, index: usize) -> Result<T, NativeFault> {
        self.read(index)
            .map_err(|error| at_member(error, DtoMember::Element(index)).into())
    }

    fn read<T: ReadField<K>, K>(&mut self, index: usize) -> Result<T, Fault> {
        if self.fields.types.get(index) != Some(&T::field_type(self.scope)?) {
            return Err(Fault::InvalidAggregateLayout);
        }
        let child = self.children[index]
            .take()
            .ok_or(Fault::DtoDuplicateMember)?;
        T::read_field(child, self.scope, self.depth)
    }
}

fn member<'a>(
    ty: Ty,
    types: &[Ty],
    children: &'a mut [Option<DtoValue>],
    index: usize,
) -> Result<&'a mut Option<DtoValue>, Fault> {
    if types.get(index) != Some(&ty) {
        return Err(Fault::InvalidAggregateLayout);
    }
    if children[index].is_some() {
        return Err(Fault::DtoDuplicateMember);
    }
    Ok(&mut children[index])
}

struct Members {
    tag: FieldTag,
    names: Vec<String>,
    types: Vec<Ty>,
    variant: Option<String>,
}

impl Members {
    fn new(schema: &TypeDef, ordinal: Option<usize>) -> Result<Self, Fault> {
        if let Some(ordinal) = ordinal {
            let variant = schema
                .variants
                .get(ordinal)
                .ok_or(Fault::InvalidAggregateLayout)?;
            if variant.shape.labels().is_some() {
                return Err(Fault::InvalidAggregateLayout);
            }
            Ok(Self {
                tag: FieldTag::Enum(
                    u16::try_from(ordinal).map_err(|_| Fault::InvalidAggregateLayout)?,
                ),
                names: Vec::new(),
                types: variant.payload.clone(),
                variant: Some(variant.name.clone()),
            })
        } else if schema.kind == TypeDefKind::Struct {
            Ok(Self {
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

    fn layout(&self, ty: Ty, scope: &Conversion<'_, '_>) -> Result<DtoLayout, Fault> {
        DtoLayout::new(
            ty,
            self.tag,
            self.types.iter().cloned(),
            scope.execution.cancel,
        )
    }
}

pub(super) fn nominal(declaration: DefinitionId) -> Ty {
    let kind = declaration.kind();
    let nominal = NominalTy {
        declaration,
        arguments: Vec::new(),
        associated_types: Default::default(),
    };
    if kind == Some(DefinitionKind::Enum) {
        Ty::enumeration(nominal)
    } else {
        Ty::structure(nominal)
    }
}

impl<S: DtoSchema, T: DtoRecord> Reference for NamedDto<S, T> {}

impl<S: DtoSchema, T: DtoRecord> Codec for NamedDto<S, T> {
    fn ty() -> Ty {
        nominal(S::declaration())
    }
}

fn named_schema<S: DtoSchema, T: DtoRecord>(schemas: &DtoSchemas) -> Result<(Ty, &TypeDef), Fault> {
    let id = S::declaration();
    let schema = schemas
        .definition_for_value::<S, T>(&id)
        .ok_or(Fault::InvalidAggregateLayout)?;
    Ok((nominal(id), schema))
}

impl<S: DtoSchema, T: DtoRecord> Encode for NamedDto<S, T> {
    fn encode(self, scope: &mut Conversion<'_, '_>, depth: usize) -> Result<DtoValue, Fault> {
        scope.node(depth)?;
        let lease = scope.lease.clone();
        let (ty, schema) = named_schema::<S, T>(&lease.dto_schemas)?;
        encode_record(self.0, scope, depth, ty, schema)
    }
}

fn encode_record<T: DtoRecord>(
    value: T,
    scope: &mut Conversion<'_, '_>,
    depth: usize,
    ty: Ty,
    schema: &TypeDef,
) -> Result<DtoValue, Fault> {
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
    let fields = Members::new(schema, ordinal)?;
    let layout = fields.layout(ty, scope)?;
    let mut writer = DtoWriter {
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
        .ok_or(Fault::DtoMissingMember)?;
    writer.scope.construct(&layout, &children)
}

impl<S: DtoSchema, T: DtoRecord> Decode for NamedDto<S, T> {
    fn decode(
        value: DtoValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<Self, Fault> {
        scope.node(depth)?;
        let lease = scope.lease.clone();
        let (ty, schema) = named_schema::<S, T>(&lease.dto_schemas)?;
        decode_record(value, scope, depth, ty, schema).map(Self::new)
    }
}

fn decode_record<T: DtoRecord>(
    value: DtoValue,
    scope: &mut Conversion<'_, '_>,
    depth: usize,
    ty: Ty,
    schema: &TypeDef,
) -> Result<T, Fault> {
    let root = value.root()?;
    let ordinal = (schema.kind == TypeDefKind::Enum)
        .then(|| scope.enum_tag(root, &ty).map(usize::from))
        .transpose()?;
    let fields = Members::new(schema, ordinal)?;
    let layout = fields.layout(ty, scope)?;
    let children = scope
        .snapshot(&layout, value)?
        .into_iter()
        .map(Some)
        .collect();
    let mut reader = DtoReader {
        scope,
        fields: &fields,
        children,
        depth: depth + 1,
    };
    let result = T::read(&mut reader).map_err(NativeFault::into_fault)?;
    if reader.children.iter().any(Option::is_some) {
        return Err(Fault::DtoMissingMember);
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
    ) -> Result<DtoValue, Fault>;

    fn decode(
        value: DtoValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
        ty: Ty,
        schema: &TypeDef,
    ) -> Result<T, Fault>;
}

impl<T: DtoRecord> RegisteredCodec<T> for T {
    fn encode(
        value: T,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
        ty: Ty,
        schema: &TypeDef,
    ) -> Result<DtoValue, Fault> {
        scope.node(depth)?;
        encode_record(value, scope, depth, ty, schema)
    }

    fn decode(
        value: DtoValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
        ty: Ty,
        schema: &TypeDef,
    ) -> Result<T, Fault> {
        scope.node(depth)?;
        decode_record(value, scope, depth, ty, schema)
    }
}

pub(crate) fn encode_registered<T: DtoDefinition>(
    value: T,
    scope: &mut Conversion<'_, '_>,
    depth: usize,
) -> Result<DtoValue, Fault>
where
    T::Codec: RegisteredCodec<T>,
{
    let lease = scope.lease.clone();
    let (ty, schema) = registered::<T>(&lease.dto_schemas)?;
    <T::Codec as RegisteredCodec<T>>::encode(value, scope, depth, ty, schema)
}

pub(crate) fn decode_registered<T: DtoDefinition>(
    value: DtoValue,
    scope: &mut Conversion<'_, '_>,
    depth: usize,
) -> Result<T, Fault>
where
    T::Codec: RegisteredCodec<T>,
{
    let lease = scope.lease.clone();
    let (ty, schema) = registered::<T>(&lease.dto_schemas)?;
    <T::Codec as RegisteredCodec<T>>::decode(value, scope, depth, ty, schema)
}

fn registered<T: DtoDefinition>(schemas: &DtoSchemas) -> Result<(Ty, &TypeDef), Fault> {
    let id = schemas.target::<T>().ok_or(Fault::InvalidAggregateLayout)?;
    let schema = schemas
        .for_declaration(id)
        .ok_or(Fault::InvalidAggregateLayout)?;
    Ok((T::KIND.ty(id.clone()), schema))
}
