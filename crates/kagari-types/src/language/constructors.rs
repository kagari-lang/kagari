//! Reserved native type families and their semantic declaration shapes.

use crate::{
    declaration::TypeKind,
    language::schema::NominalShape,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum NativeTypeConstructor {
    String,
    // Retired range and reference tags 1 and 2 remain unassigned.
}

/// Tests exact language ownership, including declaration kind and occurrence.
pub fn language_type(id: &DefinitionId, package: &str, module: &str, name: &str) -> bool {
    id.module().package() == package
        && id.module().path_eq(&[module])
        && id.depth() == 1
        && id.kind() == Some(DefinitionKind::NativeType)
        && id.name() == Some(name)
        && id.occurrence() == Some(0)
}

impl NativeTypeConstructor {
    /// A receiver whose portable type omits its defining declaration.
    pub fn from_receiver(ty: &Ty) -> Option<Self> {
        matches!(ty.kind(), TyKind::Builtin(BuiltinType::String)).then_some(Self::String)
    }

    /// The source declaration behind a portable String in a registered signature.
    pub fn declaration(self) -> DefinitionId {
        let module =
            ModuleIdentity::new("kagari-alloc", ["string"]).expect("fixed native type module path");
        DefinitionId::root(module)
            .and_then(|root| root.child(self.declaration_kind(), "String", 0))
            .expect("fixed native type declaration path")
    }

    /// Language constructors have fixed declaration owners, independent of registration.
    pub fn from_definition(id: &DefinitionId) -> Option<Self> {
        if id.kind() != Some(DefinitionKind::NativeType)
            || id.occurrence() != Some(0)
            || id.depth() != 1
        {
            return None;
        }
        Self::reserved_name(id.module(), id.name()?)
    }

    /// The reserved slot for a top-level Native declaration, not proof that the
    /// definition has the required kind, occurrence or shape.
    pub fn reserved_name(owner: &ModuleIdentity, name: &str) -> Option<Self> {
        (owner.package() == "kagari-alloc" && owner.path_eq(&["string"]) && name == "String")
            .then_some(Self::String)
    }

    pub fn arity(self) -> usize {
        0
    }

    pub fn declaration_kind(self) -> DefinitionKind {
        DefinitionKind::NativeType
    }

    pub fn shape_valid(self, shape: NominalShape<'_>) -> bool {
        shape.kind == TypeKind::Native(self)
            && shape.generic_params.len() == self.arity()
            && !shape.has_bounds
            && !shape.has_fields
            && shape.variants.is_empty()
    }
}
