//! Project checked pattern types and enum coverage into source spellings.

use super::{
    CompletionCandidate, CompletionKind, CompletionRelevance, CompletionSite, Insertion, NameRole,
    SiteKind, candidate, expected, struct_fields,
};
use crate::{
    file::FileQueries,
    ide::{constructors, imports},
};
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
    ast::{
        borrow::{Ast, AstNode},
        expr::{Pattern, PositionalPattern},
        visit::NodeRef,
    },
    token::TokenKind,
};
use kagari_types::{
    names::NameNamespace,
    ty::{Ty, TyKind, substitution::TypeSubstitution},
};
use std::collections::HashSet;

fn allows_refutable(site: &CompletionSite<'_>) -> bool {
    for node in site.enclosing.iter().rev() {
        match node {
            NodeRef::BindingStmt(binding) => return binding.else_block().is_some(),
            NodeRef::ForExpr(_) => return false,
            NodeRef::MatchExpr(_) | NodeRef::BindingCondition(_) => return true,
            _ => {}
        }
    }
    false
}

enum Position<'a> {
    NoConstructors,
    Annotation(Span),
    Binding(Span),
    Iteration(Span),
    Field { pattern: NodeRef<'a>, name: &'a str },
    Pattern { span: Span, slot: Option<Slot> },
    Arm(Span),
}

struct Slot {
    index: usize,
    count: usize,
    after_rest: bool,
}

impl Slot {
    fn project(&self, arity: usize) -> Option<usize> {
        let gap = arity.checked_sub(self.count)?;
        Some(if self.after_rest {
            self.index + gap
        } else {
            self.index
        })
    }
}

// A trailing comma has no child yet; an interior hole has a missing child.
// Count the proposed child exactly once, but never count `..` as a payload.
fn positional_slot(
    leaf: Ast<'_, Pattern>,
    site: &CompletionSite<'_>,
    vacant: bool,
    cancel: &CancellationToken,
) -> Result<Option<Slot>, Cancelled> {
    if vacant
        && !matches!(
            site.following,
            None | Some(TokenKind::RParen | TokenKind::Comma | TokenKind::Eof)
        )
    {
        return Ok(None);
    }
    let entries = match leaf.data() {
        Pattern::Tuple(tuple) => &tuple.elements.entries,
        Pattern::TupleStruct(tuple) => &tuple.elements.entries,
        _ => return Ok(None),
    };
    let mut at = 0;
    for comma in leaf.positional_commas() {
        cancel.check()?;
        if comma.end > site.replacement.start {
            break;
        }
        at += 1;
    }
    let mut rest = None;
    for (i, entry) in entries.iter().enumerate() {
        cancel.check()?;
        if entry
            .separator
            .as_ref()
            .is_some_and(|separator| separator.as_ref().is_none())
        {
            return Ok(None);
        }
        let child = entry.element.as_ref();
        if child.is_none() != (vacant && i == at) {
            return Ok(None);
        }
        if matches!(child, Some(PositionalPattern::Rest(_)))
            && (i == at || rest.replace(i).is_some())
        {
            return Ok(None);
        }
    }
    let after_rest = rest.is_some_and(|i| i < at);
    Ok(Some(Slot {
        index: at - usize::from(after_rest),
        count: entries.len().max(at + 1) - usize::from(rest.is_some()),
        after_rest,
    }))
}

pub(super) fn complete(
    view: &ProjectView,
    file: Option<&FileQueries<'_>>,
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
    let refutable = allows_refutable(site);
    let non_constructor =
        |item: &CompletionCandidate| item.kind != CompletionKind::Variant && !item.unit_constructor;
    let body = file.and_then(|file| file.body_owner().map(|owner| (file, owner)));
    let (Some((file, owner)), Some(position)) = (body, position(site, cancel)?) else {
        if !refutable {
            items.retain(non_constructor);
        }
        return Ok(());
    };
    let Some((expected, scrutinee)) = destination(file, owner, position, cancel)? else {
        items.retain(non_constructor);
        return Ok(());
    };
    let vacant = bare && site.replacement.start == site.replacement.end;
    let arm = scrutinee.is_some() && new_arm(site);
    if arm && vacant && checked_final_gap(file, owner, site) {
        items.retain(non_constructor);
        return Ok(());
    }
    if expected.is_unresolved() {
        if !refutable {
            items.retain(non_constructor);
        }
        return Ok(());
    }
    let (true, TyKind::Enum(ty)) = (refutable, expected.kind()) else {
        let Some(structure) = constructors::as_struct(&expected) else {
            items.retain(non_constructor);
            return Ok(());
        };
        items.retain_mut(|item| {
            if !item.unit_constructor {
                return item.kind != CompletionKind::Variant;
            }
            let Some(DeclarationId::Definition(id)) = &item.declaration else {
                return false;
            };
            if &structure.declaration != id || bare && item.label == "_" {
                return false;
            }
            item.ty = Some(expected.clone());
            item.relevance = CompletionRelevance::Expected;
            if arm {
                item.choice = arm_template(&item.label, site);
            }
            true
        });
        if bare && !refutable {
            // Braces would select Type, which can denote a different struct.
            for item in items.iter_mut().filter(|item| item.unit_constructor) {
                let path = format!("self::{}", item.label);
                let target = imports::resolve(file.module, &path, NameNamespace::Value, cancel)?;
                item.insertion = (target.as_ref() == Some(&structure.declaration)).then_some(path);
            }
            items.retain(|item| !item.unit_constructor || item.insertion.is_some());
        }
        return Ok(());
    };
    items.retain(|item| !item.unit_constructor);
    let catalog = file.facts().aggregates.scope(cancel)?;
    let Some(enumeration) = catalog.enumeration(&ty.declaration) else {
        return Ok(());
    };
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

fn position<'a>(
    site: &CompletionSite<'a>,
    cancel: &CancellationToken,
) -> Result<Option<Position<'a>>, Cancelled> {
    let empty =
        site.replacement.start == site.replacement.end && matches!(site.kind, SiteKind::Names(_));
    let mut target = None;
    let mut field = None;
    let mut nested = false;
    for &node in site.enclosing.iter().rev() {
        match node {
            NodeRef::PatternField(entry) if empty && target.is_none() => {
                let Some(name) = entry.name() else {
                    return Ok(None);
                };
                field = Some(name.source_text());
            }
            NodeRef::Pattern(parent) if target.is_some() => {
                // Lowering omits holes and coalesces a repeated rest. Even a
                // checked child can therefore have the wrong source position.
                if (parent.is_tuple() || parent.is_tuple_struct())
                    && positional_slot(parent, site, false, cancel)?.is_none()
                {
                    return Ok(Some(Position::NoConstructors));
                }
                nested = true;
            }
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
                } else if let Some(slot) = positional_slot(leaf, site, true, cancel)? {
                    Position::Pattern {
                        span,
                        slot: Some(slot),
                    }
                } else {
                    Position::NoConstructors
                });
            }
            NodeRef::MatchExpr(_) if !nested => return Ok(Some(Position::Arm(node.body_span()))),
            NodeRef::ForExpr(expr) => {
                return Ok(target.or_else(|| {
                    expr.iterable()
                        .map(|it| Position::Iteration(it.body_span()))
                }));
            }
            NodeRef::BindingStmt(binding) => {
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
    Ok(target)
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
        Position::Binding(span) | Position::Arm(span) | Position::Iteration(span) => {
            for (id, range) in module.nodes.body_expression_sites(owner) {
                cancel.check()?;
                if range != span {
                    continue;
                }
                if matches!(position, Position::Iteration(_)) {
                    return Ok(table
                        .iteration(id)
                        .map(|iteration| (iteration.item.clone(), None)));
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
                    (Some(slot), TyKind::Tuple(types)) => slot
                        .project(types.len())
                        .and_then(|index| types.get(index))
                        .cloned(),
                    (Some(slot), TyKind::Enum(owner)) => {
                        let catalog = facts.aggregates.scope(cancel)?;
                        let Some(ty) = table
                            .pattern_variant_target(id)
                            .and_then(|id| catalog.variant(id))
                            .and_then(|variant| {
                                variant.payload.get(slot.project(variant.payload.len())?)
                            })
                        else {
                            return Ok(None);
                        };
                        let substitution =
                            TypeSubstitution::for_owner(&owner.declaration, &owner.arguments);
                        constructors::field_type(ty, Some(&substitution), cancel)?
                    }
                    _ => None,
                };
                return Ok(ty.map(|ty| (ty, None)));
            }
        }
        Position::NoConstructors => {}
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
    let mut best = None;
    for item in items {
        cancel.check()?;
        let Some(DeclarationId::Definition(id)) = &item.declaration else {
            continue;
        };
        if constructors::denotes_enum(file, id, owner, expected) && item.label != "_" {
            let key = (item.label.len(), item.label.as_str());
            if is_identifier(&item.label) && best.is_none_or(|prior| key < prior) {
                best = Some(key);
            }
        }
    }
    if let Some((_, name)) = best {
        return Ok(Some(name.into()));
    }
    constructors::qualified_enum(view, file, owner, cancel)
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
        _ => spelling.push_str(constructors::pattern_suffix(variant)),
    }
    if arm {
        item.choice = arm_template(&spelling, site);
    }
    item.detail = Some(spelling.clone());
    item.relevance = CompletionRelevance::Expected;
    item.insertion = (spelling != item.label).then_some(spelling);
    true
}

fn arm_template(spelling: &str, site: &CompletionSite<'_>) -> Insertion {
    let comma = if site.following == Some(TokenKind::Comma) {
        ""
    } else {
        ","
    };
    Insertion::Template(format!("{spelling} => $0{comma}").into())
}
