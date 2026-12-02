//! The trait's owning package and the order of the input types decide locality.
use crate::{analysis::AnalysisDatabase, tests::authored_sources};
use kagari_source::{diagnostic::DiagnosticKind, source_database::SourceDatabase};

#[test]
fn trait_package_and_ordered_inputs_control_orphans() {
    let cancel = Default::default();
    let api_source = include_str!("../../../tests/fixtures/native/orphan_trait.kgr");
    let basic = include_str!("../../../tests/fixtures/native/orphan_foreign.kgr");
    for (package, scenario, text, rejection) in [
        ("game", "local trait", basic, None),
        (
            "plugin",
            "foreign inputs",
            basic,
            Some("must own the trait or an input type"),
        ),
        (
            "plugin",
            "local receiver",
            include_str!("../../../tests/fixtures/native/orphan_local_receiver.kgr"),
            None,
        ),
        (
            "plugin",
            "uncovered receiver",
            include_str!("../../../tests/fixtures/native/orphan_uncovered.kgr"),
            Some("uncovered impl parameter"),
        ),
        (
            "plugin",
            "covered receiver",
            include_str!("../../../tests/fixtures/native/orphan_covered.kgr"),
            None,
        ),
        (
            "plugin",
            "local type behind array",
            include_str!("../../../tests/fixtures/native/orphan_foreign_outer.kgr"),
            Some("must own the trait or an input type"),
        ),
    ] {
        let mut docs = SourceDatabase::default();
        let alias = [("plugin", "game", "game")];
        let inputs = authored_sources(
            &mut docs,
            [("game", "api", api_source), (package, "compat", text)],
            if package == "plugin" { &alias } else { &[] },
        );
        let root = inputs
            .files()
            .find(|f| f.module_identity().path_eq(&["compat"]))
            .unwrap();
        let importer = root.module_identity().clone();
        let root = root.id();
        let api = inputs
            .files()
            .find(|f| f.module_identity().path_eq(&["api"]))
            .unwrap()
            .module_identity()
            .clone();
        let mut db = AnalysisDatabase::default();
        let snapshot = db.snapshot(inputs, &cancel).unwrap();
        let file = snapshot.file(root).unwrap();
        let diagnostics = file.result().diagnostics();
        if let Some(reason) = rejection {
            assert!(
                matches!(diagnostics, [d] if matches!(&d.kind, DiagnosticKind::InvalidTraitImpl { reason: actual, .. } if actual.contains(reason))),
                "{scenario}: {diagnostics:?}"
            );
            assert!(snapshot.check_program(root, &cancel).is_err());
        } else {
            assert!(diagnostics.is_empty(), "{scenario}: {diagnostics:?}");
            snapshot.check_program(root, &cancel).unwrap();
            let header = file
                .result()
                .facts()
                .aggregates
                .implementations()
                .find(|item| file.definitions().resolve(item.id).unwrap().module() == &importer)
                .unwrap();
            assert_eq!(
                file.definitions()
                    .resolve(header.trait_type.declaration)
                    .unwrap()
                    .module(),
                &api
            );
        }
    }
}
