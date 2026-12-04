//! Portable native constructor families and declared storage capabilities.
//! Physical slot representation and installed Rust storage belong to execution.

use crate::declaration::TypeDef;
use crate::range::RangeKind;
use kagari_common::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use serde::{Deserialize, Serialize};

/// Portable storage capabilities contain parameter positions, never Rust types,
/// function pointers or container names interpreted by the compiler.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NativeStorageLayout {
    Opaque,

    /// One invariant completed-output parameter; only the runtime supplies storage.
    Future,
    /// Cached shared output, independent of the retired execution frames.
    Task,
    /// Runtime-local admission authority; only the host creates scopes.
    TaskScope,
}

impl NativeStorageLayout {
    pub fn valid_parameters(self, arity: usize) -> bool {
        match self {
            Self::Opaque => true,
            Self::Future | Self::Task => arity == 1,
            Self::TaskScope => arity == 0,
        }
    }
}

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

    pub fn shape_valid(self, declaration: &TypeDef) -> bool {
        declaration.bounds.is_empty()
            && declaration.fields.is_empty()
            && declaration.variants.is_empty()
            && declaration.generic_params.len() == self.arity()
    }
}
