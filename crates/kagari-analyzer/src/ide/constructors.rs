//! Constructor facts shared by field completion, type navigation and missing-entry actions.

use crate::{
    file::{FileQueries, LabelOwner, VisibleBinding},
    ide::imports,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, definition::DefinitionId},
    span::Span,
};
use kagari_hir::hir::{
    expr::ExprKind,
    ids::{BodyOwner, ExprId},
};
use kagari_sema::{
    aggregates::VariantSignature,
    analysis::error::AnalysisError,
    db::ProjectView,
    declarations::{Declaration, DeclarationId},
    types::NamedGenericParam,
};
use kagari_source::diagnostic::DiagnosticKind;
use kagari_types::{
    names::NameNamespace,
    ty::{
        NominalTy, Ty, TyKind,
        substitution::{TypeSubstitution, TypeTransformError},
    },
};
use std::collections::HashMap;

pub(super) struct FieldOwner<'a> {
    // A struct definition or a selected named variant. The latter's binders
    // belong to its parent enum.
    pub(super) declaration: &'a DefinitionId,
    pub(super) applied: Option<Ty>,
}

pub(super) struct Field<'a> {
    pub(super) name: &'a str,
    pub(super) ty: &'a Ty,
    pub(super) declaration: &'a Declaration,
    pub(super) generics: &'a [NamedGenericParam],
    pub(super) visible: bool,
}

impl<'a> FieldOwner<'a> {
    /// A selected constructor is sufficient for labels, even when Sema
    /// could not assign slots to the written fields of a named variant.
    pub(super) fn checked(file: &FileQueries<'a>, id: ExprId) -> Option<Self> {
        let facts = file.facts();
        let table = facts.typed.type_table();
        if let Some((variant, applied)) = table.named_variant(id) {
            return Some(Self {
                declaration: variant,
                applied: applied.cloned(),
            });
        }
        Some(Self::structure(file, id, &table.struct_init(id)?.structure))
    }

    pub(super) fn structure(
        file: &FileQueries<'a>,
        id: ExprId,
        declaration: &'a DefinitionId,
    ) -> Self {
        let facts = file.facts();
        let table = facts.typed.type_table();
        let applied = table
            .expr_type(id)
            .filter(|ty| as_struct(ty).is_some())
            .or_else(|| {
                let ExprKind::StructInit { path, .. } = facts.lowered.module.expr(id).kind else {
                    return None;
                };
                Some(table.type_ref(path.constructor_application()?)?.ty.clone())
            });
        Self {
            declaration,
            applied,
        }
    }
}

impl FieldOwner<'_> {
    pub(super) fn substitution(&self) -> Option<TypeSubstitution<'_>> {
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

    pub(super) fn fields<'a>(
        &self,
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
                    .allows(field.owner.module(), file.module.identity()),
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

impl FileQueries<'_> {
    /// Reads and places already carry the applied field type. Only a label
    /// needs a substitution from its checked enclosing constructor or pattern.
    pub(crate) fn label_type(
        &self,
        id: &DefinitionId,
        label: LabelOwner,
        cancel: &CancellationToken,
    ) -> Result<Option<Ty>, Cancelled> {
        let facts = self.facts();
        let Some(field) = facts.aggregates.field(id) else {
            return Ok(None);
        };
        let owner = match label {
            LabelOwner::Constructor(expr) => FieldOwner::structure(self, expr, &field.owner),
            LabelOwner::Pattern(pattern) => FieldOwner {
                declaration: &field.owner,
                applied: facts.typed.type_table().pattern_type(pattern).cloned(),
            },
        };
        field_type(&field.ty, owner.substitution().as_ref(), cancel)
    }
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

pub(super) fn as_struct(ty: &Ty) -> Option<&NominalTy> {
    match ty.kind() {
        TyKind::Struct(structure) | TyKind::ValueStruct(structure) => Some(structure),
        _ => None,
    }
}

/// Only direct reads of parameters and locals. A same-named local static
/// can run its initializer on first access.
pub(super) fn shorthand_values(
    locals: impl IntoIterator<Item = VisibleBinding>,
) -> HashMap<String, Ty> {
    locals
        .into_iter()
        .filter(|binding| matches!(binding.declaration.id, DeclarationId::Binding(_)))
        .map(|binding| (binding.declaration.name, binding.ty))
        .collect()
}

/// Only Sema's coverage diagnostic proves which variants remain, including
/// partially covered payloads. An absent diagnostic is not a coverage set.
pub(super) fn uncovered<'a>(
    file: &FileQueries<'a>,
    owner: BodyOwner,
    scrutinee: Span,
    cancel: &CancellationToken,
) -> Result<Option<&'a [String]>, Cancelled> {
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
            return Ok(Some(uncovered_variants));
        }
    }
    Ok(None)
}

pub(super) fn pattern_suffix(variant: &VariantSignature) -> &'static str {
    if variant.shape.labels().is_some() {
        " { .. }"
    } else if variant.payload.is_empty() {
        ""
    } else {
        "(..)"
    }
}

/// A parameterless alias selects a single application. In a pattern it
/// must name the scrutinee's exact type, including its arguments.
pub(super) fn denotes_enum(
    file: &FileQueries<'_>,
    id: &DefinitionId,
    owner: &DefinitionId,
    expected: &Ty,
) -> bool {
    id == owner
        || file
            .facts()
            .declarations
            .imported_types()
            .alias(id)
            .is_some_and(|alias| {
                alias.parameters.is_empty() && alias.error.is_none() && &alias.target == expected
            })
}

pub(super) fn qualified_enum(
    view: &ProjectView,
    file: &FileQueries<'_>,
    owner: &DefinitionId,
    cancel: &CancellationToken,
) -> Result<Option<String>, AnalysisError> {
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
