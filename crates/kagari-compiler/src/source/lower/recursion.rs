//! The authored recursion scopes shared by concrete call descendants.

use crate::source::lower::{MirLoweringError, instances::InstancePlanner};
use kagari_base::{
    identity::{ModuleIdentity, definition::DefinitionId, references::DefinitionReferenceError},
    span::Span,
};
use kagari_exec::exec_types::ConcreteFunctionIdentity;
use kagari_types::ty::Ty;
use rpds::HashTrieMapSync;
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

pub(super) const MAX_RECURSIVE_APPLICATIONS: usize = 1_024;

#[derive(Clone, Default)]
pub(crate) struct CallAncestry {
    // An ordinary non-generic call path needs no map or allocation.
    // The first active occurrence of each declaration owns a counter shared by
    // its descendants. Inserting a later independent root creates a new one.
    scopes: Option<HashTrieMapSync<DefinitionId, Arc<AtomicUsize>>>,
}

impl CallAncestry {
    pub(super) fn is_empty(&self) -> bool {
        self.scopes.is_none()
    }

    pub(super) fn enter(&mut self, declaration: &DefinitionId) {
        let scopes = self.scopes.get_or_insert_with(HashTrieMapSync::new_sync);
        if !scopes.contains_key(declaration) {
            scopes.insert_mut(declaration.clone(), Arc::new(AtomicUsize::new(1)));
        }
    }

    /// Charge only an application that passed exact-key deduplication.
    pub(super) fn admit(&self, declaration: &DefinitionId) -> bool {
        let Some(scope) = self
            .scopes
            .as_ref()
            .and_then(|scopes| scopes.get(declaration))
        else {
            return true;
        };
        scope
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                (used < MAX_RECURSIVE_APPLICATIONS).then_some(used + 1)
            })
            .is_ok()
    }
}

#[derive(Clone)]
pub(crate) struct ForeignCallOrigin {
    pub(crate) ancestry: CallAncestry,
    pub(crate) module: ModuleIdentity,
    pub(crate) span: Span,
}

pub(crate) type ForeignCallOrigins = HashMap<ConcreteFunctionIdentity, ForeignCallOrigin>;

impl InstancePlanner<'_> {
    pub(super) fn record_foreign_origin(
        &mut self,
        declaration: &DefinitionId,
        arguments: &[Ty],
        span: Span,
    ) -> Result<(), MirLoweringError> {
        if arguments.is_empty() || self.ancestry.is_empty() {
            return Ok(());
        }
        let (Some(calls), Some(module)) = (&mut self.foreign_calls, &self.span_origin) else {
            return Ok(());
        };
        calls
            .try_reserve(1)
            .map_err(|_| DefinitionReferenceError::LimitExceeded)?;
        calls
            .entry(ConcreteFunctionIdentity {
                generated: None,
                declaration: declaration.clone(),
                arguments: arguments.to_vec(),
            })
            .or_insert_with(|| ForeignCallOrigin {
                ancestry: self.ancestry.clone(),
                module: module.clone(),
                span,
            });
        Ok(())
    }
}
