//! Portable storage capabilities of executable native declarations.

use kagari_common::identity::definition::DefinitionId;
use kagari_types::language::constructors::language_type;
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
    /// Derive the expected layout of a non-constructor native type from its exact
    /// declaration ID, independently of the layout supplied by a registration.
    pub fn from_definition(id: &DefinitionId) -> Self {
        if language_type(id, "kagari-core", "future", "Future") {
            Self::Future
        } else if language_type(id, "kagari-core", "task", "Task") {
            Self::Task
        } else if language_type(id, "kagari-core", "task", "TaskScope") {
            Self::TaskScope
        } else {
            Self::Opaque
        }
    }

    pub fn valid_parameters(self, arity: usize) -> bool {
        match self {
            Self::Opaque => true,
            Self::Future | Self::Task => arity == 1,
            Self::TaskScope => arity == 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::NativeStorageLayout;
    use kagari_common::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
    use kagari_types::language::binding;

    #[test]
    fn specialized_storage_is_reserved_to_exact_definitions() {
        let task =
            |package| DefinitionId::root(ModuleIdentity::new(package, ["task"]).unwrap()).unwrap();
        let root = task("kagari-core");
        let native = DefinitionKind::NativeType;
        assert_eq!(
            NativeStorageLayout::from_definition(&binding::future_declaration()),
            NativeStorageLayout::Future
        );
        for (name, layout) in [
            ("Task", NativeStorageLayout::Task),
            ("TaskScope", NativeStorageLayout::TaskScope),
        ] {
            assert_eq!(
                NativeStorageLayout::from_definition(&root.child(native, name, 0).unwrap()),
                layout
            );
        }
        for id in [
            task("kagari-std").child(native, "Task", 0).unwrap(),
            root.child(native, "Task", 1).unwrap(),
            root.child(DefinitionKind::Struct, "Task", 0).unwrap(),
            root.child(DefinitionKind::Struct, "Outer", 0)
                .unwrap()
                .child(native, "Task", 0)
                .unwrap(),
        ] {
            assert_eq!(
                NativeStorageLayout::from_definition(&id),
                NativeStorageLayout::Opaque
            );
        }
    }
}
