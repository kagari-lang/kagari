//! Portable semantic declarations and symbolic method defaults.
pub mod applications;
pub mod conversion;
pub mod executable;
pub mod fingerprint;
pub mod host;
pub mod module;
pub mod names;
pub mod native;
pub mod ownership;
pub mod package;
pub mod path;
mod references;
pub mod requirement;
pub mod script;
pub mod verify;

#[doc(hidden)]
pub mod wire;
use crate::{
    callable::{CallableImplementation, MethodPolicy},
    declaration::{
        host::{HostCallPolicy, HostFieldPolicy, HostTypePolicy},
        native::{NativeStorageLayout, NativeTypeConstructor},
        path::NativePathOperation,
        requirement::NativeCallableRequirement,
    },
    ty::{GenericBound, GenericParam, NominalTy, Ty},
    visibility::Visibility,
};
use kagari_common::{
    identifier::is_identifier,
    identity::{DefinitionKind, definition::DefinitionId},
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FnDecl {
    /// Checked external-ID access policy; signatures remain ordinary params/result.
    pub host_policy: Option<HostCallPolicy>,
    pub method_policy: MethodPolicy,
    pub name: String,
    pub implementation: CallableImplementation,
    pub generic_params: Vec<GenericParam>,
    pub bounds: Vec<GenericBound>,
    pub params: Vec<Param>,
    pub return_type: Ty,
}

impl FnDecl {
    /// Project a callable signature into a member table that carries the enclosing scope.
    ///
    /// Remove only binders and exact obligations already listed on the same owner.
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

/// Declaration contract for native entrypoints, including inherent and private
/// methods absent from the public ABI. The function uses the same checked model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeDeclaration {
    pub path_operation: Option<NativePathOperation>,
    /// Concrete value produced by Rust before a checked interface-result adapter.
    pub concrete_result: Option<Ty>,
    pub declaration: DefinitionId,
    pub function: FnDecl,
    pub callable_requirements: Vec<NativeCallableRequirement>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    pub name: String,
    pub ty: Ty,
    pub mutable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConstDef {
    pub name: String,
    pub ty: Ty,
    pub value: String,
}

/// A shared type schema retained with its nominal identity across dependencies.
/// For an external `game::Player`, the ID names that Host declaration while
/// `definition` owns its fields/access policy. This carries no Rust layout or proof.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeDeclaration {
    /// Nominal identity of the shared type schema, including private members.
    pub declaration: DefinitionId,
    pub definition: TypeDef,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeDef {
    pub name: String,
    pub kind: TypeDefKind,
    pub generic_params: Vec<GenericParam>,
    pub bounds: Vec<GenericBound>,
    pub fields: Vec<FieldDef>,
    pub variants: Vec<VariantDef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TypeDefKind {
    Struct,
    Enum,
    Native(NativeTypeConstructor),
    NativeStorage(NativeStorageLayout),
    /// Address-free external object identity with declared manual path access.
    Host(HostTypePolicy),
}

impl TypeDefKind {
    /// Nominal identity belongs to the declaration kind, independent of its producer.
    pub fn definition_kind(self) -> DefinitionKind {
        match self {
            Self::Struct => DefinitionKind::Struct,
            Self::Enum => DefinitionKind::Enum,
            Self::Native(_) | Self::NativeStorage(_) => DefinitionKind::NativeType,
            Self::Host(_) => DefinitionKind::HostType,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldDef {
    /// Specialized external path/read policy, valid only on a Host declaration.
    pub host_policy: Option<HostFieldPolicy>,
    pub visibility: Visibility,
    pub name: String,
    pub ty: Ty,
    pub mutable: bool,
}

/// Source construction and matching shape. Named labels follow logical payload order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum VariantShape {
    #[default]
    Positional,
    Named(#[serde(deserialize_with = "crate::decode_limits::nested")] Vec<String>),
}

impl VariantShape {
    pub fn labels(&self) -> Option<&[String]> {
        match self {
            Self::Positional => None,
            Self::Named(labels) => Some(labels),
        }
    }

    pub fn valid_for(&self, arity: usize) -> bool {
        self.labels().is_none_or(|labels| {
            let mut seen = HashSet::new();
            labels.len() == arity
                && labels
                    .iter()
                    .all(|name| is_identifier(name) && seen.insert(name))
        })
    }
}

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
    /// Adapter authority carried from installed native library declarations.
    pub conversion_adapter: Option<conversion::ConversionAdapter>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssociatedConstDef {
    pub declaration: DefinitionId,
    pub ty: Ty,
    pub default_value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssociatedTypeDef {
    pub generic_params: Vec<GenericParam>,
    pub parameter_bounds: Vec<GenericBound>,
    pub declaration: DefinitionId,
    pub bounds: Vec<NominalTy>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssociatedTypeFamily {
    pub declaration: DefinitionId,
    pub generic_params: Vec<GenericParam>,
    pub bounds: Vec<GenericBound>,
    pub value: Ty,
}
