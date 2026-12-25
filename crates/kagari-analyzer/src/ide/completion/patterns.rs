//! Project checked pattern types and enum coverage into source spellings.

use super::{
    CompletionCandidate, CompletionKind, CompletionRelevance, CompletionSite, NameRole, SiteKind,
    candidate, expected, struct_fields,
};
use crate::{file::FileQueries, ide::imports};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identifier::is_identifier,
    identity::definition::DefinitionId,
    span::Span,
};
use kagari_hir::hir::{expr::ExprKind, ids::BodyOwner};
use kagari_sema::{
    aggregates::VariantSignature, analysis::error::AnalysisError, db::ProjectView,
    declarations::DeclarationId,
};
use kagari_source::diagnostic::DiagnosticKind;
use kagari_syntax::{
    ast::{borrow::AstNode, visit::NodeRef},
    token::TokenKind,
};
use kagari_types::{
    names::NameNamespace,
    ty::{Ty, TyKind, substitution::TypeSubstitution},
};
use std::collections::HashSet;

enum Position<'a> {
    NoVariants,
    Annotation(Span),
    Binding(Span),
    Field { pattern: NodeRef<'a>, name: &'a str },
    Pattern { span: Span, slot: Option<usize> },
    Arm(Span),
}

pub(super) fn complete(
    view: &ProjectView,
    file: &FileQueries<'_>,
    site: &CompletionSite<'_>,
    items: &mut Vec<CompletionCandidate>,
    cancel: &CancellationToken,
) -> Result<(), AnalysisError> {
    let bare = match site.kind {
        SiteKind::Names(NameRole::Pattern) => true,
        SiteKind::Path {
            role: NameRole::Pattern,
            ..
        } => false,
        _ => return Ok(()),
    };
    if site.following == Some(TokenKind::ColonColon) {
        items.retain(|item| {
            matches!(
                item.kind,
                CompletionKind::Module
                    | CompletionKind::Enum
                    | CompletionKind::TypeAlias
                    | CompletionKind::Struct
            )
        });
        return Ok(());
    }
    let (Some(position), Some(owner)) = (position(site), file.body_owner()) else {
        return Ok(());
    };
    let Some((expected, scrutinee)) = destination(file, owner, position, cancel)? else {
        items.retain(|item| item.kind != CompletionKind::Variant);
        return Ok(());
    };
    if expected.is_unresolved() {
        return Ok(());
    }
    let TyKind::Enum(ty) = expected.kind() else {
        items.retain(|item| item.kind != CompletionKind::Variant);
        return Ok(());
    };
    let catalog = file.facts().aggregates.scope(cancel)?;
    let Some(enumeration) = catalog.enumeration(&ty.declaration) else {
        return Ok(());
    };
    let vacant = bare && site.replacement.start == site.replacement.end;
    let arm = scrutinee.is_some() && new_arm(site);
    if arm && vacant && checked_final_gap(file, owner, site) {
        items.retain(|item| item.kind != CompletionKind::Variant);
        return Ok(());
    }
    let missing = match scrutinee {
        Some(span) if arm && vacant => uncovered(file, owner, span, cancel)?,
        _ => None,
    };
    let prefix = if bare {
        enum_path(view, file, items, &expected, &ty.declaration, cancel)?
    } else {
        None
    };
    let mut visible = HashSet::new();
    let mut labels = HashSet::new();
    let mut result = Vec::with_capacity(items.len());
    for mut item in items.drain(..) {
        cancel.check()?;
        if item.kind != CompletionKind::Variant {
            result.push(item);
            continue;
        }
        let Some(DeclarationId::Definition(id)) = &item.declaration else {
            continue;
        };
        let Some(variant) = catalog.variant(id) else {
            continue;
        };
        if variant.owner != ty.declaration
            || item.ty.as_ref().is_some_and(|ty| ty != &expected)
            || !is_identifier(&item.label)
            || bare && item.label == "_"
        {
            continue;
        }
        if shadowed(file, site, &item, variant, cancel)? {
            continue;
        }
        let spelling = item.label.clone();
        if prepare(&mut item, variant, spelling, site, arm, missing.as_ref()) {
            labels.insert(item.label.clone());
            visible.insert(variant.id.clone());
            result.push(item);
        }
    }
    if let Some(prefix) = prefix {
        for variant in &enumeration.variants {
            cancel.check()?;
            if visible.contains(&variant.id) || !is_identifier(&variant.name) {
                continue;
            }
            let mut item = candidate(&variant.declaration, CompletionKind::Variant);
            let spelling = format!("{prefix}::{}", variant.name);
            if labels.contains(&item.label) {
                item.label = spelling.clone();
            }
            if prepare(&mut item, variant, spelling, site, arm, missing.as_ref()) {
                result.push(item);
            }
        }
    }
    *items = result;
    Ok(())
}

fn new_arm(site: &CompletionSite<'_>) -> bool {
    // A gap can precede another arm, or just its existing guard, payload or arrow.
    matches!(
        site.following,
        None | Some(
            TokenKind::Eof
                | TokenKind::RBrace
                | TokenKind::Comma
                | TokenKind::Ident
                | TokenKind::CrateKw
                | TokenKind::SelfKw
                | TokenKind::SuperKw
        )
    )
}

fn checked_final_gap(file: &FileQueries<'_>, owner: BodyOwner, site: &CompletionSite<'_>) -> bool {
    // In a successfully checked body, an empty final slot after a real arm
    // cannot be missing a case. A typed prefix can itself be a catch-all.
    site.following == Some(TokenKind::RBrace)
        && site
            .previous
            .is_some_and(|left| left.lexical_kind() == TokenKind::Comma)
        && file.module.declaration_diagnostics().is_empty()
        && file
            .facts()
            .typed
            .body(owner)
            .is_some_and(|body| body.diagnostics().is_empty())
}

fn shadowed(
    file: &FileQueries<'_>,
    site: &CompletionSite<'_>,
    item: &CompletionCandidate,
    variant: &VariantSignature,
    cancel: &CancellationToken,
) -> Result<bool, Cancelled> {
    // Braced patterns prefer a Type binding to the imported variant.
    // A qualifying enum path below can still make the variant usable.
    if variant.shape.labels().is_none() || item.ty.is_some() {
        return Ok(false);
    }
    let path = match &site.kind {
        SiteKind::Path { segments, .. } => {
            format!("{}::{}", segments.join("::"), item.label)
        }
        _ => item.label.clone(),
    };
    let names = file.module.names();
    Ok(names
        .catalog
        .lookup_name(&names.items, &path, NameNamespace::Type, cancel)?
        .hit()
        .is_some())
}

fn position<'a>(site: &CompletionSite<'a>) -> Option<Position<'a>> {
    let empty =
        site.replacement.start == site.replacement.end && matches!(site.kind, SiteKind::Names(_));
    let mut target = None;
    let mut field = None;
    let mut nested = false;
    for &node in site.enclosing.iter().rev() {
        match node {
            NodeRef::PatternField(entry) if empty && target.is_none() => {
                field = Some(entry.name()?.source_text());
            }
            NodeRef::Pattern(_) if target.is_some() => nested = true,
            NodeRef::Pattern(leaf) => {
                let span = leaf.body_span();
                if !empty {
                    target = Some(Position::Pattern { span, slot: None });
                    continue;
                }
                // A separator belongs to the enclosing pattern. An alternative
                // inherits its type, while a payload needs its own projection.
                nested = true;
                target = Some(if let Some(name) = field {
                    Position::Field {
                        pattern: node,
                        name,
                    }
                } else if leaf.is_or() || leaf.is_grouped() {
                    Position::Pattern { span, slot: None }
                } else if (leaf.is_tuple_struct() || leaf.is_tuple()) && !leaf.has_rest() {
                    let slot = leaf
                        .positional_commas()
                        .take_while(|span| span.end <= site.replacement.start)
                        .count();
                    Position::Pattern {
                        span,
                        slot: Some(slot),
                    }
                } else {
                    Position::NoVariants
                });
            }
            NodeRef::MatchExpr(_) if !nested => return Some(Position::Arm(node.body_span())),
            NodeRef::ForExpr(_) => return Some(Position::NoVariants),
            NodeRef::BindingStmt(binding) => {
                if binding.else_block().is_none() {
                    return Some(Position::NoVariants);
                }
                if target.is_none() {
                    target = binding
                        .ty()
                        .map(|ty| Position::Annotation(ty.body_span()))
                        .or_else(|| {
                            binding
                                .initializer()
                                .map(|value| Position::Binding(value.body_span()))
                        });
                }
                break;
            }
            NodeRef::BindingCondition(binding) => {
                if target.is_none() {
                    target = binding
                        .initializer()
                        .map(|value| Position::Binding(value.body_span()));
                }
                break;
            }
            NodeRef::MatchExpr(_) => break,
            _ => {}
        }
    }
    target
}

fn destination(
    file: &FileQueries<'_>,
    owner: BodyOwner,
    position: Position<'_>,
    cancel: &CancellationToken,
) -> Result<Option<(Ty, Option<Span>)>, AnalysisError> {
    let facts = file.facts();
    let module = &facts.lowered.module;
    let table = facts.typed.type_table();
    match position {
        Position::Annotation(span) => {
            return Ok(
                expected::annotation_type(file.module, Some(file), Some(span), cancel)?
                    .map(|dest| (dest.ty, None)),
            );
        }
        Position::Field { pattern, name } => {
            return Ok(
                struct_fields::expected_value(file, pattern, name, cancel)?.map(|ty| (ty, None))
            );
        }
        Position::Binding(span) | Position::Arm(span) => {
            for (id, range) in module.nodes.body_expression_sites(owner) {
                cancel.check()?;
                if range != span {
                    continue;
                }
                if matches!(position, Position::Binding(_)) {
                    return Ok(table.expr_type(id).map(|ty| (ty, None)));
                }
                if let ExprKind::Match { scrutinee, .. } = module.expr(id).kind {
                    return Ok(table
                        .expr_type(scrutinee)
                        .map(|ty| (ty, Some(module.expr_span(scrutinee)))));
                }
            }
        }
        Position::Pattern { span, slot } => {
            for (id, range) in module.nodes.body_pattern_sites(owner) {
                cancel.check()?;
                if range != span {
                    continue;
                }
                let Some(ty) = table.pattern_type(id) else {
                    return Ok(None);
                };
                let ty = match (slot, ty.kind()) {
                    (None, _) => Some(ty.clone()),
                    (Some(slot), TyKind::Tuple(types)) => types.get(slot).cloned(),
                    (Some(slot), TyKind::Enum(owner)) => {
                        let catalog = facts.aggregates.scope(cancel)?;
                        let Some(ty) = table
                            .pattern_variant_target(id)
                            .and_then(|id| catalog.variant(id))
                            .and_then(|variant| variant.payload.get(slot))
                        else {
                            return Ok(None);
                        };
                        let substitution =
                            TypeSubstitution::for_owner(&owner.declaration, &owner.arguments);
                        struct_fields::field_type(ty, Some(&substitution), cancel)?
                    }
                    _ => None,
                };
                return Ok(ty.map(|ty| (ty, None)));
            }
        }
        Position::NoVariants => {}
    }
    Ok(None)
}

// A partially covered payload can still need its constructor. Only Sema's
// diagnostic proves the remaining set. A typed prefix can be a catch-all
// binding or a broken path, so a missing diagnostic proves nothing here.
fn uncovered<'a>(
    file: &FileQueries<'a>,
    owner: BodyOwner,
    scrutinee: Span,
    cancel: &CancellationToken,
) -> Result<Option<HashSet<&'a str>>, Cancelled> {
    let facts = file.facts();
    let Some(body) = facts.typed.body(owner) else {
        return Ok(None);
    };
    for diagnostic in body.diagnostics() {
        cancel.check()?;
        if let DiagnosticKind::NonExhaustiveEnumMatch {
            uncovered_variants, ..
        } = &diagnostic.kind
            && diagnostic.primary_span(&facts.lowered.module, owner) == Some(scrutinee)
        {
            let mut missing = HashSet::with_capacity(uncovered_variants.len());
            for name in uncovered_variants {
                cancel.check()?;
                missing.insert(name.as_str());
            }
            return Ok(Some(missing));
        }
    }
    Ok(None)
}

fn enum_path(
    view: &ProjectView,
    file: &FileQueries<'_>,
    items: &[CompletionCandidate],
    expected: &Ty,
    owner: &DefinitionId,
    cancel: &CancellationToken,
) -> Result<Option<String>, AnalysisError> {
    let types = file.facts().declarations.imported_types();
    let mut best = None;
    for item in items {
        cancel.check()?;
        let Some(DeclarationId::Definition(id)) = &item.declaration else {
            continue;
        };
        if id == owner
            || types.alias(id).is_some_and(|alias| {
                alias.parameters.is_empty() && alias.error.is_none() && &alias.target == expected
            })
        {
            let key = (item.label.len(), item.label.as_str());
            if is_identifier(&item.label) && best.is_none_or(|prior| key < prior) {
                best = Some(key);
            }
        }
    }
    if let Some((_, name)) = best {
        return Ok(Some(name.into()));
    }
    let Some(name) = owner.name() else {
        return Ok(None);
    };
    for prefix in imports::module_prefixes(view, file.module.identity(), owner.module()) {
        let path = format!("{prefix}::{name}");
        if imports::resolve(file.module, &path, NameNamespace::Type, cancel)?.as_ref()
            == Some(owner)
        {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

fn prepare(
    item: &mut CompletionCandidate,
    variant: &VariantSignature,
    mut spelling: String,
    site: &CompletionSite<'_>,
    arm: bool,
    missing: Option<&HashSet<&str>>,
) -> bool {
    if missing.is_some_and(|missing| !missing.contains(variant.name.as_str())) {
        return false;
    }
    let named = variant.shape.labels().is_some();
    let positional = !named && !variant.payload.is_empty();
    match site.following.as_ref().filter(|_| !arm) {
        Some(TokenKind::LParen) if !positional => return false,
        Some(TokenKind::LBrace) if !named => return false,
        Some(TokenKind::LParen | TokenKind::LBrace) => {}
        _ if named => spelling.push_str(" { .. }"),
        _ if positional => spelling.push_str("(..)"),
        _ => {}
    }
    if arm {
        let comma = if site.following == Some(TokenKind::Comma) {
            ""
        } else {
            ","
        };
        item.snippet = Some(format!("{spelling} => $0{comma}").into());
    }
    item.detail = Some(spelling.clone());
    item.relevance = CompletionRelevance::Expected;
    item.insertion = (spelling != item.label).then_some(spelling);
    true
}
