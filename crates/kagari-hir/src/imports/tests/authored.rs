use crate::{
    analysis::AnalysisDatabase,
    imports::{DirectiveResolution, ResolvedTarget},
    tests::authored_sources,
    types::TypeId,
};
use kagari_common::identity::DefinitionKind;
use kagari_source::{diagnostic::DiagnosticKind, source_database::SourceDatabase};
use kagari_types::declaration::names::NameNamespace;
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
    let snapshot = AnalysisDatabase::default()
        .declarations(sources, &cancel)
        .unwrap();
    for (name, type_owner) in [
        ("dual", Some("left")),
        ("split", Some("right")),
        ("variant", None),
    ] {
        let file = snapshot
            .files()
            .find(|f| f.source().module_identity().path_eq(&[name]))
            .unwrap();
        assert!(file.diagnostics().is_empty(), "{:?}", file.diagnostics());
        let mut selected = BTreeMap::new();
        for directive in &file.names().imports.directives {
            let DirectiveResolution::Named(outcomes) = &directive.resolution else {
                panic!("expected a named export")
            };
            for (namespace, outcome) in outcomes.iter() {
                let Some(target @ ResolvedTarget::Source(source)) = outcome.target() else {
                    continue;
                };
                let declarations = snapshot.file(source.unit.file).unwrap().declarations();
                let id = declarations
                    .definition(target.resolved(Some(&source.unit)))
                    .unwrap();
                let definition = declarations.definitions().resolve(*id).unwrap().to_path();
                assert!(selected.insert(namespace, definition).is_none());
            }
        }
        let ty = selected.remove(&NameNamespace::Type);
        assert_eq!(
            ty.as_ref().map(|ty| ty.module.package().as_str()),
            type_owner
        );
        if let Some(ty) = ty {
            let item = ty.path.last().unwrap();
            assert_eq!(
                (item.kind, item.name.as_str()),
                (DefinitionKind::Struct, "Token")
            );
        }
        let value = selected.remove(&NameNamespace::Value).unwrap();
        assert_eq!(value.module.package().as_str(), "left");
        let [enumeration, variant] = value.path.as_slice() else {
            panic!("expected enum variant owner")
        };
        assert_eq!(
            (enumeration.kind, enumeration.name.as_str()),
            (DefinitionKind::Enum, "Kind")
        );
        assert_eq!(
            (variant.kind, variant.name.as_str()),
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
    let snapshot = AnalysisDatabase::default()
        .snapshot(sources, &Default::default())
        .unwrap();
    let file = snapshot.file(root).unwrap();
    let diagnostics = file.result().diagnostics();
    assert!(
        matches!(diagnostics, [d] if matches!(&d.kind, DiagnosticKind::ImportNotPublic { path } if path == "exact::api::Private")),
        "{diagnostics:?}"
    );
    let [function] = file.signatures().facts().functions() else {
        panic!("expected the authored Native signature")
    };
    let TypeId::Struct(ty) = &function.params[0].ty else {
        panic!("Exposed must resolve to its original struct")
    };
    let target = file.definitions().resolve(ty.declaration).unwrap();
    assert!(target.module().path_eq(&["api", "hidden"]));
    assert_eq!(target.last().unwrap().name, "Secret");
}
