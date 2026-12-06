use crate::{db::SemanticDb, tests::authored_sources};
use kagari_base::identity::DefinitionKind;
use kagari_hir::imports::{DirectiveResolution, ResolvedTarget};
use kagari_source::{diagnostic::DiagnosticKind, source_database::SourceDatabase};
use kagari_types::{names::NameNamespace, ty::TyKind};
use std::collections::BTreeMap;

#[test]
fn authored_facades_preserve_independent_type_and_value_namespace_slots() {
    let mut documents = SourceDatabase::default();
    let cancel = Default::default();
    let sources = authored_sources(
        &mut documents,
        [
            (
                "left",
                "",
                include_str!("../../../tests/fixtures/native/token_namespaces.kgr"),
            ),
            (
                "right",
                "",
                include_str!("../../../tests/fixtures/native/token_other.kgr"),
            ),
            (
                "app",
                "dual",
                include_str!("../../../tests/fixtures/native/token_dual_facade.kgr"),
            ),
            (
                "app",
                "split",
                include_str!("../../../tests/fixtures/native/token_split_facade.kgr"),
            ),
            (
                "app",
                "variant",
                include_str!("../../../tests/fixtures/native/token_variant_facade.kgr"),
            ),
        ],
        &[("app", "lib", "left"), ("app", "alt", "right")],
    );
    let snapshot = SemanticDb::default().snapshot(sources, &cancel).unwrap();
    for (name, type_owner) in [
        ("dual", Some("left")),
        ("split", Some("right")),
        ("variant", None),
    ] {
        let file = snapshot
            .modules()
            .find(|f| f.source().module_identity().path_eq(&[name]))
            .unwrap();
        assert!(
            file.signature_diagnostics(&Default::default())
                .unwrap()
                .is_empty(),
            "{:?}",
            file.signature_diagnostics(&Default::default()).unwrap()
        );
        let mut selected = BTreeMap::new();
        for directive in &file.names().imports.directives {
            let DirectiveResolution::Named(outcomes) = &directive.resolution else {
                panic!("expected a named export")
            };
            for (namespace, outcome) in outcomes.iter() {
                let Some(ResolvedTarget::Source(source)) = outcome.target() else {
                    continue;
                };
                let id = file.names().catalog.source_definition(source).unwrap();
                let definition = id.clone();
                assert!(selected.insert(namespace, definition).is_none());
            }
        }
        let ty = selected.remove(&NameNamespace::Type);
        assert_eq!(
            ty.as_ref().map(|ty| ty.module().package().as_str()),
            type_owner
        );
        if let Some(ty) = ty {
            assert_eq!(
                (ty.kind(), ty.name()),
                (Some(DefinitionKind::Struct), Some("Token"))
            );
        }
        let value = selected.remove(&NameNamespace::Value).unwrap();
        assert_eq!(value.module().package().as_str(), "left");
        let segments = value.segments();
        let [enumeration, variant] = segments.as_slice() else {
            panic!("expected enum variant owner")
        };
        assert_eq!(
            (enumeration.kind, enumeration.name),
            (DefinitionKind::Enum, "Kind")
        );
        assert_eq!(
            (variant.kind, variant.name),
            (DefinitionKind::Variant, "Token")
        );
        assert!(selected.is_empty());
    }
}

#[test]
fn authored_native_signature_can_use_a_public_reexport_but_not_a_private_sibling() {
    let sources = authored_sources(
        &mut SourceDatabase::default(),
        [
            (
                "exact",
                "api",
                include_str!("../../../tests/fixtures/native/exact-provider.kgr"),
            ),
            (
                "app",
                "bridge",
                include_str!("../../../tests/fixtures/native/exposed_client.kgr"),
            ),
        ],
        &[("app", "exact", "exact")],
    );
    let root = sources
        .files()
        .find(|f| f.module_identity().package().as_str() == "app")
        .unwrap()
        .id();
    let snapshot = SemanticDb::default()
        .snapshot(sources, &Default::default())
        .unwrap();
    let file = snapshot.module(root).unwrap();
    let diagnostics = file.analyze(&Default::default()).unwrap().diagnostics();
    assert!(
        matches!(diagnostics, [d] if matches!(&d.kind, DiagnosticKind::ImportNotPublic { path } if path == "exact::api::Private")),
        "{diagnostics:?}"
    );
    let [function] = file.signatures(&Default::default()).unwrap().functions() else {
        panic!("expected the authored Native signature")
    };
    let TyKind::Struct(ty) = function.params[0].ty.kind() else {
        panic!("Exposed must resolve to its original struct")
    };
    let target = ty.declaration.clone();
    assert!(target.module().path_eq(&["api", "hidden"]));
    assert_eq!(target.name().unwrap(), "Secret");
}
