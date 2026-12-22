//! Semantic completion for one selected root, independent of diagnostic projection.

use super::{ProgramCheckError, RootCheck, RootScope, RootVerdict, preparation_error};
use crate::{AnalysisResult, AnalyzedModule, analysis::error::AnalysisError, db::ProjectView};
use kagari_base::{cancellation::CancellationToken, observe};
use kagari_hir::{
    collections::{HashMap, HashSet},
    imports::ModuleOrderError,
};
use kagari_source::identity::FileId;
use std::sync::Arc;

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
        let mut physical = HashSet::default();
        let mut include_source = HashSet::default();
        let (members, ordered) = if let Some((prior, changed)) = pending {
            let mut files = changed.iter().copied().collect::<Vec<_>>();
            files.sort_unstable();
            (Arc::clone(&prior.members), files)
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
        for &id in &ordered {
            cancel.check().map_err(|_| ProgramCheckError::Cancelled)?;
            let file = self.module(id).ok_or(ProgramCheckError::MissingFile(id))?;
            if physical.insert((file.source().origin_id(), file.source().revision())) {
                include_source.insert(id);
            }
        }
        let count = |id, result: &AnalysisResult<AnalyzedModule>| {
            let file = self.module(id).ok_or(ProgramCheckError::MissingFile(id))?;
            let node = self
                .module_graph()
                .node(file.identity())
                .ok_or(ProgramCheckError::InvalidSourceUnit(id))?;
            let mut found = 0;
            self.checked_member(
                node,
                result,
                include_source.contains(&id),
                cancel,
                |_, _, _| found += 1,
            )?;
            Ok::<_, ProgramCheckError>(found)
        };
        let mut staged = self
            .check_unopened(ordered.iter().copied(), cancel, |id, result| {
                count(id, &result)
            })
            .map_err(preparation_error)?;
        let (mut errors, mut errors_by_file) = pending
            .map(|(scope, _)| (scope.errors, Arc::clone(&scope.errors_by_file)))
            .unwrap_or_else(|| (0, Arc::new(HashMap::default())));
        for id in ordered {
            cancel.check().map_err(|_| ProgramCheckError::Cancelled)?;
            let found = match staged.remove(&id) {
                Some(result) => result?,
                None => count(
                    id,
                    self.module(id)
                        .expect("selected member")
                        .checked_analysis()
                        .expect("checked member"),
                )?,
            };
            if found != 0 {
                errors += found;
                *Arc::make_mut(&mut errors_by_file).entry(id).or_default() += found;
            }
        }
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

    /// Only for a verified body-only replacement of one physical file with
    /// unchanged participation. Supply all of its logical views together.
    pub(crate) fn root_check_after_edit(
        &self,
        files: impl IntoIterator<Item = FileId>,
        cancel: &CancellationToken,
    ) -> Result<RootCheck, AnalysisError> {
        cancel.check()?;
        let check = self.root_check();
        let (mut scope, mut changed) = if let Some(completed) = check.completed.get() {
            (completed.clone(), HashSet::default())
        } else if let Some(pending) = &check.pending {
            pending.clone()
        } else {
            return Ok(RootCheck::default());
        };
        // Independently supplied inline views can share a physical origin
        // without sharing the edited parse.
        for id in files {
            cancel.check()?;
            if scope.members.contains(&id)
                && changed.insert(id)
                && let Some(&count) = scope.errors_by_file.get(&id)
            {
                scope.errors -= count;
                Arc::make_mut(&mut scope.errors_by_file).remove(&id);
            }
        }
        Ok(RootCheck {
            pending: Some((scope, changed)),
            ..RootCheck::default()
        })
    }
}
