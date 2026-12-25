//! Visible labels of a checked braced constructor or pattern at the cursor.

use super::{CompletionCandidate, CompletionKind, CompletionRelevance, CompletionSite, candidate};
use crate::file::FileQueries;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, definition::DefinitionId},
    span::Span,
};
use kagari_hir::{
    hir::{expr::ExprKind, ids::PatternId, pattern::PatternKind},
    imports::{ResolvedTarget, SourceItem},
};
use kagari_sema::{
    analysis::error::AnalysisError, db::ModuleView, declarations::Declaration,
    resolver::resolved::ResolvedName, types::NamedGenericParam,
};
use kagari_syntax::{
    ast::{borrow::Ast, misc::Name, visit::NodeRef},
    token::TokenKind,
};
use kagari_types::{
    names::NameNamespace,
    ty::{
        NominalTy, Ty, TyKind,
        substitution::{TypeSubstitution, TypeTransformError},
    },
};
use std::collections::{HashMap, HashSet};

#[cfg(test)]
mod tests;

struct FieldOwner<'a> {
    // A struct definition or a selected named variant. The latter's binders
    // belong to its parent enum.
    declaration: &'a DefinitionId,
    applied: Option<Ty>,
}

struct Field<'a> {
    name: &'a str,
    ty: &'a Ty,
    declaration: &'a Declaration,
    generics: &'a [NamedGenericParam],
    visible: bool,
}

impl FieldOwner<'_> {
    fn substitution(&self) -> Option<TypeSubstitution<'_>> {
        let applied = self.applied.as_ref()?;
        let nominal = match applied.kind() {
            TyKind::Enum(owner) => owner,
            _ => as_struct(applied).filter(|owner| &owner.declaration == self.declaration)?,
        };
        Some(TypeSubstitution::for_owner(
            &nominal.declaration,
            &nominal.arguments,
        ))
    }

    fn fields<'a>(
        &self,
        module: ModuleView<'_>,
        file: &FileQueries<'a>,
        cancel: &CancellationToken,
    ) -> Result<impl Iterator<Item = Field<'a>>, Cancelled> {
        let catalog = file.facts().aggregates.scope(cancel)?;
        let (structure, variant) = match self.declaration.kind() {
            Some(DefinitionKind::Variant) => {
                let selected = catalog.variant(self.declaration).and_then(|variant| {
                    Some((
                        variant,
                        variant.shape.labels()?,
                        catalog.enumeration(&variant.owner)?,
                    ))
                });
                (None, selected)
            }
            _ => (catalog.structure(self.declaration), None),
        };
        let fields = structure.into_iter().flat_map(move |structure| {
            structure.fields.iter().map(move |field| Field {
                name: &field.name,
                ty: &field.ty,
                declaration: &field.declaration,
                generics: &structure.generic_params,
                visible: field
                    .visibility
                    .allows(field.owner.module(), module.identity()),
            })
        });
        let payload = variant.into_iter().flat_map(|(variant, labels, owner)| {
            labels
                .iter()
                .zip(&variant.payload)
                .map(move |(name, ty)| Field {
                    name,
                    ty,
                    // Labels have no separate declarations or visibility. The
                    // variant and label together identify the selected payload.
                    declaration: &variant.declaration,
                    generics: &owner.generic_params,
                    visible: true,
                })
        });
        Ok(fields.chain(payload))
    }
}

pub(super) fn expected_value(
    file: &FileQueries<'_>,
    node: NodeRef<'_>,
    name: &str,
    cancel: &CancellationToken,
) -> Result<Option<Ty>, Cancelled> {
    let owner = match node {
        NodeRef::StructExpr(_) => literal_owner(file, node.body_span(), cancel)?,
        NodeRef::Pattern(_) => {
            pattern_owner(file, node.body_span(), cancel)?.map(|(owner, _)| owner)
        }
        _ => None,
    };
    let Some(owner) = owner else { return Ok(None) };
    for field in owner.fields(file.module, file, cancel)? {
        cancel.check()?;
        if field.name == name && field.visible {
            return field_type(field.ty, owner.substitution().as_ref(), cancel);
        }
    }
    Ok(None)
}

pub(super) fn candidates(
    module: ModuleView<'_>,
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
                list.fields().filter_map(|field| field.name()),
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
    let mut bound = HashSet::new();
    let owner = if literal {
        let Some(owner) = literal_owner(file, node.body_span(), cancel)? else {
            return Ok(Vec::new());
        };
        owner
    } else {
        let Some((owner, pattern)) = pattern_owner(file, node.body_span(), cancel)? else {
            return Ok(Vec::new());
        };
        if bare {
            let module = &facts.lowered.module;
            module
                .nodes
                .try_for_each_pattern_binding(pattern, |local, name| {
                    cancel.check()?;
                    if module.local_span(local) != replacement
                        && facts.names.binding(&ResolvedName::Local(local)).is_some()
                    {
                        bound.insert(name);
                    }
                    Ok::<_, Cancelled>(())
                })?;
        }
        owner
    };
    let needs_value = literal && bare;
    let check_variant = !literal && bare && bare_variants(site);
    let mut occupied = None;
    let needs_comma = matches!(site.following, Some(TokenKind::Ident | TokenKind::DotDot));
    let substitution = owner.substitution();
    let locals: HashMap<_, _> = needs_value
        .then(|| {
            let (anchor, before) = site.lexical_position();
            file.bindings_in_scope(anchor, before).visible
        })
        .into_iter()
        .flatten()
        .map(|binding| (binding.declaration.name, binding.ty))
        .collect();
    let mut candidates = Vec::new();
    for field in owner.fields(module, file, cancel)? {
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
                candidate.snippet = Some(format!("{}: $0,", field.name).into());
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

pub(super) fn field_type(
    ty: &Ty,
    substitution: Option<&TypeSubstitution<'_>>,
    cancel: &CancellationToken,
) -> Result<Option<Ty>, Cancelled> {
    let ty = match substitution {
        Some(substitution) => match substitution.apply(ty, cancel) {
            Ok(applied) => applied,
            Err(TypeTransformError::Cancelled) => return Err(Cancelled),
            Err(TypeTransformError::LimitExceeded | TypeTransformError::InvalidContract) => {
                return Ok(None);
            }
        },
        None if ty.contains_parameter() || ty.contains_self_type() => return Ok(None),
        None => ty.clone(),
    };
    Ok((!ty.is_unresolved()).then_some(ty))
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
    let table = facts.typed.type_table();
    for (id, range) in module.nodes.body_expression_sites(owner) {
        cancel.check()?;
        if range != span {
            continue;
        }
        let ExprKind::StructInit { path, .. } = module.expr(id).kind else {
            continue;
        };
        if let Some((variant, applied)) = table.named_variant(id) {
            return Ok(Some(FieldOwner {
                declaration: variant,
                applied: applied.cloned(),
            }));
        }
        let applied = table
            .expr_type(id)
            .filter(|ty| as_struct(ty).is_some())
            .or_else(|| {
                let reference = path.constructor_application()?;
                Some(table.type_ref(reference)?.ty.clone())
            });
        let owner = if let Some(initializer) = table.struct_init(id) {
            Some(&initializer.structure)
        } else {
            // An incomplete literal may lack inferred arguments but its path
            // can still select the checker-owned constructor.
            facts
                .declarations
                .struct_definition(path.names(&module.nodes), cancel)?
        };
        return Ok(owner.map(|declaration| FieldOwner {
            declaration,
            applied,
        }));
    }
    Ok(None)
}

fn pattern_owner<'a>(
    file: &FileQueries<'a>,
    span: Span,
    cancel: &CancellationToken,
) -> Result<Option<(FieldOwner<'a>, PatternId)>, Cancelled> {
    let Some(owner) = file.body_owner() else {
        return Ok(None);
    };
    let facts = file.facts();
    let module = &facts.lowered.module;
    let table = facts.typed.type_table();
    for (id, range) in module.nodes.body_pattern_sites(owner) {
        cancel.check()?;
        if range != span || !matches!(module.pattern(id).kind, PatternKind::Struct { .. }) {
            continue;
        }
        if let Some(variant) = table.pattern_variant_target(id) {
            return Ok(Some((
                FieldOwner {
                    declaration: variant,
                    applied: table.pattern_type(id).cloned(),
                },
                id,
            )));
        }
        // Even an empty field list records successful constructor matching.
        if table.pattern_fields(id).is_some()
            && let Some(ty) = table.pattern_type(id)
            && let Some(nominal) = as_struct(ty)
        {
            return Ok(Some((
                FieldOwner {
                    declaration: &nominal.declaration,
                    applied: Some(ty.clone()),
                },
                id,
            )));
        }
    }
    Ok(None)
}

fn as_struct(ty: &Ty) -> Option<&NominalTy> {
    match ty.kind() {
        TyKind::Struct(structure) | TyKind::ValueStruct(structure) => Some(structure),
        _ => None,
    }
}
