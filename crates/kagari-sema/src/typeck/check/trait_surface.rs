//! Validate source implementation declarations before building aggregate records.
//! Dynamic value eligibility is checked against the completed applied catalog in
//! `typeck::interfaces`, independently of local or imported declaration origin.

use crate::{
    declarations::Declarations,
    resolver::resolved::ResolvedName,
    typeck::{constraints, table::TypeTable, ty::display_type},
};
use kagari_hir::{hir::item::Item, lower::LoweredModule};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{
    language::Protocol,
    ownership::trait_impl_orphan_error,
    ty::{NominalTy, Ty, TyKind, matching::impl_headers_overlap},
};
use smallvec::SmallVec;

pub(super) fn validate_trait_surface(
    lowered: &LoweredModule,
    declarations: &Declarations,
    table: &mut TypeTable,
    diagnostics: &mut SmallVec<[Diagnostic; 4]>,
) {
    let mut seen_impls: Vec<(NominalTy, Ty)> = Vec::new();
    for impl_block in &lowered.module.headers.impls {
        let Some(reference) = &impl_block.trait_ref else {
            continue;
        };
        let trait_name = display_type(&lowered.module, reference.ty);
        let Some(target) = table.constraint(reference.ty) else {
            continue;
        };
        let id = target;
        let trait_def = declarations
            .definition_target(&id.declaration)
            .and_then(|target| match target {
                ResolvedName::Trait(local_id) => lowered
                    .module
                    .headers
                    .traits
                    .iter()
                    .find(|item| item.id == local_id),
                _ => None,
            });
        let imported_trait = declarations
            .imported_types()
            .by_declaration(&id.declaration);

        // Applied bounds require the completed implementation catalog. The
        // application pass validates these headers together with imported traits.
        let Some(for_ty) = impl_block
            .for_type
            .and_then(|ty| table.type_ref(ty))
            .map(|resolved| resolved.ty.clone())
            .filter(|ty| !ty.is_unresolved())
        else {
            diagnostics.push(
                Diagnostic::error(DiagnosticKind::InvalidTraitImpl {
                    trait_name: trait_name.to_string(),
                    type_name: "<missing>".to_string(),
                    reason: "impl target type is unknown".to_string(),
                })
                .with_span(lowered.module.item_site(Item::Impl(impl_block.id)).full),
            );
            continue;
        };
        let type_name = declarations.display_type(&for_ty);
        if id.arguments.iter().any(Ty::is_unresolved) {
            diagnostics.push(
                Diagnostic::error(DiagnosticKind::InvalidTraitImpl {
                    trait_name: trait_name.to_string(),
                    type_name,
                    reason: "impl trait argument is unknown".to_string(),
                })
                .with_span(lowered.module.item_site(Item::Impl(impl_block.id)).full),
            );
            continue;
        }

        if let Some(reason) = trait_impl_orphan_error(
            lowered.source.module_identity(),
            &id.declaration,
            &for_ty,
            &id.arguments,
        ) {
            diagnostics.push(
                Diagnostic::error(DiagnosticKind::InvalidTraitImpl {
                    trait_name: trait_name.clone(),
                    type_name,
                    reason: reason.into(),
                })
                .with_span(lowered.module.item_site(Item::Impl(impl_block.id)).full),
            );
            continue;
        }
        if seen_impls.iter().any(|(declaration, previous)| {
            declaration.declaration == id.declaration
                && impl_headers_overlap(previous, &declaration.arguments, &for_ty, &id.arguments)
        }) {
            diagnostics.push(
                Diagnostic::error(DiagnosticKind::InvalidTraitImpl {
                    trait_name: trait_name.to_string(),
                    type_name: type_name.clone(),
                    reason: "overlapping impl".to_string(),
                })
                .with_span(lowered.module.item_site(Item::Impl(impl_block.id)).full),
            );
            continue;
        }
        seen_impls.push((id.clone(), for_ty.clone()));

        let standard = Protocol::from_definition(&id.declaration);
        if standard.is_some_and(|kind| {
            !kind.host_implementable() && matches!((for_ty).kind(), TyKind::Host(_))
        }) {
            diagnostics.push(
                Diagnostic::error(DiagnosticKind::InvalidTraitImpl {
                    trait_name: trait_name.clone(),
                    type_name: type_name.clone(),
                    reason: "this language protocol does not support Host receivers".into(),
                })
                .with_span(lowered.module.item_site(Item::Impl(impl_block.id)).full),
            );
            continue;
        }
        let methods = if let Some(trait_def) = trait_def {
            trait_def
                .methods
                .iter()
                .filter_map(|method| {
                    impl_block
                        .methods
                        .iter()
                        .find(|implementation| implementation.name == method.name)
                        .map(|implementation| {
                            (
                                declarations
                                    .definition(ResolvedName::Function(method.function))
                                    .expect("trait method declaration")
                                    .clone(),
                                implementation.function,
                            )
                        })
                })
                .collect()
        } else {
            imported_trait
                .into_iter()
                .flat_map(|trait_type| &trait_type.trait_methods)
                .filter_map(|method| {
                    impl_block
                        .methods
                        .iter()
                        .find(|implementation| implementation.name == method.name)
                        .map(|implementation| (method.declaration.clone(), implementation.function))
                })
                .collect()
        };
        let parameters = impl_block
            .generic_params
            .iter()
            .filter_map(|parameter| declarations.generic_type(*parameter))
            .collect();
        let bounds = constraints::implementation_bounds(
            &lowered.module,
            impl_block,
            declarations,
            table.signature_facts(),
        );
        table.signature_mut().insert_implementation(
            declarations
                .impl_identity(impl_block.id)
                .expect("checked impl declaration identity")
                .clone(),
            id,
            for_ty,
            parameters,
            bounds,
            methods,
        );
    }
}
