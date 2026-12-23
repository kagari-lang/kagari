use crate::{
    db::{ProjectView, SemanticDb},
    program::{ProgramCheckError, RootVerdict},
    tests::authored_sources,
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_hir::imports::ModuleOrderError;
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer},
};

#[test]
fn completed_root_follows_discard_imports_without_filtering_hidden_errors() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let mut db = SemanticDb::default();
    let mut previous: Option<ProjectView> = None;
    for (imports, errors) in [
        ("", 0),
        ("use admin as _;", 1),
        ("", 0),
        ("use missing as _;", 1),
    ] {
        let snapshot = authored_sources(
            &mut sources,
            [
                ("server", "", imports),
                ("admin", "", "fn invalid() -> i32 { true }"),
            ],
            &[("server", "admin", "admin")],
        );
        let root = snapshot
            .module(&ModuleIdentity::root("server"))
            .unwrap()
            .id();
        let admin = snapshot
            .module(&ModuleIdentity::root("admin"))
            .unwrap()
            .id();
        let view = match previous.as_ref() {
            Some(prior) => db
                .snapshot_edit(prior, snapshot.clone(), root, &cancel)
                .unwrap(),
            None => db.snapshot(snapshot.clone(), &cancel).unwrap(),
        };
        let open = view.diagnostics(root, &cancel).unwrap();
        let verdict = view.check_root(root, &cancel).unwrap();
        assert_eq!(
            verdict,
            RootVerdict {
                root,
                revision: snapshot.revision(),
                errors
            }
        );
        // Cold verdicts include unopened members without pinning their typed bodies.
        assert!(view.module(admin).unwrap().checked_analysis().is_none());
        let fresh = SemanticDb::default().snapshot(snapshot, &cancel).unwrap();
        match fresh.check_program(root, &cancel) {
            Ok(_) => {
                assert_eq!(verdict.errors, 0);
                assert!(open.is_empty());
            }
            Err(ProgramCheckError::Diagnostics(items)) => {
                assert!(open.is_empty());
                assert_eq!(items.len(), verdict.errors);
                assert_eq!(items[0].file, admin);
                assert!(matches!(
                    items[0].diagnostic.kind,
                    DiagnosticKind::ReturnTypeMismatch { .. }
                ));
            }
            Err(ProgramCheckError::Graph(ModuleOrderError::InvalidImports(owner))) => {
                assert_eq!(owner, ModuleIdentity::root("server"));
                assert_eq!(open.len(), verdict.errors);
            }
            other => panic!("unexpected program result {other:?}"),
        }
        let stop = CancellationToken::default();
        stop.cancel();
        assert!(matches!(
            view.check_root(root, &stop),
            Err(ProgramCheckError::Cancelled)
        ));
        previous = Some(view);
    }
}

#[test]
fn inline_root_counts_physical_parse_failure_once_across_logical_views() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let root = sources
        .set(
            "broken.kgr",
            "mod a { pub fn f() {}".into(),
            SourceLayer::Base,
        )
        .unwrap();
    let view = SemanticDb::default()
        .snapshot(sources.snapshot(), &cancel)
        .unwrap();
    let child = view
        .modules()
        .find(|module| module.source().id() != root)
        .unwrap();
    assert!(child.analyze(&cancel).unwrap().diagnostics().is_empty());
    let errors = view.diagnostics(root, &cancel).unwrap();
    assert_eq!(errors.len(), 1);
    assert!(matches!(errors[0].kind, DiagnosticKind::ExpectedBlockEnd));
    assert_eq!(
        view.check_root(child.source().id(), &cancel)
            .unwrap()
            .errors,
        1
    );
    assert_eq!(view.check_root(root, &cancel).unwrap().errors, 1);
}

#[test]
fn coalesced_body_edits_preserve_other_errors_until_their_own_repair() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let mut db = SemanticDb::default();
    let mut previous: Option<ProjectView> = None;
    for (body, nested, other, errors) in [
        ("true", "false", "false", Some(3)),
        ("false", "false", "false", None),
        ("21", "false", "false", Some(2)),
        ("21", "false", "42", Some(1)),
        ("21", "7", "42", Some(0)),
        // An empty result from the last root cannot clear a new error.
        ("true", "7", "42", Some(1)),
    ] {
        let first = format!(
            "fn change() -> i32 {{ {body} }} mod inner {{ fn nested() -> i32 {{ {nested} }} }}"
        );
        let second = format!("fn other() -> i32 {{ {other} }}");
        let snapshot = authored_sources(
            &mut sources,
            [
                ("server", "", first.as_str()),
                ("server", "helper", second.as_str()),
            ],
            &[],
        );
        let root = snapshot
            .module(&ModuleIdentity::root("server"))
            .unwrap()
            .id();
        let edited = if other == "42" && nested == "false" {
            snapshot
                .module(&ModuleIdentity::new("server", ["helper"]).unwrap())
                .unwrap()
                .id()
        } else {
            root
        };
        let view = match previous.as_ref() {
            Some(prior) => {
                let projected = prior
                    .physical_sources()
                    .with_projected_edits(snapshot.revision(), [snapshot.file(edited).unwrap()])
                    .unwrap();
                let view = db.snapshot_edit(prior, projected, edited, &cancel).unwrap();
                assert!(view.signature_reuse().is_some(), "{first}");
                view
            }
            None => db.snapshot(snapshot.clone(), &cancel).unwrap(),
        };
        if let Some(expected) = errors {
            let verdict = view.check_root(root, &cancel).unwrap();
            assert_eq!(verdict.errors, expected);
            assert_eq!(verdict.revision, snapshot.revision());
            let fresh = SemanticDb::default()
                .snapshot(snapshot.clone(), &cancel)
                .unwrap();
            assert_eq!(fresh.check_root(root, &cancel).unwrap(), verdict);
            if edited != root {
                // Only the replacement should be checked for this verdict.
                assert!(view.module(root).unwrap().checked_analysis().is_none());
            }
            let closed = view
                .closed_diagnostics_for(snapshot.files().map(|file| file.id()), &cancel)
                .unwrap()
                .into_diagnostics();
            for source in snapshot.files() {
                let id = source.id();
                assert!(view.module(id).unwrap().checked_analysis().is_none());
                let expected = fresh.diagnostics(id, &cancel).unwrap();
                assert_eq!(closed[&id], expected);
                assert_eq!(view.diagnostics(id, &cancel).unwrap(), expected);
            }
        } else {
            let stop = CancellationToken::default();
            stop.cancel();
            assert!(matches!(
                view.check_root(root, &stop),
                Err(ProgramCheckError::Cancelled)
            ));
        }
        previous = Some(view);
    }
}
