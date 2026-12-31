//! Static signatures and ordinary runtime initializer checking, without const evaluation.

use crate::{
    DiagnosticBuffer,
    declarations::Declarations,
    resolver::resolved::ResolvedNames,
    typeck::{
        BodyTypeEnv, TypeIndexes,
        body::{BodyChecker, BodyContract},
        completion,
        state::TypeCheckState,
        ty::{check_script_storage, display_type, resolve_type},
    },
    types::TyExt,
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_hir::{
    collections::{HashMap, HashSet},
    hir::{
        ids::{BodyOwner, StaticId},
        item::Item,
    },
    lower::LoweredModule,
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind, Severity};
use kagari_types::ty::Ty;

/// Resolve every explicit annotation before any initializer is visited.
pub(super) fn signatures(
    lowered: &LoweredModule,
    declarations: &Declarations,
    table: &mut TypeCheckState,
    diagnostics: &mut DiagnosticBuffer,
    cancel: &CancellationToken,
) -> HashMap<StaticId, Ty> {
    let mut result = HashMap::default();
    let mut local_names = HashMap::default();
    for item in &lowered.module.headers.statics {
        if cancel.check().is_err() {
            break;
        }
        if let Some(owner) = item.owner {
            local_names
                .entry((owner, item.name.as_str()))
                .and_modify(|&mut first| {
                    let name = |id| lowered.module.item_site(Item::Static(id)).name_or_full();
                    diagnostics.push(
                        Diagnostic::error(DiagnosticKind::DuplicateDeclaration {
                            name: item.name.clone(),
                        })
                        .with_span(name(item.id))
                        .with_related(name(first)),
                    );
                })
                .or_insert(item.id);
        }
        let ty = if let Some(annotation) = item.ty {
            let ty = resolve_type(&lowered.module, annotation, declarations, table, cancel);
            if ty.is_unresolved() {
                diagnostics.push(
                    Diagnostic::error(DiagnosticKind::UnknownTypeAnnotation {
                        type_name: display_type(&lowered.module, annotation),
                    })
                    .with_span(lowered.module.type_ref_span(annotation)),
                );
            }
            check_script_storage(
                &ty,
                || lowered.module.type_ref_span(annotation),
                diagnostics,
            );
            ty
        } else {
            diagnostics.push(
                Diagnostic::error(DiagnosticKind::ExpectedType)
                    .with_span(lowered.module.item_site(Item::Static(item.id)).full),
            );
            Ty::error()
        };
        result.insert(item.id, ty);
    }
    result
}

pub(super) fn initializers(
    lowered: &LoweredModule,
    names: &ResolvedNames,
    indexes: TypeIndexes<'_>,
    table: &mut TypeCheckState,
    diagnostics: &mut DiagnosticBuffer,
) -> Result<HashSet<StaticId>, Cancelled> {
    indexes.cancel.check()?;
    let shared_valid = !diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == Severity::Error);
    let mut valid = HashSet::default();
    for item in &lowered.module.headers.statics {
        indexes.cancel.check()?;
        let initializer = lowered.module.static_initializer(item.id);
        let diagnostic_start = diagnostics.len();
        let expected = indexes
            .signatures
            .static_type(item.id)
            .cloned()
            .unwrap_or(Ty::error());
        let mut checker = BodyChecker::new(
            lowered,
            names,
            indexes,
            diagnostics,
            table,
            BodyContract::initializer(
                indexes.declarations,
                &item.name,
                expected.clone(),
                lowered.module.expr_span(initializer),
            ),
        );
        let actual =
            checker.solve_initializer(initializer, &mut BodyTypeEnv::default(), Some(&expected));
        checker.finish()?;
        if completion::expr_can_complete(
            &lowered.module,
            names,
            table,
            initializer,
            indexes.cancel,
        )? && actual.conflicts_with(&expected)
        {
            let mut diagnostic = Diagnostic::error(DiagnosticKind::AssignmentTypeMismatch {
                expected: indexes.declarations.display_type(&expected),
                found: indexes.declarations.display_type(&actual),
            })
            .with_span(lowered.module.expr_span(initializer));
            if let Some(annotation) = item.ty {
                diagnostic = diagnostic.with_related(lowered.module.type_ref_span(annotation));
            }
            diagnostics.push(diagnostic);
        }
        table.record_body_diagnostics(
            &lowered.module,
            BodyOwner::Static(item.id),
            &mut diagnostics[diagnostic_start..],
            indexes.cancel,
        )?;
        if shared_valid
            && indexes.cancel.check().is_ok()
            && !diagnostics[diagnostic_start..]
                .iter()
                .any(|diagnostic| diagnostic.severity == Severity::Error)
        {
            valid.insert(item.id);
        }
    }
    indexes.cancel.check()?;
    Ok(valid)
}
