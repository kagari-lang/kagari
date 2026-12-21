//! Hover presentation from the exact token and its checked source context.

mod authored;
#[cfg(test)]
mod tests;

use crate::{
    AnalyzerQueries,
    documentation::{implementation_header, predicate_mentions},
    file::{FileQueries, SelectedBody},
    snapshot::CursorTarget,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, definition::DefinitionId},
    span::Span,
};
use kagari_hir::imports::{NamespaceId, ResolvedTarget};
use kagari_sema::{
    aggregates::implementations::ImplementationSignature,
    analysis::error::AnalysisError,
    callable::CallableSignature,
    db::{ModuleView, ProjectView},
    declarations::{Declaration, DeclarationId},
    resolver::resolved::ResolvedName,
};
use kagari_source::identity::{FileId, FileSpan};
use kagari_syntax::{
    ast::{module::ModuleSyntax, visit::NodeRef},
    token::TokenKind,
};
use kagari_types::{
    names::NameNamespace,
    ty::{Ty, TyKind},
};
use std::collections::HashSet;

/// Markdown and exact physical token range for a hover response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HoverInfo {
    /// Half-open UTF-8 byte range in the queried source, not the declaration.
    pub range: Span,
    /// Fenced Kagari type or declaration text followed by any authored documentation.
    pub markdown: String,
    /// Physical declaration site when available; module hovers carry the module's content range.
    pub declaration: Option<FileSpan>,
    ty: Option<Ty>,
}

/// Returns hover content for a physical UTF-8 byte offset in this project view.
/// Trivia and punctuation do not inherit the type of an enclosing expression.
pub fn hover_at(
    view: &ProjectView,
    file: FileId,
    offset: usize,
    cancel: &CancellationToken,
) -> Result<Option<HoverInfo>, AnalysisError> {
    cancel.check()?;
    let queries = view.queries();
    let Some(module) = queries.analysis_at(file, offset) else {
        return Ok(None);
    };
    let syntax = module.syntax();
    let Some(range) = token_range(&syntax, offset, cancel)? else {
        return Ok(None);
    };
    let offset = range.start;
    let selected = SelectedBody::at(module, offset, cancel)?;
    let query = selected.as_ref().map(|body| body.queries(cancel));
    let target = queries.cursor_target(module, query.as_ref(), offset, cancel)?;
    if let Some(CursorTarget::Derived(declaration, implementation, supplier)) = &target {
        // An inferred receiver can be private even though its method is callable.
        let (TyKind::Struct(owner) | TyKind::Enum(owner)) = implementation.for_type.kind() else {
            unreachable!("checked derive receiver")
        };
        let mut header =
            derived_headers(module, &[*implementation], Some(&owner.declaration), cancel)?;
        let mut docs = String::new();
        if matches!(&supplier.id, DeclarationId::Definition(id) if id.kind() == Some(DefinitionKind::Method))
            && let Some(source) = authored::at(&queries, supplier, cancel)?
        {
            if !header.is_empty() {
                header.push('\n');
            }
            header.push_str(&source.header);
            docs = source.docs;
        }
        return Ok(Some(HoverInfo {
            range,
            markdown: markdown(Some(&header), None, &docs),
            declaration: declaration.source_location(),
            ty: None,
        }));
    }
    if let Some(CursorTarget::Parameter(site)) = &target {
        let parameter = site.parameter;
        let ty = (!parameter.ty.is_unresolved()).then(|| parameter.ty.clone());
        let label = if let Some(ty) = &ty {
            let declarations = module.signature_declarations(cancel)?;
            format!("{}: {}", parameter.name, declarations.display_type(ty))
        } else {
            parameter.name.clone()
        };
        cancel.check()?;
        return Ok(Some(HoverInfo {
            range,
            markdown: code_block(&label),
            declaration: Some(site.origin),
            ty,
        }));
    }
    let declaration = match target.as_ref() {
        Some(CursorTarget::Declaration(declaration)) => Some(declaration),
        _ => None,
    };
    if declaration.is_none()
        || declaration.is_some_and(|declaration| {
            matches!(&declaration.id, DeclarationId::Definition(id) if id.kind() == Some(DefinitionKind::Module))
        })
    {
        let docs = match target.as_ref() {
            Some(CursorTarget::Namespace(NamespaceId::Module(unit))) => view.module_graph().catalog
                .module_for_unit(unit).and_then(|identity| queries.module_documentation(identity)),
            _ => None,
        }.or_else(|| {
            let name = &syntax.source().text()[range.start..range.end];
            // A module header is a declaration, not a use in the navigation index.
            let declaration = declaration?;
            (declaration.origin == syntax.source().span(range)?).then_some(())?;
            queries.module_documentation(&module.identity().child(name).ok()?)
        });
        if let Some(docs) = docs {
            cancel.check()?;
            return Ok(Some(HoverInfo {
                range,
                markdown: markdown(Some(&format!("mod {}", docs.module)), None, &docs.documentation),
                declaration: Some(docs.location),
                ty: None,
            }));
        }
    }
    let mut declaration = declaration;
    let mut authored = if let Some(declaration) = declaration {
        authored::at(&queries, declaration, cancel)?
    } else {
        None
    };
    if let Some(text) = &mut authored
        && let Some(DeclarationId::Definition(id)) = declaration.map(|decl| &decl.id)
        && matches!(
            id.kind(),
            Some(DefinitionKind::Struct | DefinitionKind::Enum)
        )
    {
        let headers = queries.derived_implementations(id, cancel)?;
        if !headers.is_empty() {
            text.header.push('\n');
            text.header
                .push_str(&derived_headers(module, &headers, None, cancel)?);
        }
    }
    if authored.is_none()
        && declaration.is_none_or(is_callable)
        && let Some(file) = query.as_ref()
        && let Some(function) = file.source_function_at(offset)
        && declaration.is_none_or(|declaration| declaration.id == function.site.id)
    {
        if declaration.is_none() {
            authored = authored::at(&queries, function.site, cancel)?;
        }
        declaration = Some(function.site);
        authored.get_or_insert_with(|| checked_header(file, function.signature));
    }
    // Unmaterialized named callees may have only the enclosing call's result
    // type at this offset (which can itself be callable). Show their signature.
    let ty = if declaration.is_some_and(is_callable) {
        None
    } else {
        let ty = if let Some(file) = &query {
            file.type_at(offset)
        } else {
            queries.signature_type_at(module, offset, cancel)?
        }
        .filter(|ty| !ty.is_unresolved());
        if let Some(declaration) = declaration
            && matches!(declaration.id, DeclarationId::Binding(_))
            && (ty.is_none() || syntax.source().span(range) == Some(declaration.origin))
            && let Some(file) = &query
        {
            binding_type(file, declaration, cancel)?
                .filter(|ty| !ty.is_unresolved())
                .or(ty)
        } else {
            ty
        }
    };
    let type_label = if let Some(ty) = ty.as_ref() {
        let declarations = match &query {
            Some(file) => file.facts().declarations,
            None => module.signature_declarations(cancel)?,
        };
        let label = declarations.display_type(ty);
        Some(match declaration {
            Some(declaration) if matches!(declaration.id, DeclarationId::Binding(_)) => {
                format!("{}: {label}", declaration.name)
            }
            _ => label,
        })
    } else {
        None
    };
    let mut header = authored.as_ref().map(|source| source.header.as_str());
    if header.is_none() && type_label.is_none() {
        header = declaration.map(|declaration| declaration.name.as_str());
    }
    cancel.check()?;
    if header.is_none() && type_label.is_none() {
        return Ok(None);
    }
    let docs = authored.as_ref().map_or("", |source| source.docs.as_str());
    Ok(Some(HoverInfo {
        range,
        markdown: markdown(header, type_label.as_deref(), docs),
        declaration: declaration.and_then(|declaration| declaration.source_location()),
        ty,
    }))
}

/// A public type in a private module needs an accessible path. Resolve any
/// remaining foreign identities in one namespace walk across all headers.
fn derived_headers(
    module: ModuleView<'_>,
    headers: &[&ImplementationSignature],
    inferred: Option<&DefinitionId>,
    cancel: &CancellationToken,
) -> Result<String, Cancelled> {
    let names = module.names();
    let scope = &names.imports.scope;
    let mut hidden = HashSet::new();
    if let Some(receiver) = inferred
        && receiver.module() != module.identity()
    {
        hidden.insert(receiver.clone());
    }
    for header in headers {
        predicate_mentions(header, |id| {
            // The request itself already identifies the checked Core supplier.
            if id.module() != module.identity() && id != &header.trait_type.declaration {
                hidden.insert(id.clone());
            }
            false
        });
    }
    hidden.retain(|id| {
        let binding = id
            .name()
            .and_then(|name| scope.lookup(name, NameNamespace::Type)?.target());
        !matches!(binding, Some(ResolvedTarget::Source(source))
            if names.catalog.source_definition(&source) == Some(id))
    });
    // Qualified paths and aliases in this module have already passed lookup.
    // They need not introduce a binding with the definition's own spelling.
    if !hidden.is_empty() {
        for source in names.imports.foreign_sources() {
            cancel.check()?;
            if let Some(id) = names.catalog.source_definition(&source) {
                hidden.remove(id);
                if hidden.is_empty() {
                    break;
                }
            }
        }
    }
    if !hidden.is_empty() {
        names.catalog.any_exposed_type_definition(
            scope,
            |id| {
                hidden.remove(id);
                hidden.is_empty()
            },
            cancel,
        )?;
    }
    if inferred.is_some_and(|receiver| hidden.contains(receiver)) {
        return Ok(String::new());
    }
    let mut text = String::new();
    for header in headers {
        cancel.check()?;
        if !text.is_empty() {
            text.push('\n');
        }
        let redact = !hidden.is_empty() && predicate_mentions(header, |id| hidden.contains(id));
        text.push_str(&implementation_header(header, redact));
    }
    Ok(text)
}

fn is_callable(declaration: &Declaration) -> bool {
    matches!(&declaration.id, DeclarationId::Definition(id) if matches!(id.kind(), Some(DefinitionKind::Function | DefinitionKind::Method)))
}

fn checked_header(
    file: &FileQueries<'_>,
    signature: &impl CallableSignature,
) -> authored::DeclarationText {
    let types = file.facts().declarations;
    let params = signature
        .parameters()
        .map(|(name, ty)| format!("{name}: {}", types.display_type(ty)))
        .collect::<Vec<_>>()
        .join(", ");
    authored::DeclarationText {
        header: format!(
            "fn {}({params}) -> {}",
            signature.name(),
            types.display_type(signature.return_type())
        ),
        docs: String::new(),
    }
}

fn binding_type(
    file: &FileQueries<'_>,
    declaration: &Declaration,
    cancel: &CancellationToken,
) -> Result<Option<Ty>, Cancelled> {
    let facts = file.facts();
    for binding in facts.names.bindings() {
        cancel.check()?;
        if facts.declarations.target(binding.resolved.clone()) != Some(declaration) {
            continue;
        }
        return Ok(match binding.resolved {
            ResolvedName::Local(id) => facts.typed.type_table().local_type(id),
            ResolvedName::Param(id) => facts
                .typed
                .signatures()
                .parameter(id)
                .map(|param| param.ty.clone()),
            _ => None,
        });
    }
    Ok(None)
}

fn token_range(
    syntax: &ModuleSyntax,
    offset: usize,
    cancel: &CancellationToken,
) -> Result<Option<Span>, Cancelled> {
    let root = NodeRef::ModuleBody(syntax.body());
    let mut tokens = root.tokens();
    // Token order is physical source order. Search indices without re-lexing
    // the file or scanning already preceding tokens on every cursor request.
    let mut low = 0;
    let mut high = tokens.len();
    while low < high {
        cancel.check()?;
        let middle = low + (high - low) / 2;
        let token = root.tokens().nth(middle).expect("in-bounds lexical token");
        if token.span().end <= offset {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    let token = tokens.nth(low).filter(|token| {
        token.span().start <= offset
            && matches!(
                token.lexical_kind(),
                TokenKind::Ident
                    | TokenKind::SelfKw
                    | TokenKind::SelfTypeKw
                    | TokenKind::SuperKw
                    | TokenKind::CrateKw
                    | TokenKind::Number
                    | TokenKind::Float
                    | TokenKind::TrueKw
                    | TokenKind::FalseKw
                    | TokenKind::String
                    | TokenKind::FormatText
            )
    });
    Ok(token.map(|token| token.span()))
}

fn markdown(header: Option<&str>, ty: Option<&str>, docs: &str) -> String {
    let mut parts = header
        .into_iter()
        .chain(ty)
        .map(code_block)
        .collect::<Vec<_>>();
    if !docs.is_empty() {
        parts.push(docs.to_owned());
    }
    parts.join("\n\n")
}

fn code_block(source: &str) -> String {
    let longest = source.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(3.max(longest + 1));
    format!("{fence}kgr\n{source}\n{fence}")
}
