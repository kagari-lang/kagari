//! Public value declarations consumed by core language operations.
use super::{binding, constructors::NativeTypeConstructor};
use crate::{
    declaration::{TypeKind, VariantDef},
    ty::GenericParam,
};
use kagari_base::identity::definition::DefinitionId;

/// Borrow the nominal facts shared by semantic and executable language-schema checks.
#[derive(Clone, Copy)]
pub struct NominalShape<'a> {
    pub name: &'a str,
    pub kind: TypeKind,
    pub generic_params: &'a [GenericParam],
    pub has_bounds: bool,
    pub has_fields: bool,
    pub variants: &'a [VariantDef],
}

/// Authored String and range constructors name value families, not external storage.
pub fn constructor_shape_valid(owner: &DefinitionId, actual: NominalShape<'_>) -> bool {
    let Some(constructor) = NativeTypeConstructor::from_definition(owner) else {
        return false;
    };
    owner.name() == Some(actual.name)
        && constructor.shape_valid(actual)
        && actual
            .generic_params
            .iter()
            .enumerate()
            .all(|(i, p)| p.owner.authored() == Some(owner) && p.position == i)
}

/// Validate the public Future header; execution checks its installed layout separately.
pub fn future_shape_valid(owner: &DefinitionId, actual: NominalShape<'_>) -> bool {
    binding::matches(owner, &binding::future_declaration())
        && actual.name == "Future"
        && actual.kind == TypeKind::NativeStorage
        && actual.generic_params
            == [GenericParam {
                owner: owner.into(),
                position: 0,
            }]
        && !actual.has_bounds
        && !actual.has_fields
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

    pub fn declaration(self) -> DefinitionId {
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
    pub fn shape_valid(self, owner: &DefinitionId, actual: NominalShape<'_>) -> bool {
        self.declaration_shape_valid(owner, actual)
            && actual.variants.iter().all(|variant| {
                variant.reports_failure == (self == Self::Result && variant.name == "Err")
            })
    }

    /// Check owner, ordered binders and member payloads without trusting origin metadata.
    pub fn declaration_shape_valid(self, owner: &DefinitionId, actual: NominalShape<'_>) -> bool {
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
        let parameter = |position| GenericParam {
            owner: owner.into(),
            position,
        };
        binding::matches(owner, &declaration)
            && Some(actual.name) == declaration.name()
            && actual.kind == TypeKind::Enum
            && !actual.has_bounds
            && !actual.has_fields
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
