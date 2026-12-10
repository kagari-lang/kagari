use std::sync::{LazyLock, Weak};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_types::ty::{NominalTy, Ty};

pub(crate) static TASK_MODULE: LazyLock<ModuleIdentity> =
    LazyLock::new(|| ModuleIdentity::new("kagari-core", ["task"]).unwrap());

fn declaration(kind: DefinitionKind, name: &str) -> DefinitionId {
    DefinitionId::root(TASK_MODULE.clone())
        .unwrap()
        .child(kind, name, 0)
        .unwrap()
}

pub(crate) fn task_type(output: Ty) -> Ty {
    native_type("Task", vec![output])
}

pub(crate) fn scope_type() -> Ty {
    native_type("TaskScope", vec![])
}

fn native_type(name: &str, arguments: Vec<Ty>) -> Ty {
    Ty::native_object(NominalTy {
        declaration: declaration(DefinitionKind::NativeType, name),
        arguments,
        associated_types: Default::default(),
    })
}

pub(crate) fn spawn_error_type() -> Ty {
    Ty::enumeration(NominalTy {
        declaration: declaration(DefinitionKind::Enum, "SpawnError"),
        arguments: vec![],
        associated_types: Default::default(),
    })
}

/// Admission rejections carried by the verified, fieldless Core enum.
#[derive(Debug, Clone, Copy)]
pub(crate) enum SpawnError {
    ScopeClosed = 0,
    CapacityExceeded = 1,
    DispatchUnavailable = 2,
}

impl SpawnError {
    pub(crate) const VARIANTS: &[&str] =
        &["ScopeClosed", "CapacityExceeded", "DispatchUnavailable"];
}

/// A traced script handle retains only permission to admit into this scope,
/// not its owner. Only dropping the owner requests scope cancellation.
#[derive(Clone)]
pub(crate) struct ScopeCapability {
    pub(crate) actor: Weak<()>,
    pub(crate) closed: CancellationToken,
    pub(crate) id: u64,
}
