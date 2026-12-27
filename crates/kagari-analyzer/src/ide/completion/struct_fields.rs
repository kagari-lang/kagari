//! Visible labels of a checked braced constructor or pattern at the cursor.

use super::{
    CompletionCandidate, CompletionKind, CompletionRelevance, CompletionSite, Insertion, candidate,
};
use crate::{
    file::FileQueries,
    ide::constructors::{FieldOwner, as_struct, field_type, shorthand_values},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    span::Span,
};
use kagari_hir::{
    hir::{expr::ExprKind, pattern::PatternKind},
    imports::{ResolvedTarget, SourceItem},
};
use kagari_sema::analysis::error::AnalysisError;
use kagari_syntax::{
    ast::{borrow::Ast, misc::Name, visit::NodeRef},
    token::TokenKind,
};
use kagari_types::{names::NameNamespace, ty::Ty};
use std::collections::HashSet;

#[cfg(test)]
mod tests;

pub(super) fn expected_value(
    file: &FileQueries<'_>,
    node: NodeRef<'_>,
    name: &str,
    cancel: &CancellationToken,
) -> Result<Option<Ty>, Cancelled> {
    let owner = match node {
        NodeRef::StructExpr(_) => literal_owner(file, node.body_span(), cancel)?,
        NodeRef::Pattern(_) => {
            pattern_fields(file, node.body_span(), None, cancel)?.map(|fields| fields.owner)
        }
        _ => None,
    };
    let Some(owner) = owner else { return Ok(None) };
    for field in owner.fields(file, cancel)? {
        cancel.check()?;
        if field.name == name && field.visible {
            return field_type(field.ty, owner.substitution().as_ref(), cancel);
        }
    }
    Ok(None)
}

pub(super) fn candidates(
    node: NodeRef<'_>,
    site: &CompletionSite<'_>,
    file: &FileQueries<'_>,
    cancel: &CancellationToken,
) -> Result<Vec<CompletionCandidate>, AnalysisError> {
    let facts = file.facts();
    let replacement = site.replacement;
    if !matches!(
        site.previous.map(|token| token.lexical_kind()),
        Some(TokenKind::LBrace | TokenKind::Comma)
    ) {
        return Ok(Vec::new());
    }
    let mut right_field = false;
    let written = match node {
        NodeRef::StructExpr(expression) => {
            let list = expression.field_list();
            if list
                .update_base()
                .is_some_and(|base| base.body_span().start < replacement.start)
            {
                return Ok(Vec::new());
            }
            written_fields(
                list.fields()
                    .filter_map(|field| field.name())
                    .inspect(|name| {
                        right_field |= name.body_span().start >= replacement.end;
                    }),
                replacement,
                cancel,
            )?
        }
        NodeRef::Pattern(pattern) => {
            if pattern
                .field_rest_span()
                .is_some_and(|rest| rest.end <= replacement.start)
            {
                return Ok(Vec::new());
            }
            written_fields(
                pattern.fields().filter_map(|field| field.name()),
                replacement,
                cancel,
            )?
        }
        _ => return Ok(Vec::new()),
    };
    let literal = matches!(node, NodeRef::StructExpr(_));
    let bare = site.following != Some(TokenKind::Colon);
    let (owner, bound) = if literal {
        let Some(owner) = literal_owner(file, node.body_span(), cancel)? else {
            return Ok(Vec::new());
        };
        (owner, HashSet::new())
    } else {
        let Some(fields) = pattern_fields(file, node.body_span(), bare.then_some(site), cancel)?
        else {
            return Ok(Vec::new());
        };
        (fields.owner, fields.bound)
    };
    let needs_value = literal && bare;
    let check_variant = !literal && bare && bare_variants(site);
    let mut occupied = None;
    // Only a retained literal field reserves a name and proves that we
    // should supply a separator. A call outside a recovered list does not.
    let needs_comma = site.following == Some(TokenKind::DotDot)
        || site.following == Some(TokenKind::Ident) && (!literal || right_field);
    let substitution = owner.substitution();
    let locals = if needs_value {
        let (anchor, before) = site.lexical_position();
        shorthand_values(file.bindings_in_scope(anchor, before).visible)
    } else {
        Default::default()
    };
    let mut candidates = Vec::new();
    for field in owner.fields(file, cancel)? {
        cancel.check()?;
        if written.contains(field.name) || !field.visible {
            continue;
        }
        let mut candidate = candidate(field.declaration, CompletionKind::Field);
        if candidate.label != field.name {
            field.name.clone_into(&mut candidate.label);
        }
        candidate.relevance = CompletionRelevance::Local;
        let ty = field_type(field.ty, substitution.as_ref(), cancel)?;
        let shorthand = needs_value
            && ty
                .as_ref()
                .is_some_and(|ty| locals.get(field.name) == Some(ty));
        if shorthand {
            candidate.relevance = CompletionRelevance::Expected;
        }
        if needs_value && !shorthand {
            candidate.insertion = Some(format!("{}: ", field.name));
            if needs_comma {
                candidate.choice = Insertion::Template(format!("{}: $0,", field.name).into());
            }
        } else if bound.contains(field.name)
            || check_variant
                && names_variant(file, field.name, cancel)?
                && !occupied
                    .get_or_insert_with(|| {
                        let (anchor, before) = site.lexical_position();
                        file.bindings_in_scope(anchor, before).occupied
                    })
                    .contains(field.name)
        {
            // Avoid rebinding a sibling's local or narrowing the pattern
            // through an imported variant, even when the payload types match.
            let comma = if needs_comma { "," } else { "" };
            candidate.insertion = Some(format!("{}: _{comma}", field.name));
        } else if needs_comma {
            candidate.insertion = Some(format!("{},", field.name));
        }
        candidate.detail = Some(ty.as_ref().unwrap_or(field.ty).display_with(&|parameter| {
            field
                .generics
                .iter()
                .find(|generic| &generic.identity == parameter)
                .map(|generic| generic.name.as_str())
                .or_else(|| facts.declarations.binder_name(parameter))
        }));
        candidate.ty = ty;
        candidates.push(candidate);
    }
    Ok(candidates)
}

fn written_fields<'a>(
    names: impl Iterator<Item = Ast<'a, Name>>,
    replacement: Span,
    cancel: &CancellationToken,
) -> Result<HashSet<&'a str>, Cancelled> {
    let mut written = HashSet::new();
    for name in names {
        cancel.check()?;
        if name.body_span() != replacement {
            written.insert(name.source_text());
        }
    }
    Ok(written)
}

// Only ordinary declarations without an else clause bind every bare name.
fn bare_variants(site: &CompletionSite<'_>) -> bool {
    site.enclosing
        .iter()
        .rev()
        .find_map(|node| match node {
            NodeRef::BindingStmt(binding) => Some(binding.else_block().is_some()),
            NodeRef::MatchArm(_) | NodeRef::BindingCondition(_) | NodeRef::ForExpr(_) => Some(true),
            _ => None,
        })
        .unwrap_or(false)
}

fn names_variant(
    file: &FileQueries<'_>,
    name: &str,
    cancel: &CancellationToken,
) -> Result<bool, Cancelled> {
    let names = file.facts().names;
    let hit = names
        .catalog
        .lookup_name(&names.items, name, NameNamespace::Value, cancel)?
        .hit();
    Ok(
        matches!(hit.map(|hit| hit.target), Some(ResolvedTarget::Source(source))
        if matches!(source.item, SourceItem::Variant(_))),
    )
}

fn literal_owner<'a>(
    file: &FileQueries<'a>,
    span: Span,
    cancel: &CancellationToken,
) -> Result<Option<FieldOwner<'a>>, Cancelled> {
    let Some(owner) = file.body_owner() else {
        return Ok(None);
    };
    let facts = file.facts();
    let module = &facts.lowered.module;
    for (id, range) in module.nodes.body_expression_sites(owner) {
        cancel.check()?;
        if range != span {
            continue;
        }
        let ExprKind::StructInit { path, .. } = module.expr(id).kind else {
            continue;
        };
        if let Some(owner) = FieldOwner::checked(file, id) {
            return Ok(Some(owner));
        }
        // Only completion tolerates a path with no checked constructor.
        let owner = facts
            .declarations
            .struct_definition(path.names(&module.nodes), cancel)?;
        return Ok(owner.map(|declaration| FieldOwner::structure(file, id, declaration)));
    }
    Ok(None)
}

struct PatternFields<'a> {
    owner: FieldOwner<'a>,
    bound: HashSet<&'a str>,
}

fn pattern_fields<'a>(
    file: &FileQueries<'a>,
    span: Span,
    shorthand: Option<&CompletionSite<'_>>,
    cancel: &CancellationToken,
) -> Result<Option<PatternFields<'a>>, Cancelled> {
    let Some(body) = file.body_owner() else {
        return Ok(None);
    };
    let facts = file.facts();
    let module = &facts.lowered.module;
    let table = facts.typed.type_table();
    let mut owner = None;
    let mut bound = HashSet::new();
    let parents = shorthand
        .into_iter()
        .flat_map(|site| &site.enclosing)
        .filter_map(|node| match node {
            NodeRef::Pattern(parent) if contains(parent.body_span(), span) => Some(*parent),
            _ => None,
        });
    let root = parents.clone().next().map_or(span, |p| p.body_span());
    for (id, range) in module.nodes.body_pattern_sites(body) {
        cancel.check()?;
        if !contains(root, range) {
            continue;
        }
        match module.pattern(id).kind {
            PatternKind::Struct { .. } if range == span => {
                let ty = table.pattern_type(id);
                // Even an empty field list records successful constructor matching.
                let declaration = table.pattern_variant_target(id).or_else(|| {
                    table.pattern_fields(id)?;
                    Some(&as_struct(ty?)?.declaration)
                });
                owner = declaration.map(|declaration| FieldOwner {
                    declaration,
                    applied: ty.cloned(),
                });
                if shorthand.is_none() {
                    break;
                }
            }
            PatternKind::Name { local }
                if let Some(site) = shorthand
                    && module.local_span(local) != site.replacement
                    && facts.names.pattern_constructor(id).is_none() =>
            {
                // The nearest shared pattern distinguishes simultaneous
                // siblings (x, S { x }) from alternatives A(x) | B(x).
                let alternative = parents
                    .clone()
                    .rev()
                    .find(|parent| contains(parent.body_span(), range))
                    .is_some_and(|parent| parent.is_or());
                if !alternative {
                    bound.insert(module.nodes.local(local).name);
                }
            }
            _ => {}
        }
    }
    Ok(owner.map(|owner| PatternFields { owner, bound }))
}

fn contains(outer: Span, inner: Span) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}
