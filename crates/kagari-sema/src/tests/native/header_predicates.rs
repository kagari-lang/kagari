use crate::db::SemanticDb;
use kagari_base::identity::ModuleIdentity;
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer},
};

#[test]
fn authored_header_predicates_check_the_applied_type_at_the_use_site() {
    let identity = |name: &str| ModuleIdentity::new("headers", [name]).unwrap();
    let mut sources = SourceDatabase::default();
    sources.bind_module("api.kgr", identity("api")).unwrap();
    let api = sources
        .set(
            "api.kgr",
            include_str!("../../../tests/fixtures/native/header-provider.kgr").into(),
            SourceLayer::Base,
        )
        .unwrap();
    sources.bind_module("client.kgr", identity("user")).unwrap();
    let client = include_str!("../../../tests/fixtures/native/header-client.kgr");
    let file = sources
        .set("client.kgr", client.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = SemanticDb::default()
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let provider = snapshot.module(api).unwrap();
    assert!(
        provider
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        provider.analyze(&Default::default()).unwrap().diagnostics()
    );
    let diagnostics = snapshot
        .module(file)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .diagnostics();
    assert!(
        matches!(diagnostics, [d] if matches!(&d.kind, DiagnosticKind::GenericBoundNotSatisfied { type_name, trait_name } if type_name == "Box<bool>" && trait_name == "Marker")),
        "{diagnostics:?}"
    );
    let span = diagnostics[0].span.unwrap();
    assert_eq!(&client[span.start..span.end], "bad");
}
