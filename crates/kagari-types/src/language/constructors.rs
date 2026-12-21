//! Reserved native type families and their semantic declaration shapes.

use crate::{
    declaration::TypeKind,
    language::schema::NominalShape,
    range::RangeKind,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum NativeTypeConstructor {
    String,

    Range(RangeKind),
    // The retired reference constructor occupied tag 2. Leave it unassigned.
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
        match ty.kind() {
            TyKind::Builtin(BuiltinType::String) => Some(Self::String),
            TyKind::Range(_, kind) => Some(Self::Range(*kind)),
            _ => None,
        }
    }

    /// The source spelling behind a portable String or range in a registered signature.
    pub fn declaration(self) -> DefinitionId {
        let (package, module, name) = match self {
            Self::String => ("kagari-alloc", "string", "String"),
            Self::Range(kind) => ("kagari-core", "ops", kind.name()),
        };
        let module = ModuleIdentity::new(package, [module]).expect("fixed native type module path");
        DefinitionId::root(module)
            .and_then(|root| root.child(self.declaration_kind(), name, 0))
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
        if owner.path_len() != 1 {
            return None;
        }
        match (owner.package().as_str(), owner.segment(0)?) {
            ("kagari-alloc", "string") if name == "String" => Some(Self::String),
            ("kagari-core", "ops") => RangeKind::ALL
                .into_iter()
                .find(|kind| kind.name() == name)
                .map(Self::Range),
            _ => None,
        }
    }

    pub fn arity(self) -> usize {
        match self {
            Self::String | Self::Range(RangeKind::Full) => 0,

            Self::Range(_) => 1,
        }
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
