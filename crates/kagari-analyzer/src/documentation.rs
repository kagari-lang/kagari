use crate::snapshot::{CursorTarget, SnapshotQueries};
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

/// The named definition rendered by this component of a diagnostic type.
pub(crate) fn type_definition(ty: &Ty) -> Option<&DefinitionId> {
    match ty.kind() {
        TyKind::Struct(n)
        | TyKind::ValueStruct(n)
        | TyKind::Enum(n)
        | TyKind::Trait(n)
        | TyKind::NativeObject(n)
        | TyKind::Host(n) => Some(&n.declaration),
        TyKind::Projection { interface, .. } => Some(&interface.declaration),
        _ => None,
    }
}

/// Check only declarations that appear in a rendered condition, including nested arguments.
pub(crate) fn predicate_mentions(
    implementation: &ImplementationSignature,
    mut matches: impl FnMut(&DefinitionId) -> bool,
) -> bool {
    implementation.bounds.iter().any(|(subject, bounds)| {
        !bounds.is_empty()
            && (subject.any_component(|ty| type_definition(ty).is_some_and(&mut matches))
                || bounds.iter().any(|bound| {
                    matches(&bound.declaration)
                        || bound
                            .arguments
                            .iter()
                            .chain(bound.associated_types.values())
                            .any(|ty| {
                                ty.any_component(|part| {
                                    type_definition(part).is_some_and(&mut matches)
                                })
                            })
                }))
    })
}

/// Render a checked header without expanding fields or inventing a method body.
pub(crate) fn implementation_header(
    implementation: &ImplementationSignature,
    hide_predicates: bool,
) -> String {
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
    if hide_predicates {
        header.push_str(" where …");
        return header;
    }
    let mut predicates = Vec::new();
    for (subject, bounds) in &implementation.bounds {
        if bounds.is_empty() {
            continue;
        }
        let mut names = Vec::new();
        for bound in bounds {
            let ty = Ty::interface(bound.clone());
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

    /// Read Markdown for an authored declaration or a generated method's request.
    ///
    /// The caller supplies the logical owner to retain copied-source mappings and
    /// to distinguish the same physical file mounted under different module names.
    /// Follow a generated method to its Core declaration. Return no text for
    /// unrelated sites and propagate analysis and cancellation errors.
    pub fn declaration_markdown(
        &self,
        owner: &ModuleIdentity,
        origin: FileSpan,
        cancel: &CancellationToken,
    ) -> Result<Option<String>, AnalysisError> {
        cancel.check()?;
        let Some(module) = self.analysis.module_by_identity(owner) else {
            return Ok(None);
        };
        let Some(range) = module.source().local_range(origin) else {
            return Ok(None);
        };
        let (module, range) = if let Some((id, request)) = Self::request_at(module, range.start)
            && request.site == range
        {
            let catalog = self.analysis.aggregates(cancel)?.scope(cancel)?;
            let Some(method) = catalog
                .implementation_signature(id)
                .and_then(|header| header.methods.keys().next())
                .and_then(|slot| catalog.trait_method(slot))
            else {
                return Ok(None);
            };
            let Some(supplier) = self.analysis.module_by_identity(method.id.module()) else {
                return Ok(None);
            };
            let Some(range) = supplier.source().local_range(method.declaration.origin) else {
                return Ok(None);
            };
            (supplier, range)
        } else {
            (module, range)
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
        // The navigation destination of a generated method is its request.
        // Its authored signature and documentation still belong to Core.
        Ok(match self.target_at(file, offset, cancel)? {
            Some((_, CursorTarget::Derived(_, _, supplier))) => self.documentation(&supplier.id),
            Some((_, CursorTarget::Declaration(declaration))) => {
                self.documentation(&declaration.id)
            }
            _ => None,
        })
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
