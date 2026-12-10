//! Semantic declaration headers, independent of executable bindings and policies.

mod references;

use crate::{
    callable::CallableKind,
    language::{
        constructors::NativeTypeConstructor, conversion::ConversionAdapter, schema::NominalShape,
    },
    ty::{GenericBound, GenericParam, NominalTy, Ty, inheritance::TraitAncestry},
    variant::VariantShape,
    visibility::Visibility,
};
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use std::{error::Error, fmt};

/// A declaration contract error reported while validating a native API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclarationError(pub String);

impl fmt::Display for DeclarationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "native API: {}", self.0)
    }
}

impl Error for DeclarationError {}

/// The declared signature shared by semantic and executable callable records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FnSignatureCore {
    pub name: String,
    pub generic_params: Vec<GenericParam>,
    pub bounds: Vec<GenericBound>,
    pub params: Vec<Param>,
    pub return_type: Ty,
}

impl FnSignatureCore {
    /// Project a callable signature into a member table that carries the enclosing scope.
    ///
    /// Remove only binders and exact obligations already listed on that owner.
    /// Types may still refer to the enclosing binders. Keep the full signature for
    /// standalone Native declarations and their callable proofs.
    pub fn remove_enclosing_scope(&mut self, parameters: &[GenericParam], bounds: &[GenericBound]) {
        self.generic_params
            .retain(|parameter| !parameters.contains(parameter));
        for bound in &mut self.bounds {
            bound.constraints.retain(|constraint| {
                !bounds
                    .iter()
                    .any(|outer| outer.ty == bound.ty && outer.constraints.contains(constraint))
            });
        }
        self.bounds.retain(|bound| !bound.constraints.is_empty());
    }
}

/// A callable header with no selected binding or access policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FnDecl {
    pub signature: FnSignatureCore,
    pub kind: CallableKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    pub name: String,
    pub ty: Ty,
    pub mutable: bool,
}

/// A nominal type header, without installed storage or Host access policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeDef {
    pub name: String,
    pub kind: TypeKind,
    pub generic_params: Vec<GenericParam>,
    pub bounds: Vec<GenericBound>,
    pub fields: Vec<FieldDef>,
    pub variants: Vec<VariantDef>,
}

impl TypeDef {
    /// Borrow the header facts needed by canonical language-schema checks.
    pub fn shape(&self) -> NominalShape<'_> {
        NominalShape {
            name: &self.name,
            kind: self.kind,
            generic_params: &self.generic_params,
            has_bounds: !self.bounds.is_empty(),
            has_fields: !self.fields.is_empty(),
            variants: &self.variants,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeKind {
    Struct,
    Enum,
    Native(NativeTypeConstructor),
    /// A Native type without a language constructor; its layout is not part of the header.
    NativeStorage,
    /// An address-free external object identity without installed access policy.
    Host,
}

impl TypeKind {
    /// Return the identity kind used for this nominal declaration.
    pub fn definition_kind(self) -> DefinitionKind {
        match self {
            Self::Struct => DefinitionKind::Struct,
            Self::Enum => DefinitionKind::Enum,
            Self::Native(_) | Self::NativeStorage => DefinitionKind::NativeType,
            Self::Host => DefinitionKind::HostType,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldDef {
    pub visibility: Visibility,
    pub name: String,
    pub ty: Ty,
    pub mutable: bool,
}

/// An enum variant with payload types in logical declaration order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariantDef {
    /// Portable failure-origin fact, verified against the canonical `Result::Err` schema.
    pub reports_failure: bool,
    pub shape: VariantShape,
    pub name: String,
    pub payload: Vec<Ty>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraitDef {
    pub associated_consts: Vec<AssociatedConstDef>,
    pub name: String,
    pub supertraits: Vec<NominalTy>,
    pub generic_params: Vec<GenericParam>,
    pub bounds: Vec<GenericBound>,
    pub methods: Vec<FnDecl>,
    pub associated_types: Vec<AssociatedTypeDef>,
    /// Checked language conversion metadata carried from native library declarations.
    pub conversion_adapter: Option<ConversionAdapter>,
}

impl TraitDef {
    /// Borrow only the declaration data used to compute applied trait views.
    pub fn ancestry(&self) -> TraitAncestry<'_> {
        TraitAncestry {
            generic_params: &self.generic_params,
            supertraits: &self.supertraits,
            associated_types: &self.associated_types,
        }
    }
}

/// Header for a trait or inherent implementation; the owner supplies its identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImplDecl {
    pub generic_params: Vec<GenericParam>,
    /// Obligations inherited by the implementation's methods.
    pub bounds: Vec<GenericBound>,
    pub trait_type: Option<NominalTy>,
    pub for_type: Ty,
    pub methods: Vec<FnDecl>,
}

/// A trait's associated constant header, without an initializer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssociatedConstDef {
    pub declaration: DefinitionId,
    pub ty: Ty,
}

/// An associated type declaration with separate parameter and output bounds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssociatedTypeDef {
    pub generic_params: Vec<GenericParam>,
    pub parameter_bounds: Vec<GenericBound>,
    pub declaration: DefinitionId,
    pub bounds: Vec<NominalTy>,
}

/// An implementation of a parameterized associated type, keyed by its trait member.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssociatedTypeFamily {
    pub declaration: DefinitionId,
    pub generic_params: Vec<GenericParam>,
    pub bounds: Vec<GenericBound>,
    pub value: Ty,
}
