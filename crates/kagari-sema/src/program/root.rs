//! Semantic completion for one selected root, independent of diagnostic projection.

use super::{
    ProgramCheckError, ProgramDiagnostic, ProgramExports, RootCheck, RootScope, RootVerdict,
    preparation_error,
};
use crate::{
    AnalysisResult, AnalyzedModule,
    analysis::error::AnalysisError,
    db::{ModuleDemand, ProjectView},
};
use kagari_base::{cancellation::CancellationToken, observe};
use kagari_hir::{collections::HashSet, imports::ModuleOrderError};
use kagari_source::{
    diagnostic::Diagnostic,
    identity::{FileId, Revision},
};
use std::{num::NonZeroUsize, sync::Arc};

#[cfg(test)]
mod tests;

impl ProjectView {
    /// Finish checking every participating module for `root`, including
    /// uncalled bodies. A zero count means the semantic check is clean.
    /// Compilation still requires [Self::check_program] and its export checks.
    ///
    /// Invalid imports reject the root at graph selection. Missing inputs,
    /// inconsistent evidence, preparation failure and cancellation return
    /// [ProgramCheckError] without publishing a verdict.
    pub fn check_root(
        &self,
        root: FileId,
        cancel: &CancellationToken,
    ) -> Result<RootVerdict, ProgramCheckError> {
        cancel.check().map_err(|_| ProgramCheckError::Cancelled)?;
        let _stage = observe::span("sema.check_root");
        let _claim = self.claim_root(cancel).map_err(preparation_error)?;
        let check = self.root_check();
        let verdict = |errors| RootVerdict {
            root,
            revision: self.revision(),
            errors,
        };
        if let Some(scope) = check.completed.get()
            && scope.root == root
        {
            return Ok(verdict(scope.errors));
        }
        let pending = check
            .pending
            .as_ref()
            .filter(|(scope, _)| scope.root == root);
        let (members, ordered) = if let Some((prior, changed)) = pending {
            (
                Arc::clone(&prior.members),
                changed.iter().copied().collect::<Vec<_>>(),
            )
        } else {
            let order = match self.program_order(root, cancel) {
                Err(ProgramCheckError::Graph(ModuleOrderError::InvalidImports(identity))) => {
                    let node = self.module_graph().node(&identity).expect("rejected node");
                    cancel.check().map_err(|_| ProgramCheckError::Cancelled)?;
                    return Ok(verdict(node.imports.diagnostics.len()));
                }
                other => other?,
            };
            let mut members = HashSet::default();
            let mut files = Vec::with_capacity(order.len());
            for identity in order {
                cancel.check().map_err(|_| ProgramCheckError::Cancelled)?;
                let id = self
                    .module_graph()
                    .node(&identity)
                    .expect("ordered node")
                    .file;
                files.push(id);
                members.insert(id);
            }
            (Arc::new(members), files)
        };
        observe::count("sema.root_visits", ordered.len());
        let (mut errors, mut errors_by_file) = pending
            .map(|(scope, _)| (scope.errors, scope.errors_by_file.clone()))
            .unwrap_or_default();
        self.visit_checked(
            &ordered,
            NonZeroUsize::MIN,
            cancel,
            |n: &mut usize, _, _, _| *n += 1,
            |id, found| {
                if found != 0 {
                    errors += found;
                    errors_by_file.insert_mut(id, found);
                }
            },
        )?;
        cancel.check().map_err(|_| ProgramCheckError::Cancelled)?;
        if check.pending.is_none() || pending.is_some() {
            let _ = check.completed.set(RootScope {
                root,
                members,
                errors,
                errors_by_file,
            });
        }
        Ok(verdict(errors))
    }

    /// Check the selected program including its public exports, returning
    /// ordinary diagnostics without retaining per-expression results.
    pub fn check_diagnostics(
        &self,
        root: FileId,
        jobs: NonZeroUsize,
        cancel: &CancellationToken,
    ) -> Result<(), ProgramCheckError> {
        let _stage = observe::span("sema.program");
        let order = self.program_order(root, cancel)?;
        let mut ordered = Vec::with_capacity(order.len());
        for identity in order {
            cancel.check().map_err(|_| ProgramCheckError::Cancelled)?;
            ordered.push(
                self.module_graph()
                    .node(&identity)
                    .expect("ordered node")
                    .file,
            );
        }
        let mut diagnostics = Vec::new();
        let mut members = HashSet::default();
        self.visit_checked(
            &ordered,
            jobs,
            cancel,
            |items: &mut Vec<_>, file, revision, diagnostic| {
                items.push(ProgramDiagnostic {
                    file,
                    revision,
                    diagnostic: diagnostic.clone(),
                });
            },
            |id, items| {
                members.insert(id);
                diagnostics.extend(items);
            },
        )?;
        if !diagnostics.is_empty() {
            return Err(ProgramCheckError::Diagnostics(diagnostics));
        }
        ProgramExports::collect(self, root, |id| members.contains(&id), None, cancel)?;
        Ok(())
    }

    fn visit_checked<T: Default + Send>(
        &self,
        ordered: &[FileId],
        jobs: NonZeroUsize,
        cancel: &CancellationToken,
        report: impl Fn(&mut T, FileId, Revision, &Diagnostic) + Sync,
        mut consume: impl FnMut(FileId, T),
    ) -> Result<(), ProgramCheckError> {
        let mut physical = HashSet::default();
        let mut include_source = HashSet::default();
        for &id in ordered {
            cancel.check().map_err(|_| ProgramCheckError::Cancelled)?;
            let file = self.module(id).ok_or(ProgramCheckError::MissingFile(id))?;
            if physical.insert((file.source().origin_id(), file.source().revision())) {
                include_source.insert(id);
            }
        }
        let collect = |id, result: &AnalysisResult<AnalyzedModule>| {
            let file = self.module(id).ok_or(ProgramCheckError::MissingFile(id))?;
            let node = self
                .module_graph()
                .node(file.identity())
                .ok_or(ProgramCheckError::InvalidSourceUnit(id))?;
            let mut found = T::default();
            self.checked_member(
                node,
                result,
                include_source.contains(&id),
                cancel,
                |file, revision, diagnostic| report(&mut found, file, revision, diagnostic),
            )?;
            Ok::<_, ProgramCheckError>(found)
        };
        let mut staged = self
            .check_unopened(
                ModuleDemand::Analysis,
                ordered.iter().copied(),
                jobs,
                cancel,
                |id, result| collect(id, &result),
            )
            .map_err(preparation_error)?;
        for &id in ordered {
            cancel.check().map_err(|_| ProgramCheckError::Cancelled)?;
            let found = match staged.remove(&id) {
                Some(result) => result?,
                None => collect(
                    id,
                    self.module(id)
                        .expect("selected member")
                        .checked_analysis()
                        .expect("checked member"),
                )?,
            };
            consume(id, found);
        }
        cancel.check().map_err(|_| ProgramCheckError::Cancelled)
    }

    /// For verified replacements with unchanged participation. Supply all
    /// replaced logical views and any consumers whose verdict may change.
    pub(crate) fn root_check_after_edit(
        &self,
        files: impl IntoIterator<Item = FileId>,
        cancel: &CancellationToken,
    ) -> Result<RootCheck, AnalysisError> {
        cancel.check()?;
        let check = self.root_check();
        let (mut scope, mut changed) = if let Some(completed) = check.completed.get() {
            (completed.clone(), Default::default())
        } else if let Some(pending) = &check.pending {
            pending.clone()
        } else {
            return Ok(RootCheck::default());
        };
        // Independently supplied inline views can share a physical origin
        // without sharing the edited parse.
        for id in files {
            cancel.check()?;
            if scope.members.contains(&id) {
                changed.insert_mut(id);
                if let Some(&count) = scope.errors_by_file.get(&id) {
                    scope.errors -= count;
                    scope.errors_by_file.remove_mut(&id);
                }
            }
        }
        Ok(RootCheck {
            pending: Some((scope, changed)),
            ..RootCheck::default()
        })
    }
}
