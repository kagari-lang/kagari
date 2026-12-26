//! Hover presentation from the exact token and its checked source context.

mod authored;
mod operations;
#[cfg(test)]
mod tests;

use crate::{
    AnalyzerQueries,
    documentation::{implementation_header, predicate_mentions},
    file::{FileFacts, FileQueries, SelectedBody},
    ide::{
        cursor::first_at_or_after,
        imports::module_prefixes,
        signature::semantic,
        visibility::{hidden_types, redacted, retain_hidden},
    },
    snapshot::{CursorTarget, MethodTarget},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_hir::{
    hir::expr::ExprKind,
    imports::{NamespaceId, ResolvedTarget, catalog::LookupContext},
};
use kagari_sema::{
    aggregates::implementations::ImplementationSignature,
    analysis::error::AnalysisError,
    callable::CallableSignature,
    db::{ModuleView, ProjectView},
    declarations::{Declaration, DeclarationId, Declarations},
    resolver::resolved::ResolvedName,
    typeck::scalar::ScalarValue,
};
use kagari_source::identity::{FileId, FileSpan};
use kagari_syntax::{ast::visit::NodeRef, token::TokenKind};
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
    // Identical spelling across workspace roots does not imply identical
    // operands, applied parameter types, results or propagation targets.
    types: Vec<Ty>,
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
    let root = NodeRef::ModuleBody(syntax.body());
    let Some(token) = first_at_or_after(root, offset.saturating_add(1))
        .checked_sub(1)
        .and_then(|index| root.tokens().nth(index))
        .filter(|token| offset < token.span().end && !token.lexical_kind().is_trivia())
    else {
        return Ok(None);
    };
    let range = token.span();
    if !matches!(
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
    ) {
        return operations::at(&queries, module, &syntax, range, cancel);
    }
    let offset = range.start;
    let selected = SelectedBody::at(module, offset, cancel)?;
    let query = selected.as_ref().map(|body| body.queries(cancel));
    let target = queries.cursor_target(
        module,
        query.as_ref(),
        offset,
        MethodTarget::Contract,
        cancel,
    )?;
    if let Some(CursorTarget::Derived(declaration, implementation, supplier)) = &target {
        // An inferred receiver can be private even though its method is callable.
        let (TyKind::Struct(owner) | TyKind::ValueStruct(owner) | TyKind::Enum(owner)) =
            implementation.for_type.kind()
        else {
            unreachable!("checked derive receiver")
        };
        let mut header =
            derived_headers(module, &[*implementation], Some(&owner.declaration), cancel)?;
        let mut docs = String::new();
        if matches!(&supplier.id, DeclarationId::Definition(id) if id.kind() == Some(DefinitionKind::Method))
            && let Some(source) = authored::at(&queries, supplier, module, cancel)?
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
            types: vec![implementation.for_type.clone()],
        }));
    }
    if let Some(CursorTarget::Parameter(site)) = &target {
        let parameter = site.parameter;
        let ty = semantic::has_shape(&parameter.ty).then(|| parameter.ty.clone());
        let label = if let Some(ty) = &ty {
            let label = type_label(module, ty, module.signature_declarations(cancel)?, cancel)?;
            format!("{}: {label}", parameter.name)
        } else {
            parameter.name.clone()
        };
        cancel.check()?;
        return Ok(Some(HoverInfo {
            range,
            markdown: code_block(&label),
            declaration: Some(site.origin),
            types: ty.into_iter().collect(),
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
            let path = module_path(view, module, &docs.module, cancel)?
                .unwrap_or_else(|| token.text().to_owned());
            return Ok(Some(HoverInfo {
                range,
                markdown: markdown(Some(&format!("mod {path}")), None, &docs.documentation),
                declaration: Some(docs.location),
                types: Vec::new(),
            }));
        }
    }
    let mut declaration = declaration;
    let mut authored = if let Some(declaration) = declaration {
        authored::at(&queries, declaration, module, cancel)?
    } else {
        None
    };
    if let Some(text) = &mut authored
        && let Some(DeclarationId::Definition(id)) = declaration.map(|decl| &decl.id)
    {
        match id.kind() {
            Some(DefinitionKind::Struct | DefinitionKind::Enum) => {
                let headers = queries.derived_implementations(id, cancel)?;
                if !headers.is_empty() {
                    text.header.push('\n');
                    text.header
                        .push_str(&derived_headers(module, &headers, None, cancel)?);
                }
            }
            Some(DefinitionKind::Const) => {
                if let Some(value) = constant(view, query.as_ref().map(FileQueries::facts), id) {
                    text.header.push_str(" = ");
                    text.header.push_str(&value);
                }
            }
            _ => {}
        }
    }
    if authored.is_none()
        && declaration.is_none_or(is_callable)
        && let Some(file) = query.as_ref()
        && let Some(function) = file.source_function_at(offset)
        && declaration.is_none_or(|declaration| declaration.id == function.site.id)
    {
        if declaration.is_none() {
            authored = authored::at(&queries, function.site, module, cancel)?;
        }
        declaration = Some(function.site);
        if authored.is_none() {
            authored = Some(checked_header(view, module, function.signature, cancel)?);
        }
    }
    let applied = if let (Some(file), Some(declaration)) = (&query, declaration)
        && (is_callable(declaration)
            || matches!(&declaration.id, DeclarationId::Definition(id) if id.kind() == Some(DefinitionKind::Variant)))
    {
        applied_label(file, view, declaration, authored.as_mut(), range, cancel)?
    } else {
        None
    };
    // Unmaterialized named callees may have only the enclosing call's result
    // type at this offset (which can itself be callable). Show their signature.
    let ty = if applied.is_some() || declaration.is_some_and(is_callable) {
        None
    } else {
        let ty = if let Some(file) = &query {
            file.type_at(offset)
        } else {
            queries.signature_type_at(module, offset, cancel)?
        }
        .filter(semantic::has_shape);
        if let Some(declaration) = declaration
            && matches!(declaration.id, DeclarationId::Binding(_))
            && (ty.is_none() || syntax.source().span(range) == Some(declaration.origin))
            && let Some(file) = &query
        {
            binding_type(file, declaration, cancel)?
                .filter(semantic::has_shape)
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
        let label = type_label(module, ty, declarations, cancel)?;
        Some(match declaration {
            Some(declaration) if matches!(declaration.id, DeclarationId::Binding(_)) => {
                format!("{}: {label}", declaration.name)
            }
            _ => label,
        })
    } else {
        None
    };
    let mut header = applied
        .as_ref()
        .map(|(label, _)| label.as_str())
        .or_else(|| authored.as_ref().map(|source| source.header.as_str()));
    if header.is_none() && type_label.is_none() {
        header = declaration.map(|declaration| declaration.name.as_str());
    }
    cancel.check()?;
    if header.is_none() && type_label.is_none() {
        return Ok(None);
    }
    let docs = authored.as_ref().map_or("", |source| source.docs.as_str());
    let path = if header.is_some()
        && let Some(DeclarationId::Definition(id)) = declaration.map(|decl| &decl.id)
    {
        module_path(view, module, id.module(), cancel)?
    } else {
        None
    };
    // An impl header can mention private receivers and bounds. A re-export
    // of the method alone does not grant access to its original context.
    let container = authored.as_ref().and_then(|text| text.container.as_deref());
    let contextual = path
        .as_deref()
        .map(|owner| container.unwrap_or(owner))
        .zip(header)
        .map(|(owner, text)| format!("{owner}\n{text}"));
    Ok(Some(HoverInfo {
        range,
        markdown: markdown(
            contextual.as_deref().or(header),
            type_label.as_deref(),
            docs,
        ),
        declaration: declaration.and_then(|declaration| declaration.source_location()),
        types: applied.map_or_else(|| ty.into_iter().collect(), |(_, types)| types),
    }))
}

/// A public re-export need not make its defining module accessible. Show a
/// direct prefix only when the requester's namespace reaches that exact owner.
fn module_path(
    view: &ProjectView,
    requester: ModuleView<'_>,
    target: &ModuleIdentity,
    cancel: &CancellationToken,
) -> Result<Option<String>, Cancelled> {
    let Some(path) = module_prefixes(view, requester.identity(), target)
        .into_iter()
        .min()
    else {
        return Ok(None);
    };
    if target.is_root() || target == requester.identity() {
        return Ok(Some(path));
    }
    let names = requester.names();
    let Some(unit) = names.items.source_unit() else {
        return Ok(None);
    };
    let parts = path.split("::").collect::<Vec<_>>();
    let hit = names
        .catalog
        .absolute(
            &LookupContext::new(unit),
            &parts,
            NameNamespace::Type,
            cancel,
        )?
        .hit();
    Ok(hit.and_then(|hit| match hit.target {
        ResolvedTarget::Namespace(ns)
            if names.catalog.module_for_namespace(&ns) == Some(target) =>
        {
            Some(path)
        }
        _ => None,
    }))
}

/// Only the callee's terminal name gets an application. Qualifiers, receivers
/// and arguments each have their own declarations within the same call span.
fn applied_label(
    file: &FileQueries<'_>,
    view: &ProjectView,
    declaration: &Declaration,
    authored: Option<&mut authored::DeclarationText>,
    range: Span,
    cancel: &CancellationToken,
) -> Result<Option<(String, Vec<Ty>)>, Cancelled> {
    let Some(owner) = file.body_owner() else {
        return Ok(None);
    };
    let module = &file.facts().lowered.module;
    let sites = file.sites()?;
    for (id, span) in module.nodes.body_expression_sites(owner) {
        cancel.check()?;
        if span.start <= range.start
            && range.end <= span.end
            && let ExprKind::Call { callee, .. } = module.expr(id).kind
            && sites.expr_reference_span(callee) == Some(range)
        {
            return semantic::with_contract(file, id, callee, cancel, |contract| {
                if contract.declaration.is_none_or(|site| site.id != declaration.id) {
                    return Ok(None);
                }
                let contract = contract.presentation(view);
                let mut types = contract.types().cloned().collect::<Vec<_>>();
                let receiver = match module.expr(callee).kind {
                    ExprKind::Field { receiver, .. } => file.facts().typed.type_table().expr_type(receiver),
                    _ => None,
                };
                types.extend(receiver.iter().cloned());
                let hidden = hidden_types(file.module, &types, cancel)?;
                // Keep authored bounds for an unapplied local template. A foreign
                // header can expose private types even in bounds absent from the label.
                if !contract.specialized
                    && let DeclarationId::Definition(id) = &declaration.id
                    && id.module() == file.module.identity()
                    && hidden.is_empty()
                    && contract.types().any(|ty| ty.any_component(|part| {
                        matches!(part.kind(), TyKind::Parameter(p) if p.owner.authored() == Some(id))
                    }))
                {
                    return Ok(None);
                }
                // A foreign impl can carry private bounds. Show only the
                // visible, substituted receiver of this checked method.
                let mut label = contract.label(view, &hidden);
                if let Some(text) = authored {
                    label.insert_str(0, text.call_visibility);
                    if text.container.is_none()
                        && let Some(receiver) = receiver
                        && hidden.is_empty()
                        && semantic::has_shape(&receiver)
                    {
                        let ty = receiver.display_with(&|p| file.facts().declarations.binder_name(p).or(Some("_")));
                        text.container = Some(format!("impl {ty}"));
                    }
                }
                Ok(Some((label, types)))
            })?.unwrap_or(Ok(None));
        }
    }
    Ok(None)
}

/// Declaration-only hovers must not start evaluation. A selected body already
/// has the checked prerequisites and the imported values for this revision.
fn constant(view: &ProjectView, facts: Option<FileFacts<'_>>, id: &DefinitionId) -> Option<String> {
    if let Some(facts) = facts {
        if let Some(imported) = facts.imported_constants.get(id) {
            return Some(scalar(&imported.value));
        }
        if let Some(ResolvedName::Const(slot)) = facts.declarations.definition_target(id) {
            return facts.typed.const_values().get(&slot).map(scalar);
        }
    }
    let checked = view
        .module_by_identity(id.module())?
        .checked_analysis()?
        .facts();
    let ResolvedName::Const(slot) = checked.declarations.definition_target(id)? else {
        return None;
    };
    checked.typed.const_values().get(&slot).map(scalar)
}

fn scalar(value: &ScalarValue) -> String {
    match value {
        ScalarValue::Unit => "()".into(),
        ScalarValue::Bool(value) => value.to_string(),
        ScalarValue::Integer { value, .. } => value.to_string(),
        ScalarValue::F32(value) => format!("{value:?}"),
        ScalarValue::F64(value) => format!("{value:?}"),
        ScalarValue::Char(value) => format!("{value:?}"),
        ScalarValue::String(value) => {
            let mut chars = value.chars();
            let mut text = String::from("\"");
            for ch in chars.by_ref().take(120) {
                match ch {
                    '{' => text.push_str("{{"),
                    '}' => text.push_str("}}"),
                    '\'' => text.push(ch),
                    _ => text.extend(ch.escape_debug()),
                }
            }
            text.push('"');
            if chars.next().is_some() {
                text.push('…');
            }
            text
        }
    }
}

/// A public type in a private module needs an accessible path. Resolve any
/// remaining foreign identities in one namespace walk across all headers.
fn derived_headers(
    module: ModuleView<'_>,
    headers: &[&ImplementationSignature],
    inferred: Option<&DefinitionId>,
    cancel: &CancellationToken,
) -> Result<String, Cancelled> {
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
    retain_hidden(module, &mut hidden, cancel)?;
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

fn type_label(
    module: ModuleView<'_>,
    ty: &Ty,
    declarations: &Declarations,
    cancel: &CancellationToken,
) -> Result<String, Cancelled> {
    let hidden = hidden_types(module, [ty], cancel)?;
    Ok(redacted(ty, &hidden).display_with(&|p| declarations.binder_name(p).or(Some("_"))))
}

fn checked_header(
    view: &ProjectView,
    module: ModuleView<'_>,
    signature: &impl CallableSignature,
    cancel: &CancellationToken,
) -> Result<authored::DeclarationText, Cancelled> {
    let types = signature
        .parameters()
        .map(|(_, ty)| ty)
        .chain([signature.return_type()]);
    let hidden = hidden_types(module, types, cancel)?;
    let display = |ty| semantic::display_type(view, ty, &hidden);
    let params = signature
        .parameters()
        .map(|(name, ty)| format!("{name}: {}", display(ty)))
        .collect::<Vec<_>>()
        .join(", ");
    Ok(authored::DeclarationText {
        container: None,
        call_visibility: "",
        header: format!(
            "fn {}({params}) -> {}",
            signature.name(),
            display(signature.return_type())
        ),
        docs: String::new(),
    })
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
