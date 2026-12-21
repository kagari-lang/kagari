use crate::snapshot::SnapshotQueries;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_hir::imports::{NamespaceId, ResolvedTarget};
use kagari_sema::{
    aggregates::implementations::ImplementationSignature,
    analysis::error::AnalysisError,
    db::ModuleView,
    declarations::{Declaration, DeclarationId},
};
use kagari_source::identity::{FileId, FileSpan};
use kagari_syntax::ast::{borrow::AstNode, module::ModuleSyntax, visit::NodeRef};
use kagari_types::ty::{Ty, TyKind};

pub mod implementations;

#[cfg(test)]
mod tests;

/// Render a checked header without expanding fields or inventing a method body.
pub(crate) fn implementation_header(
    implementation: &ImplementationSignature,
    private: impl Fn(&DefinitionId) -> bool,
) -> String {
    let inaccessible = |ty: &Ty| {
        ty.any_component(|ty| match ty.kind() {
            TyKind::Struct(n)
            | TyKind::Enum(n)
            | TyKind::Trait(n)
            | TyKind::NativeObject(n)
            | TyKind::Host(n) => private(&n.declaration),
            TyKind::Projection { interface, .. } => private(&interface.declaration),
            _ => false,
        })
    };
    let parameters = &implementation.generic_params;
    let display = |ty: &Ty| {
        ty.display_with(&|binder| {
            parameters
                .get(binder.position)
                .filter(|param| &param.identity == binder)
                .map(|param| param.name.as_str())
        })
    };
    let mut header = String::from("impl");
    if !parameters.is_empty() {
        header.push('<');
        header.push_str(
            &parameters
                .iter()
                .map(|param| param.name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        );
        header.push('>');
    }
    header.push(' ');
    header.push_str(&display(&Ty::interface(implementation.trait_type.clone())));
    header.push_str(" for ");
    header.push_str(&display(&implementation.for_type));
    let mut predicates = Vec::new();
    for (subject, bounds) in &implementation.bounds {
        if bounds.is_empty() {
            continue;
        }
        let mut names = Vec::new();
        if inaccessible(subject) {
            header.push_str(" where …");
            return header;
        }
        for bound in bounds {
            let ty = Ty::interface(bound.clone());
            if inaccessible(&ty) {
                header.push_str(" where …");
                return header;
            }
            names.push(display(&ty));
        }
        names.sort_unstable();
        predicates.push(format!("{}: {}", display(subject), names.join(" + ")));
    }
    if !predicates.is_empty() {
        predicates.sort_unstable();
        header.push_str(" where ");
        header.push_str(&predicates.join(", "));
    }
    header
}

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
        let file = self.analysis.module_by_identity(module)?;
        let syntax = file.syntax();
        Some(ModuleDocumentation {
            module: module.clone(),
            location: file.source().span(syntax.content_range()?)?,
            documentation: syntax.module_documentation(),
        })
    }

    /// Reads documentation for an exact declared identity without checking bodies.
    pub fn documentation(&self, id: &DeclarationId) -> Option<DeclarationDocumentation> {
        let owner = match id {
            DeclarationId::Definition(id) | DeclarationId::GenericParameter { owner: id, .. } => {
                id.module()
            }
            DeclarationId::Binding(_) => return None,
        };
        let module = self.analysis.module_by_identity(owner)?;
        declaration_documentation(module, module.declarations().get(id)?)
    }

    /// Reads only Markdown for a known declaration's authored site.
    ///
    /// The caller supplies the logical owner to retain copied-source mappings and
    /// to distinguish the same physical file mounted under different module names.
    /// Returns no text when the site does not identify an authored declaration in
    /// that module. Returns an error if the request was cancelled.
    pub fn declaration_markdown(
        &self,
        owner: &ModuleIdentity,
        origin: FileSpan,
        cancel: &CancellationToken,
    ) -> Result<Option<String>, Cancelled> {
        cancel.check()?;
        let Some(module) = self.analysis.module_by_identity(owner) else {
            return Ok(None);
        };
        let Some(range) = module.source().local_range(origin) else {
            return Ok(None);
        };
        let syntax = module.syntax();
        Ok(declaration_node(&syntax, range, cancel)?.map(|node| node.documentation()))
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
    let node = declaration_node(&syntax, local_range, &CancellationToken::default()).ok()??;
    let documentation = node.documentation();
    let written_signature = node.text().to_owned();
    Some(DeclarationDocumentation {
        declaration: declaration.clone(),
        documentation,
        written_signature,
    })
}

fn declaration_node<'a>(
    syntax: &'a ModuleSyntax,
    range: Span,
    cancel: &CancellationToken,
) -> Result<Option<NodeRef<'a>>, Cancelled> {
    let mut found = None;
    syntax.visit_owned(&mut |node| {
        if found.is_some() || cancel.check().is_err() {
            return false;
        }
        let body = node.body_span();
        if range.start < body.start || range.end > body.end {
            return false;
        }
        if node
            .declaration_name()
            .is_some_and(|name| name.body_span() == range)
        {
            found = Some(node);
            return false;
        }
        true
    });
    cancel.check()?;
    Ok(found)
}
