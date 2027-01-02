//! Module resolution for generated calls. Lexical binders belong to the insertion site.

use super::imports;
use crate::file::FileQueries;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_core_source::CORE_PACKAGE_ID;
use kagari_hir::hir::ids::BodyOwner;
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
    declarations::DeclarationId,
};
use kagari_source::identity::FileSpan;
use kagari_types::names::NameNamespace;
use std::collections::HashSet;

pub(super) struct CoreTodo {
    bare: Option<DefinitionId>,
    qualified: Option<DefinitionId>,
}

pub(super) struct CheckedTodo {
    pub call: &'static str,
    pub target: (DefinitionId, FileSpan),
}

impl CoreTodo {
    /// Keep lexical and generic shadowing identical for generated fields and arms.
    pub(super) fn checked<'a>(
        view: &ProjectView,
        file: &FileQueries<'a>,
        occupied: &mut HashSet<&'a str>,
        cancel: &CancellationToken,
    ) -> Result<Option<CheckedTodo>, AnalysisError> {
        if let Some(BodyOwner::Function(id)) = file.body_owner() {
            let Some(function) = file.facts().typed.signatures().function(id) else {
                return Ok(None);
            };
            for parameter in &function.generic_params {
                cancel.check()?;
                occupied.insert(&parameter.name);
            }
        }
        let todo = Self::resolve(file.module, cancel)?;
        let Some((call, id)) = todo.call(|name| occupied.contains(name)) else {
            return Ok(None);
        };
        Ok(view
            .declaration(&DeclarationId::Definition(id.clone()))
            .map(|decl| CheckedTodo {
                call,
                target: (id.clone(), decl.origin),
            }))
    }

    pub(super) fn resolve(
        module: ModuleView<'_>,
        cancel: &CancellationToken,
    ) -> Result<Self, AnalysisError> {
        let resolve = |path| {
            imports::resolve(module, path, NameNamespace::Value, cancel).map(|target| {
                target.filter(|id| {
                    id.module().package().as_str() == CORE_PACKAGE_ID
                        && id.module().segments().eq(["panic"])
                        && id.kind() == Some(DefinitionKind::Function)
                        && id.name() == Some("todo")
                })
            })
        };
        Ok(Self {
            bare: resolve("todo")?,
            qualified: resolve("core::panic::todo")?,
        })
    }

    pub(super) fn call(
        &self,
        shadowed: impl Fn(&str) -> bool,
    ) -> Option<(&'static str, &DefinitionId)> {
        if let Some(id) = &self.bare
            && !shadowed("todo")
        {
            return Some(("todo()", id));
        }
        let id = self.qualified.as_ref()?;
        (!shadowed("core")).then_some(("core::panic::todo()", id))
    }
}
