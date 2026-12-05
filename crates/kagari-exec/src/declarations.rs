//! Executable declarations and the policies needed to install or verify them.

pub mod applications;
pub mod callable;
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
pub mod reference;
mod references;
pub mod schema;
pub mod script;
pub mod verify;

#[doc(hidden)]
pub mod wire;

use crate::declarations::{
    callable::{CallableImplementation, MethodPolicy},
    host::{HostCallPolicy, HostFieldPolicy, HostTypePolicy},
    native::NativeStorageLayout,
    path::NativePathOperation,
};
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_types::{
    callable::CallableKind,
    declaration::{self, AssociatedTypeDef, FnSignatureCore, TypeKind, VariantDef},
    language::{
        constructors::NativeTypeConstructor, conversion::ConversionAdapter,
        operation::NativeCallableRequirement, schema::NominalShape,
    },
    ty::{GenericBound, GenericParam, NominalTy, Ty, inheritance::TraitAncestry},
    visibility::Visibility,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FnDecl {
    /// Checked external-ID access policy, independent of the signature.
    pub host_policy: Option<HostCallPolicy>,
    pub method_policy: MethodPolicy,
    pub implementation: CallableImplementation,
    pub signature: FnSignatureCore,
}

impl FnDecl {
    /// Classify a callable without exposing the selected native binding.
    pub fn kind(&self) -> CallableKind {
        match self.implementation {
            CallableImplementation::Required => CallableKind::Required,
            CallableImplementation::Script => CallableKind::Script,
            CallableImplementation::Native(_) => CallableKind::Native,
        }
    }

    /// Copy the authored signature and callable kind without installation policy.
    pub fn semantic(&self) -> declaration::FnDecl {
        declaration::FnDecl {
            signature: self.signature.clone(),
            kind: self.kind(),
        }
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

impl TypeDef {
    /// Borrow the semantic shape; callers check any required storage layout separately.
    pub fn shape(&self) -> NominalShape<'_> {
        NominalShape {
            name: &self.name,
            kind: self.kind.semantic(),
            generic_params: &self.generic_params,
            has_bounds: !self.bounds.is_empty(),
            has_fields: !self.fields.is_empty(),
            variants: &self.variants,
        }
    }

    /// Copy the nominal schema without installed storage or Host access policy.
    pub fn semantic(&self) -> declaration::TypeDef {
        declaration::TypeDef {
            name: self.name.clone(),
            kind: self.kind.semantic(),
            generic_params: self.generic_params.clone(),
            bounds: self.bounds.clone(),
            fields: self
                .fields
                .iter()
                .map(|field| declaration::FieldDef {
                    visibility: field.visibility,
                    name: field.name.clone(),
                    ty: field.ty.clone(),
                    mutable: field.mutable,
                })
                .collect(),
            variants: self.variants.clone(),
        }
    }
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
        self.semantic().definition_kind()
    }

    fn semantic(self) -> TypeKind {
        match self {
            Self::Struct => TypeKind::Struct,
            Self::Enum => TypeKind::Enum,
            Self::Native(constructor) => TypeKind::Native(constructor),
            Self::NativeStorage(_) => TypeKind::NativeStorage,
            Self::Host(_) => TypeKind::Host,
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
    pub conversion_adapter: Option<ConversionAdapter>,
}

impl TraitDef {
    /// Copy the trait header without default payloads, bindings or access policy.
    pub fn semantic(&self) -> declaration::TraitDef {
        declaration::TraitDef {
            associated_consts: self
                .associated_consts
                .iter()
                .map(|member| declaration::AssociatedConstDef {
                    declaration: member.declaration.clone(),
                    ty: member.ty.clone(),
                })
                .collect(),
            name: self.name.clone(),
            supertraits: self.supertraits.clone(),
            generic_params: self.generic_params.clone(),
            bounds: self.bounds.clone(),
            methods: self.methods.iter().map(FnDecl::semantic).collect(),
            associated_types: self.associated_types.clone(),
            conversion_adapter: self.conversion_adapter.clone(),
        }
    }

    /// Borrow only the inputs to semantic supertrait resolution.
    pub fn ancestry(&self) -> TraitAncestry<'_> {
        TraitAncestry {
            generic_params: &self.generic_params,
            supertraits: &self.supertraits,
            associated_types: &self.associated_types,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssociatedConstDef {
    pub declaration: DefinitionId,
    pub ty: Ty,
    pub default_value: Option<String>,
}
