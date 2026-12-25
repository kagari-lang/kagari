use super::*;

use kagari_base::identity::ModuleIdentity;
use kagari_core_source::include_foundation;
use kagari_sema::db::SemanticDb;
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source_database::{SourceDatabase, SourceLayer},
};

const LIB: &str = include_str!("../../../tests/fixtures/lsp/refactor/lib.kgr");
const MATH: &str = include_str!("../../../tests/fixtures/lsp/refactor/math.kgr");
const A: &str = include_str!("../../../tests/fixtures/lsp/refactor/a.kgr");
const B: &str = include_str!("../../../tests/fixtures/lsp/refactor/b.kgr");
const APP: &str = include_str!("../../../tests/fixtures/lsp/refactor/app.kgr");

fn put(sources: &mut SourceDatabase, file: &str, module: ModuleIdentity, text: &str) -> FileId {
    sources.bind_module(file, module).unwrap();
    sources.set(file, text.into(), SourceLayer::Base).unwrap()
}

fn project(
    physical: &SourceSnapshot,
    app_dependency: Option<&str>,
    library: &str,
    cancel: &CancellationToken,
) -> Arc<ProjectView> {
    let mut packages = BTreeMap::from([(library.into(), PackageScope::default())]);
    if let Some(dependency) = app_dependency {
        packages.insert(
            "app".into(),
            PackageScope {
                dependency_aliases: [("lib".into(), dependency.into())].into(),
                ..Default::default()
            },
        );
    }
    let packages = PackageEnvironment::new(packages).unwrap();
    let source = physical
        .project_modules(
            |file| {
                packages
                    .scopes()
                    .contains_key(file.module_identity().package())
                    .then(|| file.module_identity().clone())
            },
            packages.clone(),
            cancel,
        )
        .unwrap();
    Arc::new(
        SemanticDb::default()
            .snapshot(include_foundation(source, cancel).unwrap(), cancel)
            .unwrap(),
    )
}

#[test]
fn trait_method_implementations_point_to_derive_requests_and_written_methods() {
    const MODEL: &str = include_str!("../../../tests/fixtures/lsp/derive-model.kgr");
    const CLIENT: &str = include_str!("../../../tests/fixtures/lsp/derive-client.kgr");
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let model = put(
        &mut sources,
        "model.kgr",
        ModuleIdentity::new("lib", ["model"]).unwrap(),
        MODEL,
    );
    let client = put(&mut sources, "lib.kgr", ModuleIdentity::root("lib"), CLIENT);
    let physical = sources.snapshot();
    let views = [project(&physical, None, "lib", &cancel)];
    let queries = WorkspaceQueries::new(&views, &views, &physical, None);
    let request = MODEL.find("Hash").unwrap();
    let written = CLIENT.find("hash(self)").unwrap();
    assert_eq!(
        queries
            .implementations(client, CLIENT.find("hash()").unwrap(), &cancel)
            .unwrap(),
        [
            physical_span(
                physical.file(model).unwrap(),
                Span::new(request, request + 4)
            ),
            physical_span(
                physical.file(client).unwrap(),
                Span::new(written, written + 4)
            ),
        ]
    );
}

#[test]
fn scope_and_alias_candidates_match_the_cold_scan_and_include_consumers() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let lib = put(&mut sources, "lib.kgr", ModuleIdentity::root("lib"), LIB);
    let math = put(
        &mut sources,
        "math.kgr",
        ModuleIdentity::new("lib", ["math"]).unwrap(),
        MATH,
    );
    let a = put(
        &mut sources,
        "a.kgr",
        ModuleIdentity::new("lib", ["a"]).unwrap(),
        A,
    );
    let b = put(
        &mut sources,
        "b.kgr",
        ModuleIdentity::new("lib", ["b"]).unwrap(),
        B,
    );
    let app = put(&mut sources, "app.kgr", ModuleIdentity::root("app"), APP);
    let physical = sources.snapshot();
    let lib_view = project(&physical, None, "lib", &cancel);
    let app_view = project(&physical, Some("lib"), "lib", &cancel);
    let owners = [lib_view.clone()];
    let consumers = [lib_view, app_view];
    let index = LexicalIndex::update(None, &physical, &cancel).unwrap();
    let cold = WorkspaceQueries::new(&owners, &consumers, &physical, None);
    let hot = WorkspaceQueries::new(&owners, &consumers, &physical, Some(&index));

    let offset = MATH.find("sum()").unwrap();
    let expected = cold.references(math, offset, true, &cancel).unwrap();
    assert_eq!(
        expected,
        hot.references(math, offset, true, &cancel).unwrap()
    );
    assert!(expected.iter().any(|location| location.file == app
        && APP[location.range.start..location.range.end] == *"damage"));
    let expected = cold
        .rename(math, offset, Some("total"), |_| true, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(
        Some(expected),
        hot.rename(math, offset, Some("total"), |_| true, &cancel)
            .unwrap()
    );

    let selected = hot.select(math, offset, &cancel).unwrap().unwrap();
    let candidates = hot.candidates(&selected.name, &cancel).unwrap().unwrap();
    let mut analyzed = BTreeSet::new();
    hot.visit(
        &consumers[1],
        &selected,
        &selected.scope,
        Some(&candidates),
        &cancel,
        |module, doc, _| {
            analyzed.insert((doc.id(), module.identity().clone()));
            Ok(())
        },
    )
    .unwrap();
    assert!(analyzed.iter().any(|(id, _)| *id == app));
    assert!(!analyzed.iter().any(|(id, _)| *id == a || *id == b));

    for (file, text, name, expected) in [
        (lib, LIB, "private_tick", a),
        (lib, LIB, "crate_tick", b),
        (a, A, "tick", b),
    ] {
        let offset = text.find(&format!("fn {name}")).unwrap() + 3;
        let plan = hot
            .rename(file, offset, Some("new_tick"), |_| true, &cancel)
            .unwrap()
            .unwrap();
        assert!(
            plan.changes
                .iter()
                .any(|location| location.file == expected)
        );

        // Rebind the exact edited input topology, then verify the caller still
        // resolves the changed spelling to the declared identifier.
        let mut updated = SourceDatabase::default();
        for document in physical.files() {
            let mut text = document.text().to_owned();
            for site in plan
                .changes
                .iter()
                .rev()
                .filter(|site| site.file == document.id())
            {
                text.replace_range(site.range.start..site.range.end, "new_tick");
            }
            put(
                &mut updated,
                document.name(),
                document.module_identity().clone(),
                &text,
            );
        }
        let updated = updated.snapshot();
        let view = project(&updated, None, "lib", &cancel);
        let caller = updated
            .files()
            .find(|doc| doc.name() == physical.file(expected).unwrap().name())
            .unwrap();
        let definition = view
            .queries()
            .definition_at(
                caller.id(),
                caller.text().find("new_tick()").unwrap(),
                &cancel,
            )
            .unwrap()
            .unwrap();
        assert_eq!(definition.name, "new_tick");
        assert_eq!(
            updated.file(definition.origin.file).unwrap().name(),
            physical.file(file).unwrap().name()
        );
    }
}

#[test]
fn rename_cannot_cross_a_capture_barrier_or_an_incomplete_match_guard() {
    let cancel = CancellationToken::default();
    for input in [
        "fn helper() {} fn f(taken:i32) { fn g() { helper();",
        "fn helper()->bool { true } fn f(x:i32) { match x { taken if helper()",
    ] {
        let mut sources = SourceDatabase::default();
        let file = put(&mut sources, "lib.kgr", ModuleIdentity::root("lib"), input);
        let physical = sources.snapshot();
        let views = [project(&physical, None, "lib", &cancel)];
        let queries = WorkspaceQueries::new(&views, &views, &physical, None);
        let rename = |name| {
            queries
                .rename(
                    file,
                    input.find("helper").unwrap(),
                    Some(name),
                    |_| true,
                    &cancel,
                )
                .unwrap()
        };
        let control = rename("available").unwrap();
        assert_eq!(control.changes.len(), 2, "{input}");
        assert!(rename("taken").is_none(), "{input}");
    }
}

#[test]
fn shared_use_with_different_provider_targets_cannot_be_renamed() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let caller = "fn run() -> i32 { lib::sum() }";
    let physical_id = put(
        &mut sources,
        "client.kgr",
        ModuleIdentity::root("app"),
        caller,
    );
    put(
        &mut sources,
        "lib-one.kgr",
        ModuleIdentity::root("lib-one"),
        MATH,
    );
    put(
        &mut sources,
        "lib-two.kgr",
        ModuleIdentity::root("lib-two"),
        MATH,
    );
    let physical = sources.snapshot();
    let one = project(&physical, Some("lib-one"), "lib-one", &cancel);
    let two = project(&physical, Some("lib-two"), "lib-two", &cancel);
    let offset = caller.find("sum()").unwrap();
    assert_ne!(
        one.queries()
            .definition_at(physical_id, offset, &cancel)
            .unwrap()
            .unwrap()
            .origin,
        two.queries()
            .definition_at(physical_id, offset, &cancel)
            .unwrap()
            .unwrap()
            .origin,
    );
    let owners = [one, two];
    let queries = WorkspaceQueries::new(&owners, &owners, &physical, None);
    assert!(
        queries
            .rename(physical_id, offset, None, |_| true, &cancel)
            .unwrap()
            .is_none()
    );
    assert!(
        queries
            .rename(physical_id, offset, Some("new_sum"), |_| true, &cancel)
            .unwrap()
            .is_none()
    );
}
