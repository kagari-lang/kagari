use crate::snapshot::SnapshotQueries;
use kagari_base::cancellation::CancellationToken;
use kagari_sema::{analysis::error::AnalysisError, db::ModuleView};

use kagari_hir::imports::{NamespaceId, ResolvedTarget};
use kagari_sema::declarations::{Declaration, DeclarationId};
use kagari_syntax::ast::borrow::AstNode;

use {
    kagari_base::identity::ModuleIdentity,
    kagari_source::identity::{FileId, FileSpan},
};

#[cfg(test)]
mod tests;

/// Declaration documentation from the retained source.
/// Checked call signatures are a separate semantic query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclarationDocumentation {
    /// Declaration in the owning snapshot's scoped identity table.
    pub declaration: Declaration,
    /// Attached documentation rendered as Markdown, without inventing source text.
    pub documentation: String,
    /// Authored signature spelling. Checked signatures are available through callable queries.
    pub written_signature: String,
}

/// Module Markdown and its location in this immutable analysis snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleDocumentation {
    /// Logical identity of the documented module.
    pub module: ModuleIdentity,
    /// Exact physical source range of the module contents.
    pub location: FileSpan,
    /// Module-level Markdown extracted from the syntax tree.
    pub documentation: String,
}

impl SnapshotQueries<'_> {
    /// Reads a module's authored documentation without checking signatures or bodies.
    pub fn module_documentation(&self, module: &ModuleIdentity) -> Option<ModuleDocumentation> {
        let file = self
            .analysis
            .module(self.analysis.module_graph().node(module)?.file)?;
        let syntax = file.syntax();
        Some(ModuleDocumentation {
            module: module.clone(),
            location: file.source().span(syntax.content_range()?)?,
            documentation: syntax.module_documentation(),
        })
    }

    /// Reads documentation for an exact declared identity without checking bodies.
    pub fn documentation(&self, id: &DeclarationId) -> Option<DeclarationDocumentation> {
        let declaration = self.analysis.declaration(id)?;
        self.analysis.modules().find_map(|module| {
            module.declarations().get(id)?;
            declaration_documentation(module, declaration)
        })
    }

    /// Resolves a position to a module namespace and reads its documentation.
    pub fn module_documentation_at(
        &self,
        file: FileId,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<ModuleDocumentation>, AnalysisError> {
        let target = self.source_target_at(file, offset, cancel)?;
        let Some(ResolvedTarget::Namespace(NamespaceId::Module(unit))) =
            target.map(|hit| hit.target)
        else {
            return Ok(None);
        };
        Ok(self
            .analysis
            .module_graph()
            .catalog
            .module_for_unit(&unit)
            .and_then(|module| self.module_documentation(module)))
    }

    /// Reads the authored documentation and spelling for a resolved declaration site.
    pub fn documentation_at(
        &self,
        file: FileId,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<DeclarationDocumentation>, AnalysisError> {
        let Some(declaration) = self.definition_at(file, offset, cancel)? else {
            return Ok(None);
        };
        Ok(self.documentation(&declaration.id))
    }
}

fn declaration_documentation(
    module: ModuleView<'_>,
    declaration: &Declaration,
) -> Option<DeclarationDocumentation> {
    let local_range = module
        .source()
        .local_range(declaration.source_location()?)?;
    let syntax = module.syntax();
    let node = syntax.descendants().find(|node| {
        node.declaration_name()
            .is_some_and(|name| name.body_span() == local_range)
    })?;
    let documentation = node.documentation();
    let written_signature = node.text().to_owned();
    Some(DeclarationDocumentation {
        declaration: declaration.clone(),
        documentation,
        written_signature,
    })
}
