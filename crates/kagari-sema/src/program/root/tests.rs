use crate::{
    db::{ProjectView, SemanticDb},
    program::{ProgramCheckError, RootVerdict},
    tests::{authored_sources, insert_import_test_source},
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

#[test]
fn free_contract_edits_recheck_aliases_and_the_owner_even_without_callers() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let mut db = SemanticDb::default();
    let client =
        "use pkg::api::pick as choose; fn read() -> i32 { choose() } fn keep() -> bool { true }";
    let root = insert_import_test_source(&mut sources, "app", client);
    let mut previous: Option<ProjectView> = None;
    for (result, body, unused, caller_errors, owner_errors) in [
        ("i32", "1", "i32", 0, 0),
        ("bool", "true", "i32", 1, 0),
        ("i32", "1", "i32", 0, 0),
        ("i32", "1", "bool", 0, 1),
        ("i32", "1", "i32", 0, 0),
    ] {
        let text =
            format!("pub fn pick() -> {result} {{ {body} }} fn unused() -> {unused} {{ 1 }}");
        let api = insert_import_test_source(&mut sources, "api", &text);
        let snapshot = sources.snapshot();
        let view = match &previous {
            Some(old) => {
                let edit = old
                    .physical_sources()
                    .with_projected_edits(snapshot.revision(), [snapshot.file(api).unwrap()])
                    .unwrap();
                let next = db.snapshot_edit(old, edit, api, &cancel).unwrap();
                assert!(next.signature_reuse().is_some());
                next
            }
            None => db.snapshot(snapshot.clone(), &cancel).unwrap(),
        };
        let cold = SemanticDb::default().snapshot(snapshot, &cancel).unwrap();
        let closed = view
            .closed_diagnostics_for([root, api], &cancel)
            .unwrap()
            .into_diagnostics();
        for (file, errors) in [(root, caller_errors), (api, owner_errors)] {
            let actual = view.diagnostics(file, &cancel).unwrap();
            assert_eq!(actual, cold.diagnostics(file, &cancel).unwrap());
            assert_eq!(closed[&file], actual);
            assert_eq!(actual.len(), errors, "{actual:?}");
            assert!(
                actual
                    .iter()
                    .all(|d| matches!(d.kind, DiagnosticKind::ReturnTypeMismatch { .. }))
            );
        }
        assert_eq!(
            view.check_root(root, &cancel).unwrap(),
            cold.check_root(root, &cancel).unwrap()
        );
        previous = Some(view);
    }
}

#[test]
fn adding_and_removing_a_candidate_rechecks_only_matching_receiver_reads() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let mut db = SemanticDb::default();
    let root = insert_import_test_source(&mut sources, "app", "use pkg::a as _; use pkg::b as _;");
    let [a,b] = [("a","Foo"),("b","Bar")].map(|(name,ty)| {
        let text = format!("use pkg::api::{{Mark, {ty}}}; fn take<T: Mark>(x:T) {{}} fn need(x:{ty}) {{ take(x); }}");
        insert_import_test_source(&mut sources,name,&text)
    });
    let mut previous: Option<ProjectView> = None;
    for (added, errors, affected) in [
        ("", 2, &[][..]),
        ("impl Mark for Foo {}", 1, &[a]),
        ("", 2, &[a]),
        ("impl Mark for Bar {}", 1, &[b]),
        ("impl Mark for Foo {}", 1, &[a, b]),
    ] {
        let text = format!("pub trait Mark {{}} pub struct Foo {{}} pub struct Bar {{}} {added}");
        let api = insert_import_test_source(&mut sources, "api", &text);
        let snapshot = sources.snapshot();
        let view = match &previous {
            Some(old) => {
                let edit = old
                    .physical_sources()
                    .with_projected_edits(snapshot.revision(), [snapshot.file(api).unwrap()])
                    .unwrap();
                let next = db.snapshot_edit(old, edit, api, &cancel).unwrap();
                let (_, pending) = next.root_check().pending.as_ref().expect("impl edit");
                assert_eq!(pending.size(), affected.len() + 1);
                assert!(pending.contains(&api));
                assert!(affected.iter().all(|id| pending.contains(id)));
                next
            }
            None => db.snapshot(snapshot.clone(), &cancel).unwrap(),
        };
        let cold = SemanticDb::default().snapshot(snapshot, &cancel).unwrap();
        let verdict = view.check_root(root, &cancel).unwrap();
        assert_eq!(verdict, cold.check_root(root, &cancel).unwrap());
        assert_eq!(verdict.errors, errors);
        for file in [a, b] {
            let actual = view.diagnostics(file, &cancel).unwrap();
            assert_eq!(actual, cold.diagnostics(file, &cancel).unwrap());
            assert!(
                actual
                    .iter()
                    .all(|d| matches!(d.kind, DiagnosticKind::GenericBoundNotSatisfied { .. })),
                "{actual:?}"
            );
        }
        previous = Some(view);
    }
}

#[test]
fn nested_bound_inference_invalidates_exact_blanket_and_open_receiver_reads() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let mut db = SemanticDb::default();
    let root = insert_import_test_source(
        &mut sources,
        "app",
        "use pkg::fixed as _; use pkg::open as _;",
    );
    let [fixed, open] = [("fixed", "", "Sink"), ("open", "<C>", "C")].map(|(name, params, ty)| {
        let text = format!(
            "use pkg::api::{{choose, Sink, Wrap}};
             fn probe{params}(x: Wrap<{ty}>) {{ val key = choose(true, x); }}"
        );
        insert_import_test_source(&mut sources, name, &text)
    });
    let base = include_str!("../../../tests/fixtures/analysis/incremental/declared_bound_api.kgr");
    let mut previous: Option<ProjectView> = None;
    // Only the nested obligation reads Accept. An unknown inner receiver
    // must observe every addition, even one disjoint from the fixed Sink.
    for (added, affected, valid) in [
        ("", &[][..], [false, false]),
        (
            "impl<T> Accept<bool, T> for Sink {}",
            &[fixed, open],
            [true, false],
        ),
        ("", &[fixed, open], [false, false]),
        (
            "impl<T, C> Accept<bool, T> for C {}",
            &[fixed, open],
            [true, true],
        ),
        ("", &[fixed, open], [false, false]),
        (
            "impl<T> Accept<bool, T> for Other {}",
            &[open],
            [false, false],
        ),
    ] {
        let api = insert_import_test_source(&mut sources, "api", &format!("{base}{added}"));
        let snapshot = sources.snapshot();
        let view = if let Some(old) = &previous {
            let edit = old
                .physical_sources()
                .with_projected_edits(snapshot.revision(), [snapshot.file(api).unwrap()])
                .unwrap();
            let next = db.snapshot_edit(old, edit, api, &cancel).unwrap();
            let (_, pending) = next.root_check().pending.as_ref().expect("impl edit");
            assert!(pending.contains(&api));
            for file in [fixed, open] {
                assert_eq!(
                    pending.contains(&file),
                    affected.contains(&file),
                    "{added}: {file:?}"
                );
            }
            next
        } else {
            db.snapshot(snapshot.clone(), &cancel).unwrap()
        };
        let cold = SemanticDb::default().snapshot(snapshot, &cancel).unwrap();
        let verdict = view.check_root(root, &cancel).unwrap();
        assert_eq!(verdict, cold.check_root(root, &cancel).unwrap());
        assert!(view.diagnostics(api, &cancel).unwrap().is_empty());
        for (file, valid) in [fixed, open].into_iter().zip(valid) {
            let actual = view.diagnostics(file, &cancel).unwrap();
            assert_eq!(actual, cold.diagnostics(file, &cancel).unwrap());
            assert_eq!(actual.is_empty(), valid, "{added}: {actual:?}");
            if !valid {
                assert!(
                    actual.iter().any(|d| matches!(
                        &d.kind,
                        DiagnosticKind::CannotInferGenericArgument { function_name, parameter }
                            if function_name == "choose" && parameter == "K"
                    )),
                    "{actual:?}"
                );
            }
        }
        previous = Some(view);
    }
}

#[test]
fn removing_an_impl_cannot_hide_a_glob_target_inside_a_comment() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let mut db = SemanticDb::default();
    let root = insert_import_test_source(
        &mut sources,
        "app",
        "use pkg::api::*; fn read() -> i32 { pick() }",
    );
    let prefix = "pub trait Mark {} pub struct Foo {} // note;";
    let suffix = "pub fn pick() -> i32 { 1 }";
    let api = insert_import_test_source(
        &mut sources,
        "api",
        &format!("{prefix}\nimpl Mark for Foo {{}}\n{suffix}"),
    );
    let old = db.snapshot(sources.snapshot(), &cancel).unwrap();
    assert_eq!(old.check_root(root, &cancel).unwrap().errors, 0);
    insert_import_test_source(&mut sources, "api", &format!("{prefix} {suffix}"));
    let snapshot = sources.snapshot();
    let edit = old
        .physical_sources()
        .with_projected_edits(snapshot.revision(), [snapshot.file(api).unwrap()])
        .unwrap();
    let next = db.snapshot_edit(&old, edit, api, &cancel).unwrap();
    let cold = SemanticDb::default().snapshot(snapshot, &cancel).unwrap();
    let expected = cold.check_root(root, &cancel).unwrap();
    assert_eq!(expected.errors, 1);
    assert_eq!(next.check_root(root, &cancel).unwrap(), expected);
    assert_eq!(
        next.diagnostics(root, &cancel).unwrap(),
        cold.diagnostics(root, &cancel).unwrap()
    );
}
