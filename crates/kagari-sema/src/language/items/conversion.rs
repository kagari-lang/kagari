//! Identify the forward conversion from its defining scope and resolved method.
use crate::aggregates::traits::MethodSignature;
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_types::{
    language::{binding, conversion::ConversionAdapter},
    ty::TyKind,
};

pub(crate) fn is_try_from(owner: &DefinitionId) -> bool {
    owner.depth() == 1
        && owner.module().package() == "kagari-core"
        && owner.module().path_eq(&["convert"])
        && owner.kind() == Some(DefinitionKind::Trait)
        && owner.name() == Some("TryFrom")
        && owner.occurrence() == Some(0)
}

/// Extract the member IDs from the checked return type. `valid_in` separately checks
/// the input binder, `Self`, the projection receiver/interface and the complete shape.
pub(crate) fn relationship(
    owner: &DefinitionId,
    methods: &[MethodSignature],
) -> Option<ConversionAdapter> {
    let [method] = methods else { return None };
    let TyKind::Enum(result) = method.return_type.kind() else {
        return None;
    };
    let [_, error] = result.arguments.as_slice() else {
        return None;
    };
    let TyKind::Projection { member, .. } = error.kind() else {
        return None;
    };
    let [input] = method.params.as_slice() else {
        return None;
    };
    (method.name == "try_from"
        && method.default.is_none()
        && input.name != "self"
        && member.parent() == Some(owner)
        && member.kind() == Some(DefinitionKind::AssociatedType)
        && member.name() == Some("Error")
        && member.occurrence() == Some(0)
        && result.declaration == binding::result_declaration())
    .then_some(ConversionAdapter {
        method: method.id.clone(),
        error: member.clone(),
        result: result.declaration.clone(),
    })
}

#[cfg(test)]
mod tests {
    use crate::{
        db::SemanticDb,
        tests::{edit_source, with_foundation_sources},
        typeck::table::CallTarget,
    };
    use kagari_base::identity::DefinitionKind;
    use kagari_core_source::packaged_modules;
    use kagari_source::{
        diagnostic::DiagnosticKind, source::SourceFile, source_database::SourceSnapshot,
    };
    use kagari_types::{
        language::{Protocol, binding},
        ty::TyKind,
    };
    use std::sync::Arc;

    #[test]
    fn authored_try_from_rejects_a_different_result_constructor() {
        let cancel = Default::default();
        let convert = packaged_modules()
            .iter()
            .find(|m| *m.module_identity() == Protocol::From.module())
            .unwrap();
        // Both the forward method and its blanket still agree on a binary enum.
        // Agreement alone must not authorize that enum as the conversion result.
        let (sources, replacement) = edit_source(
            &with_foundation_sources(SourceSnapshot::default()),
            convert,
            |text| {
                text.replace(
                    "use core::result::Result;",
                    "use core::ops::ControlFlow as Result;",
                )
            },
        );
        let id = replacement.id();
        let mut db = SemanticDb::new("/app").unwrap();
        let snapshot = db.snapshot(sources, &cancel).unwrap();
        let file = snapshot.module(id).unwrap();
        let definitions = file.declarations();
        let signature = file
            .analyze(&Default::default())
            .unwrap()
            .facts()
            .aggregates
            .traits()
            .find(|item| super::is_try_from(&item.id))
            .unwrap();
        assert!(
            matches!((signature.methods[0].return_type).kind(), TyKind::Enum(result) if &result.declaration == definitions.canonical_source_name(&binding::control_flow_declaration()).unwrap())
        );
        let diagnostics = file.analyze(&Default::default()).unwrap().diagnostics();
        assert!(diagnostics.iter().any(|d| matches!(&d.kind, DiagnosticKind::InvalidLanguageRole { reason, .. } if reason == "invalid static conversion relationship")), "{diagnostics:?}");
        assert!(snapshot.check_program(id, &cancel).is_err());
    }

    #[test]
    fn authored_try_from_selects_only_the_core_forward_relationship() {
        let cancel = Default::default();
        let modules = packaged_modules();
        let convert = modules
            .iter()
            .find(|m| *m.module_identity() == Protocol::From.module())
            .unwrap();
        // Check the very same declarations under an ordinary owner. Only the
        // canonical module may claim From's lang attribute.
        let ordinary = Arc::new(SourceFile::new(
            "/app/convert.kgr",
            convert.text().replace("#[lang = \"from\"]", ""),
        ));
        let mut db = SemanticDb::new("/app").unwrap();

        let snapshot = db
            .snapshot(
                with_foundation_sources(SourceSnapshot::single_file(ordinary.clone())),
                &cancel,
            )
            .unwrap();
        snapshot.check_program(ordinary.id(), &cancel).unwrap();
        for (file, canonical) in [(convert.id(), true), (ordinary.id(), false)] {
            let file = snapshot.module(file).unwrap();
            let definitions = file.declarations();
            let facts = file.analyze(&Default::default()).unwrap().facts();
            let root = definitions
                .source_root(file.source().module_identity())
                .unwrap();
            let owner = definitions
                .member(root, DefinitionKind::Trait, "TryFrom", 0)
                .unwrap()
                .clone();
            let method = definitions
                .member(&owner, DefinitionKind::Method, "try_from", 0)
                .unwrap()
                .clone();
            let adapter = &facts.aggregates.trait_(&owner).unwrap().conversion_adapter;
            if canonical {
                let adapter = adapter.as_ref().unwrap();
                assert_eq!(adapter.method, method.clone());
                assert_eq!(
                    Some(adapter.error.clone()),
                    definitions
                        .member(&owner, DefinitionKind::AssociatedType, "Error", 0)
                        .cloned()
                );
                assert_eq!(
                    Some(adapter.result.clone()),
                    definitions
                        .canonical_source_name(&binding::result_declaration())
                        .cloned()
                );
            } else {
                assert!(adapter.is_none());
            }
            let hir = &facts.lowered.module;
            let forwarder = hir
                .headers
                .functions
                .iter()
                .find(|f| f.name == "try_into" && hir.function_body(f.id).is_some())
                .unwrap()
                .clone();
            let call = hir
                .block(hir.function_body(forwarder.id).unwrap())
                .tail_expr()
                .unwrap();
            let resolution = facts.typed.type_table().call_resolution(call).unwrap();
            assert!(
                matches!(&resolution.target, CallTarget::TraitMethod { method: target, interface } if *target == method && interface.declaration == owner)
            );
        }
    }
}
