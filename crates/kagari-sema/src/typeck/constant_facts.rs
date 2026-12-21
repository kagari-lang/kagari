//! Checked constant prerequisites reused by imports and function-body analysis.

use crate::{
    DiagnosticBuffer,
    db::signatures::SignedModule,
    resolver::resolved::ResolvedName,
    semantic::body::ModuleFacts,
    typeck::{
        scalar::ScalarValue,
        table::{BodyCheckResult, TypeTable},
    },
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::definition::DefinitionId,
};
use kagari_hir::{
    collections::HashMap,
    hir::ids::{BodyOwner, ConstId},
};
use kagari_source::diagnostic::Severity;
use kagari_types::ty::Ty;
use std::{ptr, sync::Arc};

/// Facts for one exact source lowering, before checking statics or function bodies.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CheckedConstants {
    pub types: HashMap<ConstId, Ty>,
    pub values: HashMap<ConstId, ScalarValue>,
    pub table: TypeTable,
    pub diagnostics: DiagnosticBuffer,
}

impl CheckedConstants {
    fn is_valid(&self) -> bool {
        !self
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity == Severity::Error)
    }
}

/// Whole-module scalar evaluation, with no source addresses or presentation budget.
#[derive(Debug)]
pub(crate) struct PureConstants {
    valid: bool,
    entries: HashMap<DefinitionId, ConstantValue>,
}

#[derive(Debug)]
struct ConstantValue {
    ty: Option<Ty>,
    value: Option<ScalarValue>,
    body: Option<Arc<BodyCheckResult>>,
}

impl PureConstants {
    pub(crate) fn detach(
        module: &SignedModule,
        checked: &CheckedConstants,
        cancel: &CancellationToken,
    ) -> Result<Option<Self>, Cancelled> {
        let mut entries = HashMap::default();
        let keep_bodies = checked.diagnostics.is_empty()
            && ptr::eq(
                checked.table.signature_facts(),
                module.signatures.facts().signature_facts(),
            );
        for item in &module.lowered.module.headers.consts {
            cancel.check()?;
            let Some(id) = module.declarations.definition(ResolvedName::Const(item.id)) else {
                return Ok(None);
            };
            let payload = ConstantValue {
                ty: checked.types.get(&item.id).cloned(),
                value: checked.values.get(&item.id).cloned(),
                body: keep_bodies
                    .then(|| checked.table.detached_body(BodyOwner::Const(item.id)))
                    .flatten(),
            };
            if entries.insert(id.clone(), payload).is_some() {
                return Ok(None);
            }
        }
        Ok(Some(Self {
            valid: checked.is_valid(),
            entries,
        }))
    }

    /// An importer only needs pure values. Local queries also need matching
    /// body facts and diagnostics; diagnostic-bearing owners are checked anew.
    pub(crate) fn materialize(
        &self,
        module: &SignedModule,
        cancel: &CancellationToken,
    ) -> Result<Option<CheckedConstants>, Cancelled> {
        let lowering = &module.lowered.module;
        if !self.valid || self.entries.len() != lowering.headers.consts.len() {
            return Ok(None);
        }
        let mut table =
            TypeTable::from_signatures(module.signatures.facts().signature_facts.clone());
        let mut types = HashMap::default();
        let mut values = HashMap::default();
        for item in &lowering.headers.consts {
            cancel.check()?;
            let Some(entry) = module
                .declarations
                .definition(ResolvedName::Const(item.id))
                .and_then(|id| self.entries.get(id))
            else {
                return Ok(None);
            };
            let (Some(ty), Some(body)) = (&entry.ty, &entry.body) else {
                return Ok(None);
            };
            if !table.bind_body(
                lowering.nodes.arena(),
                BodyOwner::Const(item.id),
                body,
                cancel,
            )? {
                return Ok(None);
            }
            types.insert(item.id, ty.clone());
            if let Some(value) = &entry.value {
                values.insert(item.id, value.clone());
            }
        }
        Ok(Some(CheckedConstants {
            types,
            values,
            table,
            diagnostics: Default::default(),
        }))
    }
}

/// One request's constant providers. Exact source membership is checked by the importer
/// before selecting either route; only the detached route is shared across snapshots.
pub(crate) enum OwnerConstants<'a> {
    Supplied(&'a ModuleFacts),
    Pure(Arc<PureConstants>),
    Current(Arc<CheckedConstants>),
}

impl OwnerConstants<'_> {
    pub(crate) fn value(&self, id: ConstId, definition: &DefinitionId) -> Option<&ScalarValue> {
        let (ty, value) = match self {
            Self::Supplied(owner) => (owner.consts.get(&id)?, owner.const_values.get(&id)?),
            Self::Pure(owner) if owner.valid => {
                let entry = owner.entries.get(definition)?;
                (entry.ty.as_ref()?, entry.value.as_ref()?)
            }
            Self::Current(owner) if owner.is_valid() => {
                (owner.types.get(&id)?, owner.values.get(&id)?)
            }
            _ => return None,
        };
        // Evaluation may retain recovery facts even when no error was emitted.
        (*ty == value.ty()).then_some(value)
    }
}
