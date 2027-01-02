//! A structural carrier can contain a mix of static and installation-local leaves.
//! Use the same recursion at signature preparation and at the actor boundary.

use std::any::TypeId;

use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_types::{
    language::binding,
    scalar::BuiltinType,
    ty::{Ty, TyKind, shape::ShapeBudget},
};

use crate::{
    code::Revision,
    native::{
        binding::storage::ManagedStorage,
        provider::{ProviderIndex, ValueUses},
    },
    vm::Fault,
};

use super::{
    ConversionValue,
    derive::{RecordCarrier, RecordDefinition},
    named::{RegisteredCodec, decode_registered, encode_registered},
    schema::{RecordIdentity, RecordSchemas},
    types::{Conversion, Decode, Encode},
};

pub(crate) enum Types<'a> {
    Preparing(&'a ProviderIndex, &'a mut ValueUses),
    Linked(&'a RecordSchemas, &'a ManagedStorage),
}

impl<'a> Types<'a> {
    pub(crate) fn image(image: &'a Revision) -> Self {
        Self::Linked(
            &image.code.descriptors.record_schemas,
            image.native_storage(),
        )
    }

    /// Reborrow the same obligation sink for all siblings of a structural carrier.
    pub(crate) fn element<T: Element>(&mut self) -> Option<Ty> {
        T::element_type(match self {
            Self::Preparing(index, uses) => Types::Preparing(index, uses),
            Self::Linked(schemas, storage) => Types::Linked(schemas, storage),
        })
    }

    /// Keep the declaration from this projection. A schema marker can return a
    /// different declaration on a later query, including at installation.
    pub(super) fn record(self, ty: Ty, identity: RecordIdentity) -> Option<Ty> {
        if let Self::Preparing(_, uses) = self {
            let (id, _) = ty.nominal_identity()?;
            uses.records.push((id.clone(), identity));
        }
        Some(ty)
    }

    /// Only the installed immutable carrier may cross the actor boundary.
    /// A Native identity alone does not prove its payload contract.
    pub(crate) fn is_snapshot(&self, ty: &Ty) -> bool {
        let TyKind::NativeObject(item) = ty.kind() else {
            return false;
        };
        item.arguments.is_empty()
            && item.associated_types.is_empty()
            && match self {
                Self::Preparing(index, _) => index.is_snapshot(&item.declaration),
                Self::Linked(_, storage) => storage.is_snapshot(&item.declaration),
            }
    }

    /// Check the actor-independent shape in the same installation used for conversion.
    /// Rust transfer still requires an owned carrier implementing Send.
    pub(crate) fn detached(&self, ty: &Ty) -> bool {
        detached_shape(self, ty, |id| match self {
            Self::Preparing(index, _) => index.detached(id),
            Self::Linked(schemas, _) => schemas.detached(id),
        })
    }

    fn scope(scope: &'a Conversion<'_, '_>) -> Self {
        Self::Linked(
            &scope.descriptors.record_schemas,
            scope.execution.image.native_storage(),
        )
    }
}

/// Visit structural wrappers only. Nominal records are edges in the registration
/// graph, so even a recursive record never recurses through declarations here.
pub(super) fn detached_shape<'a>(
    types: &Types<'_>,
    ty: &'a Ty,
    mut record: impl FnMut(&'a DefinitionId) -> bool,
) -> bool {
    fn visit<'a>(
        types: &Types<'_>,
        ty: &'a Ty,
        budget: &mut ShapeBudget,
        depth: usize,
        record: &mut impl FnMut(&'a DefinitionId) -> bool,
    ) -> bool {
        if budget.enter(ty, depth).is_err() {
            return false;
        }
        let children = match ty.kind() {
            TyKind::Builtin(builtin) => return *builtin != BuiltinType::Never,
            TyKind::NativeObject(_) => return types.is_snapshot(ty),
            TyKind::Array(item) => return visit(types, item, budget, depth + 1, record),
            TyKind::Tuple(items) => items,
            TyKind::Struct(item) | TyKind::ValueStruct(item) | TyKind::Enum(item)
                if !item.associated_types.is_empty() =>
            {
                return false;
            }
            TyKind::Enum(item) if item.declaration == binding::option_declaration() => {
                if item.arguments.len() != 1 {
                    return false;
                }
                &item.arguments
            }
            TyKind::Enum(item) if item.declaration == binding::result_declaration() => {
                if item.arguments.len() != 2 {
                    return false;
                }
                &item.arguments
            }
            TyKind::Struct(item) | TyKind::ValueStruct(item)
                if item.declaration.kind() == Some(DefinitionKind::Struct) =>
            {
                return item.arguments.is_empty() && record(&item.declaration);
            }
            TyKind::Enum(item) if item.declaration.kind() == Some(DefinitionKind::Enum) => {
                return item.arguments.is_empty() && record(&item.declaration);
            }
            _ => return false,
        };
        children
            .iter()
            .all(|child| visit(types, child, budget, depth + 1, record))
    }

    visit(types, ty, &mut ShapeBudget::default(), 1, &mut record)
}

pub(crate) trait Resolve<Route = ()>: Sized {
    fn resolve(types: Types<'_>) -> Option<Ty>;
}

impl<T: Resolve> RecordCarrier for T {
    type Route = ();
}

pub(crate) trait Element: Sized {
    fn element_type(types: Types<'_>) -> Option<Ty>;

    fn checked(scope: &Conversion<'_, '_>) -> Result<Ty, Fault> {
        Self::element_type(Types::scope(scope)).ok_or(Fault::InvalidAggregateLayout)
    }
}

pub(crate) trait Write: Element {
    fn write(self, scope: &mut Conversion<'_, '_>, depth: usize) -> Result<ConversionValue, Fault>;
}

pub(crate) trait Read: Element {
    fn read(
        value: ConversionValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<Self, Fault>;
}

// Registered records and structural types share traversal without giving
// a module-relative record a context-free Codec::ty(). The route also
// keeps Box<T> disjoint from downstream record implementations.
impl<T: RecordDefinition> Resolve<T> for T {
    fn resolve(types: Types<'_>) -> Option<Ty> {
        match types {
            Types::Preparing(index, _) => types.record(
                index.resolve::<T>()?,
                RecordIdentity::Derived(TypeId::of::<T>()),
            ),
            Types::Linked(schemas, _) => schemas.target::<T>().map(|id| T::KIND.ty(id.clone())),
        }
    }
}

impl<T: RecordDefinition> Encode<T> for T
where
    T::Codec: RegisteredCodec<T>,
{
    fn encode(
        self,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<ConversionValue, Fault> {
        encode_registered(self, scope, depth)
    }
}

impl<T: RecordDefinition> Decode<T> for T
where
    T::Codec: RegisteredCodec<T>,
{
    fn decode(
        value: ConversionValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<T, Fault> {
        decode_registered(value, scope, depth)
    }
}

impl<T: RecordCarrier + Resolve<<T as RecordCarrier>::Route>> Element for T {
    fn element_type(types: Types<'_>) -> Option<Ty> {
        Self::resolve(types)
    }
}

impl<T: RecordCarrier + Encode<<T as RecordCarrier>::Route>> Write for T {
    fn write(self, scope: &mut Conversion<'_, '_>, depth: usize) -> Result<ConversionValue, Fault> {
        self.encode(scope, depth)
    }
}

impl<T: RecordCarrier + Decode<<T as RecordCarrier>::Route>> Read for T {
    fn read(
        value: ConversionValue,
        scope: &mut Conversion<'_, '_>,
        depth: usize,
    ) -> Result<Self, Fault> {
        Self::decode(value, scope, depth)
    }
}
