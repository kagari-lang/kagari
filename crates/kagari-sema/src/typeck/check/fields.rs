//! Check record fields and enum payloads in declaration order.

use crate::{
    DiagnosticBuffer,
    declarations::Declarations,
    typeck::{
        state::TypeCheckState,
        ty::{
            TypeContext, check_script_storage, display_type, needs_type_diagnostic, resolve_type_in,
        },
    },
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_hir::{
    collections::HashMap,
    hir::{
        ids::{FieldOwner, TypeRefId},
        item::Module,
    },
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::ty::Ty;

pub(super) fn check(
    module: &Module,
    declarations: &Declarations,
    type_table: &mut TypeCheckState,
    diagnostics: &mut DiagnosticBuffer,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    for (name, generic_params, fields, is_value) in module
        .headers
        .structs
        .iter()
        .map(|item| {
            (
                &item.name,
                &item.generic_params,
                &item.fields,
                item.is_value,
            )
        })
        .chain(
            module
                .headers
                .native_types
                .iter()
                .map(|item| (&item.name, &item.generic_params, &item.fields, false)),
        )
    {
        let mut field_names = HashMap::default();
        for field in fields {
            cancel.check()?;
            if is_value && field.writeability.is_var() {
                diagnostics.push(
                    Diagnostic::error(DiagnosticKind::InvalidValueStruct {
                        name: name.clone(),
                        reason: "fields must be declared with `val`",
                    })
                    .with_span(
                        module
                            .field_binding_span(field.id)
                            .expect("explicit var field"),
                    ),
                );
            }
            field_names
                .entry(&field.name)
                .and_modify(|&mut first| {
                    diagnostics.push(
                        Diagnostic::error(DiagnosticKind::DuplicateField {
                            struct_name: name.clone(),
                            name: field.name.clone(),
                        })
                        .with_span(module.field_site(field.id).name_or_full())
                        .with_related(module.field_site(first).name_or_full()),
                    );
                })
                .or_insert(field.id);
            let ty = member_type(
                module,
                field.ty,
                TypeContext {
                    declarations,
                    generics: generic_params,
                    self_type: None,
                    implementation: None,
                },
                type_table,
                diagnostics,
                cancel,
            );
            if matches!(field.id.owner(), FieldOwner::Struct(_)) {
                check_script_storage(&ty, || module.type_ref_span(field.ty), diagnostics);
            }
            type_table.insert_field_type(field.id, ty);
        }
    }

    for enumeration in &module.headers.enums {
        for variant in &enumeration.variants {
            if let Some(labels) = variant.shape.labels() {
                let mut seen = HashMap::default();
                for (slot, label) in labels.iter().enumerate() {
                    cancel.check()?;
                    seen.entry(label)
                        .and_modify(|&mut first| {
                            let span = module
                                .variant_label_span(variant.id, slot)
                                .unwrap_or_else(|| module.variant_site(variant.id).full);
                            let mut diagnostic =
                                Diagnostic::error(DiagnosticKind::DuplicateField {
                                    struct_name: format!("{}::{}", enumeration.name, variant.name),
                                    name: label.clone(),
                                })
                                .with_span(span);
                            if let Some(previous) = module.variant_label_span(variant.id, first) {
                                diagnostic = diagnostic.with_related(previous);
                            }
                            diagnostics.push(diagnostic);
                        })
                        .or_insert(slot);
                }
            }
            for payload in &variant.payload {
                cancel.check()?;
                let ty = member_type(
                    module,
                    *payload,
                    TypeContext {
                        declarations,
                        generics: &enumeration.generic_params,
                        self_type: None,
                        implementation: None,
                    },
                    type_table,
                    diagnostics,
                    cancel,
                );
                check_script_storage(&ty, || module.type_ref_span(*payload), diagnostics);
            }
        }
    }
    Ok(())
}

fn member_type(
    module: &Module,
    annotation: TypeRefId,
    context: TypeContext<'_>,
    type_table: &mut TypeCheckState,
    diagnostics: &mut DiagnosticBuffer,
    cancel: &CancellationToken,
) -> Ty {
    let ty = resolve_type_in(module, annotation, context, type_table, cancel);
    if needs_type_diagnostic(&ty) {
        diagnostics.push(context.unknown_type(
            module,
            annotation,
            DiagnosticKind::UnknownTypeAnnotation {
                type_name: display_type(module, annotation),
            },
            cancel,
        ));
    }
    ty
}
