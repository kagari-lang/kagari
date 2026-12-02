use crate::{
    analysis::AnalysisDatabase,
    tests::{authored_sources, with_foundation_sources},
    types::TypeId,
};
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceSnapshot},
};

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
    let mut db = AnalysisDatabase::default();
    let health = include_str!("../../../tests/fixtures/native/health.kgr");
    for alias in ["rules", "health_api"] {
        let source = capture(&mut documents, health, alias);
        let snapshot = db.snapshot(source, &cancel).unwrap();
        let file = snapshot
            .files()
            .find(|file| file.source().module_identity().package().as_str() == "acme-game")
            .unwrap();
        if alias != "rules" {
            assert!(
                file.result()
                    .diagnostics()
                    .iter()
                    .any(|diagnostic| matches!(
                        &diagnostic.kind,
                        DiagnosticKind::UnknownName { name } if name == "rules"
                    )),
                "{:?}",
                file.result().diagnostics()
            );
            continue;
        }
        let facts = file.result().facts();
        assert!(
            file.result().diagnostics().is_empty(),
            "{:?}",
            file.result().diagnostics()
        );
        let implementation = facts
            .declarations
            .impl_identity(facts.lowered.module.impls[0].id)
            .unwrap();
        let checked = facts
            .aggregates
            .implementation_signature(implementation)
            .unwrap();
        let health = file
            .definitions()
            .resolve(checked.trait_type.declaration)
            .unwrap();
        assert_eq!(health.module().package().as_str(), "health_api");
        assert!(health.module().is_root());
        assert_eq!(health.last().unwrap().name, "Health");
        assert!(matches!(checked.for_type, TypeId::Host(_)));
    }
}

#[test]
fn source_host_impl_checks_visibility_and_the_selected_trait_contract() {
    let mut docs = SourceDatabase::default();
    let mut db = AnalysisDatabase::default();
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
            .files()
            .find(|file| file.source().module_identity().package().as_str() == "health_api")
            .unwrap();
        assert!(
            owner.result().diagnostics().is_empty(),
            "{:?}",
            owner.result().diagnostics()
        );
        let host = snapshot
            .files()
            .find(|file| file.source().module_identity().package().as_str() == "acme-game")
            .unwrap();
        let diagnostics = host.result().diagnostics();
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
