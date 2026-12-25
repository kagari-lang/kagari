//! Visible fields of the checked constructor or struct pattern at the cursor.

use super::{CompletionCandidate, CompletionKind, CompletionRelevance, CompletionSite, candidate};
use crate::file::FileQueries;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::definition::DefinitionId,
    span::Span,
};
use kagari_hir::hir::{expr::ExprKind, pattern::PatternKind};
use kagari_sema::{analysis::error::AnalysisError, db::ModuleView};
use kagari_syntax::ast::visit::NodeRef;
use kagari_types::ty::{
    NominalTy, Ty, TyKind,
    substitution::{TypeSubstitution, TypeTransformError},
};
use std::collections::{HashMap, HashSet};

struct FieldOwner<'a> {
    declaration: &'a DefinitionId,
    applied: Option<Ty>,
}

impl FieldOwner<'_> {
    fn substitution(&self) -> Option<TypeSubstitution<'_>> {
        self.applied
            .as_ref()
            .and_then(as_struct)
            .filter(|applied| &applied.declaration == self.declaration)
            .map(|applied| TypeSubstitution::for_owner(self.declaration, &applied.arguments))
    }
}

pub(super) fn expected_value(
    module: ModuleView<'_>,
    file: &FileQueries<'_>,
    literal: Span,
    name: &str,
    cancel: &CancellationToken,
) -> Result<Option<Ty>, AnalysisError> {
    let Some(owner) = literal_owner(file, literal, cancel)? else {
        return Ok(None);
    };
    let catalog = file.facts().aggregates.scope(cancel)?;
    let Some(structure) = catalog.structure(owner.declaration) else {
        return Ok(None);
    };
    for field in &structure.fields {
        cancel.check()?;
        if field.name == name
            && field
                .visibility
                .allows(field.owner.module(), module.identity())
        {
            return Ok(field_type(
                &field.ty,
                owner.substitution().as_ref(),
                cancel,
            )?);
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
    let mut written = HashSet::new();
    let mut needs_value = false;
    let owner = match node {
        NodeRef::StructExpr(expression) => {
            needs_value = true;
            for field in expression.field_list().fields() {
                cancel.check()?;
                let Some(name) = field.name() else { continue };
                if name.body_span() == replacement {
                    needs_value = field.data().value.is_none();
                } else if let Some(name) = name.text() {
                    written.insert(name);
                }
            }
            literal_owner(file, expression.body_span(), cancel)?
        }
        NodeRef::Pattern(pattern) => {
            for name in pattern.fields().filter_map(|field| field.name()) {
                cancel.check()?;
                if name.body_span() != replacement
                    && let Some(name) = name.text()
                {
                    written.insert(name);
                }
            }
            pattern_owner(file, pattern.body_span(), cancel)?
        }
        _ => None,
    };
    let Some(owner) = owner else {
        return Ok(Vec::new());
    };
    let catalog = facts.aggregates.scope(cancel)?;
    let Some(structure) = catalog.structure(owner.declaration) else {
        return Ok(Vec::new());
    };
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
    for field in &structure.fields {
        cancel.check()?;
        if written.contains(field.name.as_str())
            || !field
                .visibility
                .allows(field.owner.module(), module.identity())
        {
            continue;
        }
        let mut candidate = candidate(&field.declaration, CompletionKind::Field);
        candidate.relevance = CompletionRelevance::Local;
        let ty = field_type(&field.ty, substitution.as_ref(), cancel)?;
        if needs_value
            && ty
                .as_ref()
                .is_some_and(|ty| locals.get(&field.name) == Some(ty))
        {
            candidate.relevance = CompletionRelevance::Expected;
        } else if needs_value {
            candidate.insertion = Some(format!("{}: ", field.name));
        }
        candidate.detail = Some(ty.as_ref().unwrap_or(&field.ty).display_with(&|parameter| {
            structure
                .generic_params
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

fn field_type(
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
) -> Result<Option<FieldOwner<'a>>, Cancelled> {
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
        // Even an empty field list records successful constructor matching.
        if table.pattern_fields(id).is_some()
            && let Some(ty) = table.pattern_type(id)
            && let Some(nominal) = as_struct(ty)
        {
            return Ok(Some(FieldOwner {
                declaration: &nominal.declaration,
                applied: Some(ty.clone()),
            }));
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
