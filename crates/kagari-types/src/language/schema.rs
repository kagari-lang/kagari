//! Public value declarations consumed by core language operations.
use super::binding;
use crate::{
    declaration::{
        TypeDef, TypeDefKind,
        native::{NativeStorageLayout, NativeTypeConstructor},
    },
    ty::GenericParam,
};
use kagari_common::identity::{
    definition::DefinitionId as DeclarationName,
    table::{DefinitionId, DefinitionTable},
};

/// Authored String and range constructors name value families, not external storage.
pub fn constructor_shape_valid(
    owner: DefinitionId,
    actual: &TypeDef,
    table: &DefinitionTable,
) -> bool {
    let Some(constructor) = NativeTypeConstructor::from_definition(owner, table) else {
        return false;
    };
    table
        .resolve(owner)
        .is_ok_and(|view| view.last().is_some_and(|part| part.name == actual.name))
        && actual.kind == TypeDefKind::Native(constructor)
        && constructor.shape_valid(actual)
        && actual
            .generic_params
            .iter()
            .enumerate()
            .all(|(i, p)| p.owner == owner && p.position == i)
}

/// Validate the public declaration that may use the Runtime's core Future storage.
pub fn future_shape_valid(owner: DefinitionId, actual: &TypeDef, table: &DefinitionTable) -> bool {
    binding::matches(&owner, &binding::future_declaration(), table)
        && actual.name == "Future"
        && actual.kind == TypeDefKind::NativeStorage(NativeStorageLayout::Future)
        && actual.generic_params == [GenericParam { owner, position: 0 }]
        && actual.bounds.is_empty()
        && actual.fields.is_empty()
        && actual.variants.is_empty()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoreEnum {
    Option,
    Ordering,
    Result,
    Bound,
    ControlFlow,
}

impl CoreEnum {
    pub const COMPARISON: [Self; 2] = [Self::Option, Self::Ordering];
    pub const OPERATIONS: [Self; 3] = [Self::Result, Self::Bound, Self::ControlFlow];

    pub fn declaration(self) -> DeclarationName {
        match self {
            Self::Option => binding::option_declaration(),
            Self::Ordering => binding::ordering_declaration(),
            Self::Result => binding::result_declaration(),
            Self::Bound => binding::bound_declaration(),
            Self::ControlFlow => binding::control_flow_declaration(),
        }
    }

    /// Variant names declare ordered children. The linked verifier independently
    /// authenticates the IDs of materialized payload layouts.
    pub fn shape_valid(
        self,
        owner: DefinitionId,
        actual: &TypeDef,
        table: &DefinitionTable,
    ) -> bool {
        self.declaration_shape_valid(owner, actual, table)
            && actual.variants.iter().all(|variant| {
                variant.reports_failure == (self == Self::Result && variant.name == "Err")
            })
    }

    /// Check owner, ordered binders and member payloads without trusting origin metadata.
    pub fn declaration_shape_valid(
        self,
        owner: DefinitionId,
        actual: &TypeDef,
        table: &DefinitionTable,
    ) -> bool {
        let declaration = self.declaration();
        let (arity, variants): (_, &[(&str, Option<usize>)]) = match self {
            Self::Option => (1, &[("Some", Some(0)), ("None", None)]),
            Self::Ordering => (0, &[("Less", None), ("Equal", None), ("Greater", None)]),
            Self::Result => (2, &[("Ok", Some(0)), ("Err", Some(1))]),
            Self::Bound => (
                1,
                &[
                    ("Included", Some(0)),
                    ("Excluded", Some(0)),
                    ("Unbounded", None),
                ],
            ),
            Self::ControlFlow => (2, &[("Break", Some(0)), ("Continue", Some(1))]),
        };
        let parameter = |position| GenericParam { owner, position };
        binding::matches(&owner, &declaration, table)
            && Some(actual.name.as_str()) == declaration.name()
            && actual.kind == TypeDefKind::Enum
            && actual.bounds.is_empty()
            && actual.fields.is_empty()
            && actual
                .generic_params
                .iter()
                .cloned()
                .eq((0..arity).map(parameter))
            && actual.variants.len() == variants.len()
            && actual
                .variants
                .iter()
                .zip(variants)
                .all(|(v, &(name, index))| {
                    v.shape.labels().is_none()
                        && v.name == name
                        && v.payload
                            .iter()
                            .eq(index.map(|i| parameter(i).as_type()).iter())
                })
    }
}
