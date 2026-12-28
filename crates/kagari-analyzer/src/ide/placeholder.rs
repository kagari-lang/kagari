//! Module resolution for generated calls. Lexical binders belong to the insertion site.

use super::imports;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_core_source::CORE_PACKAGE_ID;
use kagari_sema::{analysis::error::AnalysisError, db::ModuleView};
use kagari_types::names::NameNamespace;

pub(super) struct CoreTodo {
    bare: Option<DefinitionId>,
    qualified: Option<DefinitionId>,
}

impl CoreTodo {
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
