//! Authenticated adapters for Core's actor-local scope and Task methods.

use std::sync::Arc;

use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_bytecode::program::{
    CompactModule,
    contract::{ServiceRole, Shape},
};
use kagari_exec::declarations::NativeDeclaration;
use kagari_types::{
    callable::Signature,
    language::binding,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use crate::{
    task::{
        pair::{PairMode, PairPlan},
        scope::{SpawnError, TASK_MODULE, scope_type, spawn_error_type, task_type},
    },
    vm::driver::future_output,
};

#[derive(Debug, Clone, Copy)]
pub(crate) enum TaskOperation {
    Spawn,
    Cancel,
    Pair(PairMode),
}

#[derive(Debug, Clone)]
pub(crate) enum PreparedTaskOperation {
    Spawn(Ty),
    Cancel,
    Pair(Arc<PairPlan>),
}

impl TaskOperation {
    pub(crate) fn for_declaration(id: &DefinitionId) -> Option<Self> {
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

/// Generic Task and Future applications are authorized per service row.
/// Spawn writes the three empty error tags directly.
pub(crate) fn valid_task_storage(module: &CompactModule) -> bool {
    if module.identity != *TASK_MODULE {
        return false;
    }
    let scope = scope_type();
    let error = spawn_error_type();
    let mut found_scope = false;
    let mut found_error = false;
    for item in &module.layouts {
        match &item.shape {
            Shape::Service {
                ty,
                role: ServiceRole::Traced,
                binding,
            } if ty == &scope => {
                found_scope = binding.owner == module.identity
                    && binding.symbol == "TaskScope"
                    && binding.arguments.is_empty();
            }
            Shape::Enumeration { layout, units } if item.ty() == error => {
                found_error = units.iter().all(|unit| *unit)
                    && layout
                        .variants
                        .iter()
                        .map(|v| v.declaration.name())
                        .eq(SpawnError::VARIANTS.iter().copied().map(Some));
            }
            _ => {}
        }
    }
    found_scope && found_error
}
