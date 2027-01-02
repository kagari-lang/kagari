//! Mandatory containment follows value fields, never the complete type argument tree.

use super::SignedModule;
use crate::aggregates::{
    AggregateCatalog, CatalogView, FieldSignature, StructSignature,
    implementations::{
        ImplementationSearchContext, ImplementationSearchError, ImplementationSearchLimits,
    },
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::definition::DefinitionId,
};
use kagari_hir::collections::{HashMap, HashSet};
use kagari_source::{
    diagnostic::{Diagnostic, DiagnosticKind},
    identity::FileId,
};
use kagari_types::ty::{Ty, TyKind};
use std::{
    collections::{BTreeMap, BTreeSet},
    slice,
};

struct Frame<'a> {
    owner: &'a StructSignature,
    fields: slice::Iter<'a, FieldSignature>,
    pending: Vec<Ty>,
    stored: BTreeSet<usize>,
    reported: bool,
}

impl<'a> Frame<'a> {
    fn new(owner: &'a StructSignature) -> Self {
        Self {
            owner,
            fields: owner.fields.iter(),
            pending: Vec::new(),
            stored: BTreeSet::new(),
            reported: false,
        }
    }

    fn next(&mut self) -> Option<Ty> {
        self.pending
            .pop()
            .or_else(|| self.fields.next().map(|field| field.ty.clone()))
    }

    fn project(
        &mut self,
        ty: &Ty,
        aggregates: &AggregateCatalog,
        cancel: &CancellationToken,
    ) -> Result<(), ImplementationSearchError> {
        // An imported declaration must see its own implementations.
        let catalog = aggregates
            .for_module(self.owner.id.module(), cancel)
            .map_err(|_| ImplementationSearchError::Cancelled)?;
        let visible = catalog
            .scope(cancel)
            .map_err(|_| ImplementationSearchError::Cancelled)?;
        let output = visible.normalize_application(
            ty,
            ImplementationSearchContext {
                assumptions: &self.owner.bounds,
                limits: ImplementationSearchLimits::PROOF,
                cancel,
            },
        )?;
        // Specialization checks symbolic outputs after substitution.
        if !matches!(output.kind(), TyKind::Projection { .. }) {
            self.pending.push(output);
        }
        Ok(())
    }
}

// An active declaration has no summary yet. A finished one contributes
// only its stored parameters, once each, regardless of the number of
// paths to them. Thus Wrap<Wrap<T>> peels off one argument at a time,
// while Grow<T> storing Grow<[T]> fails without expanding anything.
pub(super) fn validate(
    aggregates: &AggregateCatalog,
    workspace: &CatalogView<'_>,
    files: &mut BTreeMap<FileId, SignedModule>,
    needs_validation: &HashSet<FileId>,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    let mut summaries: HashMap<&DefinitionId, Option<BTreeSet<usize>>> = HashMap::default();
    let mut stack = Vec::new();
    let mut errors = Vec::new();
    let roots = files
        .iter()
        .filter(|(id, _)| needs_validation.contains(*id))
        .flat_map(|(_, file)| workspace.structures_in(file.source().module_identity()));
    for root in roots {
        cancel.check()?;
        if !root.is_value || summaries.contains_key(&root.id) {
            continue;
        }
        summaries.insert(&root.id, None);
        stack.push(Frame::new(root));
        while let Some(frame) = stack.last_mut() {
            cancel.check()?;
            let Some(ty) = frame.next() else {
                let finished = stack.pop().expect("active value declaration");
                summaries.insert(&finished.owner.id, Some(finished.stored));
                continue;
            };
            let owner = frame.owner;
            match ty.kind() {
                TyKind::Parameter(parameter) => {
                    frame.stored.insert(parameter.position);
                }
                TyKind::Tuple(fields) => frame.pending.extend(fields.iter().rev().cloned()),
                TyKind::Projection { .. } => match frame.project(&ty, aggregates, cancel) {
                    Ok(()) => {}
                    Err(ImplementationSearchError::Cancelled) => return Err(Cancelled),
                    Err(ImplementationSearchError::LimitExceeded) => {
                        errors.push((
                            &owner.declaration,
                            DiagnosticKind::CompileLimitExceeded {
                                resource: "value field projection",
                                limit: ImplementationSearchLimits::PROOF.max_checks,
                            },
                        ));
                    }
                },
                TyKind::ValueStruct(item) => match summaries.get(&item.declaration) {
                    Some(Some(stored)) => {
                        frame.pending.extend(
                            stored
                                .iter()
                                .rev()
                                .filter_map(|&index| item.arguments.get(index).cloned()),
                        );
                    }
                    Some(None) => {
                        if !frame.reported {
                            let error = DiagnosticKind::InvalidValueStruct {
                                name: owner.declaration.name.clone(),
                                reason: "required fields form a value containment cycle",
                            };
                            errors.push((&owner.declaration, error));
                            frame.reported = true;
                        }
                    }
                    None => {
                        if let Some(child) = workspace.structure(&item.declaration) {
                            summaries.insert(&child.id, None);
                            frame.pending.push(ty);
                            stack.push(Frame::new(child));
                        }
                    }
                },
                _ => {}
            }
        }
    }
    for (owner, kind) in errors {
        cancel.check()?;
        files
            .get_mut(&owner.origin.file)
            .expect("source declaration")
            .diagnostics
            .push(Diagnostic::error(kind).with_span(owner.diagnostic_span()));
    }
    Ok(())
}
