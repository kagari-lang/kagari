//! Authenticated adapters for Core's actor-local scope and Task methods.

use std::sync::Arc;

use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_bytecode::compact::program::CompactModule;
use kagari_exec::{
    declarations::{NativeDeclaration, TypeDefKind, native::NativeStorageLayout},
    exec_types::PublicItem,
};
use kagari_types::{
    callable::Signature,
    language::binding,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use crate::kernel::{
    task::{
        pair::{PairMode, PairPlan},
        scope::{SpawnError, TASK_MODULE, scope_type, spawn_error_type, task_type},
    },
    vm::driver::future_output,
};

#[derive(Debug, Clone, Copy)]
pub(in crate::kernel) enum TaskOperation {
    Spawn,
    Cancel,
    Pair(PairMode),
}

#[derive(Debug, Clone)]
pub(in crate::kernel) enum PreparedTaskOperation {
    Spawn(Ty),
    Cancel,
    Pair(Arc<PairPlan>),
}

impl TaskOperation {
    pub(in crate::kernel) fn for_declaration(id: &DefinitionId) -> Option<Self> {
        if id.module() != &*TASK_MODULE || id.occurrence() != Some(0) {
            return None;
        }
        if id.kind() == Some(DefinitionKind::Function) && id.depth() == 1 {
            return match id.name() {
                Some("join") => Some(Self::Pair(PairMode::Join)),
                Some("try_join") => Some(Self::Pair(PairMode::TryJoin)),
                _ => None,
            };
        }
        if id.kind() != Some(DefinitionKind::Method) {
            return None;
        }
        let parent = id.parent()?;
        if parent.kind() != Some(DefinitionKind::Impl)
            || parent.depth() != 1
            || parent.name() != Some("")
        {
            return None;
        }
        match (parent.occurrence(), id.name()) {
            (Some(0), Some("spawn")) => Some(Self::Spawn),
            (Some(1), Some("cancel")) => Some(Self::Cancel),
            _ => None,
        }
    }

    pub(super) fn authorizes(self, declaration: &NativeDeclaration) -> bool {
        let function = &declaration.function;
        let signature = &function.signature;
        let signature = Signature {
            params: signature
                .params
                .iter()
                .map(|parameter| parameter.ty.clone())
                .collect(),
            result: signature.return_type.clone(),
        };
        function.host_policy.is_none()
            && declaration.callable_requirements.is_empty()
            && declaration.concrete_result.is_none()
            && self.prepare(&signature).is_some()
    }

    pub(super) fn prepare(self, signature: &Signature) -> Option<PreparedTaskOperation> {
        match (self, signature.params.as_slice()) {
            (Self::Pair(mode), [left, right]) => {
                let plan = PairPlan::new([future_output(left)?, future_output(right)?], mode)?;
                (future_output(&signature.result)? == &plan.output)
                    .then(|| PreparedTaskOperation::Pair(Arc::new(plan)))
            }
            (Self::Spawn, [scope, future]) if *scope == scope_type() => {
                let TyKind::NativeObject(future) = future.kind() else {
                    return None;
                };
                let output = future.single_argument()?;
                if future.declaration != binding::future_declaration()
                    || !future.associated_types.is_empty()
                    || signature.result
                        != binding::result(task_type(output.clone()), spawn_error_type())
                {
                    return None;
                }
                Some(PreparedTaskOperation::Spawn(output.clone()))
            }
            (Self::Cancel, [task]) if signature.result == Ty::builtin(BuiltinType::Unit) => {
                let TyKind::NativeObject(nominal) = task.kind() else {
                    return None;
                };
                (*task == task_type(nominal.single_argument()?.clone()))
                    .then_some(PreparedTaskOperation::Cancel)
            }
            _ => None,
        }
    }
}

/// Prove the actual declarations, independently of the signature identities.
/// The verified Result owner fixes Ok/Err to tags 0/1; the SpawnError provider
/// fixes the three empty error tags even when a caller never matches them.
pub(in crate::kernel) fn valid_task_storage(module: &CompactModule) -> bool {
    if module.identity != *TASK_MODULE {
        return false;
    }
    let [mut task, mut scope, mut error] = [false; 3];
    for item in &module.contract.public_items {
        let PublicItem::Type(ty) = item else { continue };
        match ty.name.as_str() {
            "Task" => {
                task = ty.kind == TypeDefKind::NativeStorage(NativeStorageLayout::Task)
                    && ty.generic_params.len() == 1
            }
            "TaskScope" => {
                scope = ty.kind == TypeDefKind::NativeStorage(NativeStorageLayout::TaskScope)
                    && ty.generic_params.is_empty()
            }
            "SpawnError" => {
                error = ty.kind == TypeDefKind::Enum
                    && ty.generic_params.is_empty()
                    && ty
                        .variants
                        .iter()
                        .map(|variant| variant.name.as_str())
                        .eq(SpawnError::VARIANTS.iter().copied())
                    && ty.variants.iter().all(|variant| {
                        variant.payload.is_empty()
                            && variant.shape.labels().is_none()
                            && !variant.reports_failure
                    })
            }
            _ => {}
        }
    }
    task && scope && error
}
