use crate::{
    db::SemanticDb,
    tests::{authored_sources, with_foundation_sources},
};
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceSnapshot},
};
use kagari_types::ty::TyKind;

fn capture(documents: &mut SourceDatabase, trait_source: &str, alias: &str) -> SourceSnapshot {
    let client = include_str!("../../../tests/fixtures/native/health-package-client.kgr");
    with_foundation_sources(authored_sources(
        documents,
        [("health_api", "", trait_source), ("acme-game", "", client)],
        &[("acme-game", alias, "health_api")],
    ))
}

#[test]
fn authored_host_impl_uses_the_importing_packages_selected_name() {
    let cancel = Default::default();
    let mut documents = SourceDatabase::default();
    let mut db = SemanticDb::default();
    let health = include_str!("../../../tests/fixtures/native/health.kgr");
    for alias in ["rules", "health_api"] {
        let source = capture(&mut documents, health, alias);
        let snapshot = db.snapshot(source, &cancel).unwrap();
        let file = snapshot
            .modules()
            .find(|file| file.source().module_identity().package().as_str() == "acme-game")
            .unwrap();
        if alias != "rules" {
            assert!(
                file.analyze(&Default::default())
                    .unwrap()
                    .diagnostics()
                    .iter()
                    .any(|diagnostic| matches!(
                        &diagnostic.kind,
                        DiagnosticKind::UnknownName { name } if name == "rules"
                    )),
                "{:?}",
                file.analyze(&Default::default()).unwrap().diagnostics()
            );
            continue;
        }
        let facts = file.analyze(&Default::default()).unwrap().facts();
        assert!(
            file.analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .is_empty(),
            "{:?}",
            file.analyze(&Default::default()).unwrap().diagnostics()
        );
        let implementation = facts
            .declarations
            .impl_identity(facts.lowered.module.headers.impls[0].id)
            .unwrap();
        let checked = facts
            .aggregates
            .implementation_signature(implementation)
            .unwrap();
        let health = &checked.trait_type.declaration;
        assert_eq!(health.module().package().as_str(), "health_api");
        assert!(health.module().is_root());
        assert_eq!(health.name(), Some("Health"));
        assert!(matches!((checked.for_type).kind(), TyKind::Host(_)));
    }
}

#[test]
fn source_host_impl_checks_visibility_and_the_selected_trait_contract() {
    let mut docs = SourceDatabase::default();
    let mut db = SemanticDb::default();
    for (text, reason) in [
        (
            include_str!("../../../tests/fixtures/native/health_return.kgr"),
            Some("return type expected `String`, found `i32`"),
        ),
        (
            include_str!("../../../tests/fixtures/native/health_receiver.kgr"),
            Some("receiver parameter differs"),
        ),
        (
            include_str!("../../../tests/fixtures/native/health_bound.kgr"),
            Some("generic bound differs"),
        ),
        (
            include_str!("../../../tests/fixtures/native/health_private.kgr"),
            None,
        ),
    ] {
        let sources = capture(&mut docs, text, "rules");
        let snapshot = db.snapshot(sources, &Default::default()).unwrap();
        let owner = snapshot
            .modules()
            .find(|file| file.source().module_identity().package().as_str() == "health_api")
            .unwrap();
        assert!(
            owner
                .analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .is_empty(),
            "{:?}",
            owner.analyze(&Default::default()).unwrap().diagnostics()
        );
        let host = snapshot
            .modules()
            .find(|file| file.source().module_identity().package().as_str() == "acme-game")
            .unwrap();
        let diagnostics = host.analyze(&Default::default()).unwrap().diagnostics();
        let [diagnostic] = diagnostics else {
            panic!("one Host impl diagnostic: {diagnostics:?}")
        };
        if let Some(reason) = reason {
            assert!(
                matches!(&diagnostic.kind, DiagnosticKind::TraitMethodMismatch { trait_name, method_name, reason: actual }
                if trait_name == "Health" && method_name == "hp" && actual == reason),
                "{diagnostic:?}"
            );
        } else {
            assert!(
                matches!(&diagnostic.kind, DiagnosticKind::ImportNotPublic { path } if path == "health_rules::Health"),
                "{diagnostic:?}"
            );
        }
        assert!(
            snapshot
                .check_program(host.source().id(), &Default::default())
                .is_err()
        );
    }
}
