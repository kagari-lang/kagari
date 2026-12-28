use super::*;
use crate::ide::highlight::OccurrenceKind;

use kagari_base::identity::ModuleIdentity;
use kagari_core_source::include_foundation;
use kagari_sema::db::SemanticDb;
use kagari_source::{
    diagnostic::DiagnosticKind,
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
    client: Option<&str>,
    library: &str,
    cancel: &CancellationToken,
) -> Arc<ProjectView> {
    let mut packages = BTreeMap::from([(library.into(), PackageScope::default())]);
    if let Some(client) = client {
        packages.insert(
            client.into(),
            PackageScope {
                dependency_aliases: [("lib".into(), library.into())].into(),
                ..Default::default()
            },
        );
    }
    let packages = PackageEnvironment::new(packages).unwrap();
    let source = physical
        .project_modules(
            |file| {
                if file.module_identity().package() == "app" {
                    return client.map(ModuleIdentity::root);
                }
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
fn receiver_implementations_follow_the_nominal_across_aliases_and_inline_modules() {
    const SOURCE: &str = include_str!("../../../tests/fixtures/lsp/refactor/impls.kgr");
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let file = put(&mut sources, "lib.kgr", ModuleIdentity::root("lib"), SOURCE);
    let physical = sources.snapshot();
    let views = [project(&physical, None, "lib", &cancel)];
    let index = LexicalIndex::update(None, &physical, &cancel).unwrap();
    let queries = WorkspaceQueries::new(&views, &views, &physical, Some(&index));
    let at = |name| {
        queries
            .implementations(file, SOURCE.find(name).unwrap(), &cancel)
            .unwrap()
    };
    let site = |text: &str| {
        let start = SOURCE.find(text).unwrap();
        physical_span(
            physical.file(file).unwrap(),
            Span::new(start, start + text.len()),
        )
    };
    let expected = [
        site("Debug"),
        site(
            &SOURCE
                [SOURCE.find("impl<T> State").unwrap()..SOURCE.find("\n\n    pub type").unwrap()],
        ),
        site("impl Light {}"),
        site("impl api::State<i32> {\n    const LEVEL: i32 = 7;\n}"),
        site("impl Named for Light {}"),
    ];
    assert_eq!(at("State<T>"), expected);
    assert_eq!(at("Flag ="), expected);
    assert_eq!(at("Light)"), expected);
    assert_eq!(at("Id<Light>"), expected);
    assert!(at("Id<T>").is_empty());
    assert_eq!(at("State {}"), [site("impl State {}")]);
    assert!(
        views[0]
            .modules()
            .all(|module| module.checked_analysis().is_none()),
        "selecting a typed receiver in a header must not force full module analysis"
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
    let app_view = project(&physical, Some("app"), "lib", &cancel);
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
    let candidates = hot
        .candidates(&selected.scope, &selected.name, &cancel)
        .unwrap()
        .unwrap();
    let mut analyzed = BTreeSet::new();
    hot.visit(
        &consumers[1],
        &selected,
        &selected.scope,
        Some(&candidates),
        &cancel,
        |module, doc, _, _| {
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
fn missing_names_never_redirect_renames_to_a_qualifier_or_a_later_field() {
    const INPUT: &str = include_str!("../../../tests/fixtures/lsp/refactor/recovered-names.kgr");
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let file = put(&mut sources, "lib.kgr", ModuleIdentity::root("lib"), INPUT);
    let physical = sources.snapshot();
    let views = [project(&physical, None, "lib", &cancel)];
    let queries = WorkspaceQueries::new(&views, &views, &physical, None);
    for invalid in ["unknown: _", "middle: _"] {
        assert_eq!(
            views[0]
                .queries()
                .definition_location(file, INPUT.find(invalid).unwrap(), &cancel)
                .unwrap(),
            None
        );
    }
    for (key, name, sites) in [
        (
            "Side + b",
            "Side",
            &["Side: i32", "Side);", "Side + b", "Side + c"][..],
        ),
        (
            "Shelf {\n        Left",
            "Shelf",
            &["Shelf {\n        Left", "Shelf::, 1"],
        ),
        ("middle: b", "middle", &["middle: i32", "middle: b"]),
        ("last: c", "last", &["last: i32", "last: c"]),
    ] {
        let offset = INPUT.find(key).unwrap();
        let plan = queries
            .rename(file, offset, Some("updated"), |_| true, &cancel)
            .unwrap()
            .unwrap_or_else(|| panic!("missing rename at {key}"));
        let expected = sites
            .iter()
            .map(|site| {
                let start = INPUT.find(site).unwrap();
                physical_span(
                    physical.file(file).unwrap(),
                    Span::new(start, start + name.len()),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(plan.changes, expected, "{key}");
        if matches!(name, "middle" | "last") {
            assert_eq!(
                views[0]
                    .queries()
                    .definition_location(file, offset, &cancel)
                    .unwrap(),
                Some(expected[0]),
                "{key} after a missing label"
            );
        }
    }
}

#[test]
fn alternative_patterns_share_one_identity_and_protect_shorthand_fields() {
    const INPUT: &str = include_str!("../../../tests/fixtures/lsp/refactor/alternatives.kgr");
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let file = put(&mut sources, "lib.kgr", ModuleIdentity::root("lib"), INPUT);
    let physical = sources.snapshot();
    let views = [project(&physical, None, "lib", &cancel)];
    let queries = WorkspaceQueries::new(&views, &views, &physical, None);
    let snapshot = views[0].queries();
    let hits = INPUT
        .match_indices("hit")
        .map(|(offset, name)| {
            physical_span(
                physical.file(file).unwrap(),
                Span::new(offset, offset + name.len()),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(hits.len(), 5);
    let second = hits[1].range.start;
    assert_eq!(
        snapshot
            .definition_at(file, second, &cancel)
            .unwrap()
            .unwrap()
            .origin,
        hits[0]
    );
    assert_eq!(
        queries.references(file, second, false, &cancel).unwrap(),
        hits[3..]
    );
    let highlights = snapshot
        .document_highlights(file, second, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(highlights.len(), hits.len());
    for (index, item) in highlights.iter().enumerate() {
        assert_eq!(item.span, hits[index].range);
        assert_eq!(
            item.kind,
            if index < 3 {
                OccurrenceKind::Text
            } else {
                OccurrenceKind::Read
            }
        );
    }
    let rename = |offset, name| {
        queries
            .rename(file, offset, name, |_| true, &cancel)
            .unwrap()
    };
    let plan = rename(hits[4].range.start, Some("points")).unwrap();
    assert_eq!(plan.changes, hits);
    // An unused binding has no use in the guard or arm to expose this collision.
    let held = INPUT.find("held").unwrap();
    assert!(rename(held, Some("hit")).is_none());
    assert_eq!(rename(held, Some("_held")).unwrap().changes.len(), 3);
    for pattern in ["score, _", "score: i32)"] {
        let offset = INPUT.find(pattern).unwrap();
        assert!(rename(offset, None).is_none());
        assert!(rename(offset, Some("points")).is_none());
    }
}

#[test]
fn rename_respects_type_parameters_at_bare_type_sites() {
    const INPUT: &str = include_str!("../../../tests/fixtures/lsp/refactor/rename-types.kgr");
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let file = put(&mut sources, "lib.kgr", ModuleIdentity::root("lib"), INPUT);
    let physical = sources.snapshot();
    let views = [project(&physical, None, "lib", &cancel)];
    let queries = WorkspaceQueries::new(&views, &views, &physical, None);
    let rename = |offset, replacement| {
        queries
            .rename(file, offset, Some(replacement), |_| true, &cancel)
            .unwrap()
    };
    let user = INPUT.find("User").unwrap();
    let outer = INPUT.find("impl<T>").unwrap() + "impl<".len();
    let method = INPUT.find("U>").unwrap();
    let param = INPUT.find("V:").unwrap();
    assert!(rename(user, "T").is_none());
    assert!(rename(user, "i32").is_none());
    assert!(rename(outer, "U").is_none());
    assert!(rename(method, "T").is_none());
    assert!(rename(param, "W").is_none());
    assert!(rename(param, "i32").is_none());
    assert!(rename(INPUT.find("Bound").unwrap(), "V").is_none());

    // keep's T cannot capture a qualified name or a type in a named local function.
    let sites = INPUT
        .match_indices("Stable")
        .map(|(offset, _)| offset)
        .collect::<Vec<_>>();
    let plan = rename(sites[0], "T").unwrap();
    assert_eq!(
        plan.changes
            .iter()
            .map(|site| site.range.start)
            .collect::<Vec<_>>(),
        sites
    );
    assert_eq!(rename(method, "V").unwrap().changes.len(), 2);
}

#[test]
fn rename_follows_trait_paths_and_module_constants_in_range_patterns() {
    const INPUT: &str = include_str!("../../../tests/fixtures/lsp/refactor/rename-paths.kgr");
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let file = put(&mut sources, "lib.kgr", ModuleIdentity::root("lib"), INPUT);
    let physical = sources.snapshot();
    let views = [project(&physical, None, "lib", &cancel)];
    let queries = WorkspaceQueries::new(&views, &views, &physical, None);
    let rename = |offset, name| {
        queries
            .rename(file, offset, name, |_| true, &cancel)
            .unwrap()
    };
    let positions = |word: &str| {
        INPUT
            .match_indices(word)
            .map(|(at, _)| at)
            .collect::<Vec<_>>()
    };
    let check = |word: &str, expected: &[usize]| {
        let plan = rename(*expected.last().unwrap(), Some("updated")).unwrap();
        let ranges = plan
            .changes
            .iter()
            .map(|site| site.range)
            .collect::<Vec<_>>();
        assert_eq!(
            ranges,
            expected
                .iter()
                .map(|&at| Span::new(at, at + word.len()))
                .collect::<Vec<_>>(),
            "{word}"
        );
    };
    for name in ["policy", "Bounds", "START"] {
        check(name, &positions(name));
    }
    // The parameter shadows ordinary reads of LOW, but not range endpoints.
    let [constant, import, param, read, lower] = positions("LOW")[..] else {
        panic!("expected five LOW sites");
    };
    check("LOW", &[constant, import, lower]);
    check("LOW", &[param, read]);

    for offset in positions("Item").into_iter().chain(positions("BOTTOM")) {
        assert!(rename(offset, None).is_none());
        assert!(rename(offset, Some("updated")).is_none());
    }
}

#[test]
fn generic_receivers_follow_checked_members_even_after_projection_normalization() {
    const INPUT: &str = include_str!("../../../tests/fixtures/lsp/refactor/rename-types.kgr");
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let file = put(&mut sources, "lib.kgr", ModuleIdentity::root("lib"), INPUT);
    let physical = sources.snapshot();
    let views = [project(&physical, None, "lib", &cancel)];
    let queries = WorkspaceQueries::new(&views, &views, &physical, None);
    let rename = |offset, replacement| {
        queries
            .rename(file, offset, Some(replacement), |_| true, &cancel)
            .unwrap()
    };
    let positions = INPUT
        .match_indices('P')
        .map(|(start, _)| start)
        .collect::<Vec<_>>();
    assert_eq!(positions.len(), 5);
    for &prefix in &positions[2..] {
        let definition = views[0]
            .queries()
            .definition_at(file, prefix, &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(definition.origin.range.start, positions[0]);
    }
    let edits = rename(positions[3], "R").unwrap().changes;
    assert_eq!(
        edits
            .iter()
            .map(|site| site.range.start)
            .collect::<Vec<_>>(),
        positions
    );
    // Owner::LIMIT would move from a concrete constant to the trait contract.
    assert!(rename(INPUT.find("Owner").unwrap(), "P").is_none());

    // A real module shadows the parameter for this ordinary type lookup.
    let real = INPUT.find("Real>").unwrap();
    let changes = rename(real, "R").unwrap().changes;
    assert_eq!(
        changes
            .iter()
            .map(|site| site.range.start)
            .collect::<Vec<_>>(),
        [real, INPUT.find("Real,").unwrap()]
    );
}

#[test]
fn rename_checks_changed_imports_and_globs_without_analyzing_untouched_bodies() {
    const INPUT: &str = include_str!("../../../tests/fixtures/lsp/refactor/rename-imports.kgr");
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let file = put(&mut sources, "lib.kgr", ModuleIdentity::root("lib"), INPUT);
    let glob = put(
        &mut sources,
        "glob.kgr",
        ModuleIdentity::new("lib", ["glob"]).unwrap(),
        include_str!("../../../tests/fixtures/lsp/refactor/glob.kgr"),
    );
    let physical = sources.snapshot();
    let views = [project(&physical, None, "lib", &cancel)];
    let index = LexicalIndex::update(None, &physical, &cancel).unwrap();
    let queries = WorkspaceQueries::new(&views, &views, &physical, Some(&index));
    let rename = |old: &str, replacement| {
        queries
            .rename(
                file,
                INPUT.find(old).unwrap(),
                Some(replacement),
                |_| true,
                &cancel,
            )
            .unwrap()
    };
    // The named import would silently take over the untouched second().
    assert!(rename("first", "second").is_none());
    // A strong declaration hides exposed in the facade. The new name
    // reaches a consumer with neither spelling in its source.
    assert!(rename("exposed", "occupied").is_none());
    // The untouched type import would also start binding a value named second.
    assert!(rename("exposed", "Reserved").is_none());
    assert!(views[0].module(glob).unwrap().checked_analysis().is_none());
    // An associated function's module alias can itself be re-exported.
    assert!(rename("forwarded", "available").is_none());
    let plan = rename("protected", "available").unwrap();
    let edited: Vec<_> = plan.changes.iter().map(|site| site.range.start).collect();
    assert_eq!(
        edited,
        [
            INPUT.find("protected").unwrap(),
            INPUT.rfind("protected").unwrap()
        ]
    );
}

const UNIT_SHADOWS: &str = include_str!("../../../tests/fixtures/lsp/refactor/unit-unshadow.kgr");

#[test]
fn rename_cannot_reveal_a_constructor_behind_a_pattern_binding() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let file = put(
        &mut sources,
        "lib.kgr",
        ModuleIdentity::root("lib"),
        UNIT_SHADOWS,
    );
    let physical = sources.snapshot();
    let views = [project(&physical, None, "lib", &cancel)];
    let diagnostics = views[0].diagnostics(file, &cancel).unwrap();
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let queries = WorkspaceQueries::new(&views, &views, &physical, None);
    let rename = |offset, name| {
        queries
            .rename(file, offset, name, |_| true, &cancel)
            .unwrap()
    };
    // Removing a module-level mask can expose the glob in a different body
    // or module, without editing the affected declaration.
    for text in ["pub fn Token", "\n    fn Token", "as Token"] {
        let offset = UNIT_SHADOWS.find(text).unwrap() + text.len() - "Token".len();
        assert!(rename(offset, None).is_some(), "{text}");
        assert!(rename(offset, Some("saved")).is_none(), "{text}");
    }
    for name in ["local", "input", "payload", "nested", "count"] {
        let offset = UNIT_SHADOWS.find(name).unwrap();
        for constructor in ["Token", "Wrap"] {
            assert!(
                rename(offset, Some(constructor)).is_none(),
                "{name} -> {constructor}"
            );
        }
        assert!(rename(offset, Some("Alias")).is_some(), "{name}");
    }
    // Only the initializer of the second declaration reads the first local.
    let plain = UNIT_SHADOWS.find("local = input").unwrap();
    let changes = rename(plain, Some("Alias")).unwrap().changes;
    assert_eq!(
        changes.iter().map(|s| s.range.start).collect::<Vec<_>>(),
        [
            plain,
            UNIT_SHADOWS.find("local = local;").unwrap() + "local = ".len()
        ]
    );
    let mut edited = UNIT_SHADOWS.to_owned();
    for site in changes.iter().rev() {
        edited.replace_range(site.range.start..site.range.end, "Alias");
    }
    sources.set("lib.kgr", edited, SourceLayer::Base).unwrap();
    let updated = sources.snapshot();
    let views = [project(&updated, None, "lib", &cancel)];
    let diagnostics = views[0].diagnostics(file, &cancel).unwrap();
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    let reverse = WorkspaceQueries::new(&views, &views, &updated, None)
        .rename(
            file,
            changes[1].range.start,
            Some("local"),
            |_| true,
            &cancel,
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        reverse.changes.iter().map(|s| s.range).collect::<Vec<_>>(),
        changes.iter().map(|s| s.range).collect::<Vec<_>>()
    );
}

#[test]
fn surviving_strong_value_blocks_a_revealed_glob_constructor() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let input = UNIT_SHADOWS.replace(
        "use crate::facade::*;",
        "use crate::facade::*;\n    fn Token() {}",
    );
    let file = put(&mut sources, "lib.kgr", ModuleIdentity::root("lib"), &input);
    let physical = sources.snapshot();
    let views = [project(&physical, None, "lib", &cancel)];
    let offset = input.find("pub fn Token").unwrap() + "pub fn ".len();
    let plan = WorkspaceQueries::new(&views, &views, &physical, None)
        .rename(file, offset, Some("saved"), |_| true, &cancel)
        .unwrap()
        .unwrap();
    let [site] = plan.changes.as_slice() else {
        panic!("{plan:?}")
    };
    assert_eq!(site.range, Span::new(offset, offset + "Token".len()));
    let mut edited = input.clone();
    edited.replace_range(site.range.start..site.range.end, "saved");
    sources.set("lib.kgr", edited, SourceLayer::Base).unwrap();
    let after = project(&sources.snapshot(), None, "lib", &cancel);
    for view in [&views[0], &after] {
        let diagnostics = view.diagnostics(file, &cancel).unwrap();
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let read = input.find("Token\n    }\n}").unwrap();
        let binding = view
            .queries()
            .definition_at(file, read, &cancel)
            .unwrap()
            .unwrap();
        assert!(matches!(binding.id, DeclarationId::Binding(_)));
        assert_eq!(binding.origin.range.start, input.find("Token, _").unwrap());
    }
}

#[test]
fn repairing_a_conflicting_binder_must_not_reinterpret_another_leaf() {
    const INPUT: &str = include_str!("../../../tests/fixtures/lsp/refactor/unit-recovery.kgr");
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let file = put(&mut sources, "lib.kgr", ModuleIdentity::root("lib"), INPUT);
    let physical = sources.snapshot();
    let views = [project(&physical, None, "lib", &cancel)];
    let queries = WorkspaceQueries::new(&views, &views, &physical, None);
    let diagnostics = views[0].diagnostics(file, &cancel).unwrap();
    assert_eq!(diagnostics.len(), 5, "{diagnostics:?}");
    let mut edited = INPUT.to_owned();
    for prefix in ["before_function(", "before_static("] {
        let start = INPUT.find(prefix).unwrap() + prefix.len();
        edited.replace_range(start..start + "Token".len(), "saved");
    }
    sources
        .set("lib.kgr", edited.clone(), SourceLayer::Base)
        .unwrap();
    let after = project(&sources.snapshot(), None, "lib", &cancel);
    let moved = after.diagnostics(file, &cancel).unwrap();
    for text in ["fn Token", "static val Token"] {
        let offset = edited.rfind(text).unwrap() + text.len() - "Token".len();
        assert!(
            moved.iter().any(
                |d| matches!(d.kind, DiagnosticKind::DuplicateDeclaration { .. })
                    && d.span.is_some_and(|span| span.start == offset)
            ),
            "{moved:?}"
        );
    }

    for (site, safe) in [
        ("parameter(", false),
        ("fn Token", false),
        ("before_function(", false),
        ("before_static(", false),
        ("independent(", true),
    ] {
        let start = INPUT.find(site).unwrap();
        let offset = start + INPUT[start..].find("Token").unwrap();
        assert!(diagnostics.iter().any(|d| {
            matches!(d.kind, DiagnosticKind::DuplicateDeclaration { .. })
                && d.span.is_some_and(|span| span.start == offset)
        }));
        let rename = |name| {
            queries
                .rename(file, offset, name, |_| true, &cancel)
                .unwrap()
        };
        assert!(rename(None).is_some(), "{site}");
        assert_eq!(rename(Some("saved")).is_some(), safe, "{site}");
    }
}

#[test]
fn braced_literal_references_only_the_written_type_alias() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let file = put(
        &mut sources,
        "lib.kgr",
        ModuleIdentity::root("lib"),
        UNIT_SHADOWS,
    );
    let physical = sources.snapshot();
    let views = [project(&physical, None, "lib", &cancel)];
    let queries = WorkspaceQueries::new(&views, &views, &physical, None);
    let literal = UNIT_SHADOWS.find("Alias {}").unwrap();
    let expected = UNIT_SHADOWS
        .match_indices("Alias")
        .map(|(start, name)| {
            physical_span(
                physical.file(file).unwrap(),
                Span::new(start, start + name.len()),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        queries.references(file, literal, true, &cancel).unwrap(),
        expected
    );
    let plan = queries
        .rename(file, literal, Some("Label"), |_| true, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(plan.changes, expected);
}

#[test]
fn unit_constructor_rename_preserves_aliases_and_downstream_pattern_bindings() {
    const INPUT: &str = include_str!("../../../tests/fixtures/lsp/refactor/unit-rename.kgr");
    const READER: &str = include_str!("../../../tests/fixtures/lsp/refactor/unit-reader.kgr");
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let file = put(&mut sources, "lib.kgr", ModuleIdentity::root("lib"), INPUT);
    let reader = put(
        &mut sources,
        "reader.kgr",
        ModuleIdentity::new("lib", ["reader"]).unwrap(),
        READER,
    );
    let physical = sources.snapshot();
    let views = [project(&physical, None, "lib", &cancel)];
    let index = LexicalIndex::update(None, &physical, &cancel).unwrap();
    let queries = WorkspaceQueries::new(&views, &views, &physical, Some(&index));
    let rename = |offset, name| {
        queries
            .rename(file, offset, Some(name), |_| true, &cancel)
            .unwrap()
    };
    let declaration = INPUT.find("Marker;").unwrap();
    let alias = INPUT.find("Token =>").unwrap();
    // Neither old spelling occurs in the reader. A capture here would return a
    // new object in place of the input or its stored field, without a type error.
    for name in ["held", "first", "input", "payload", "count", "nested"] {
        assert!(rename(declaration, name).is_none(), "{name}");
    }
    assert!(rename(alias, "stored").is_none());
    assert!(rename(alias, "Item").is_none());
    assert!(
        views[0]
            .module(reader)
            .unwrap()
            .checked_analysis()
            .is_none()
    );

    let sites = |name: &str| {
        INPUT
            .match_indices(name)
            .map(|(start, _)| {
                physical_span(
                    physical.file(file).unwrap(),
                    Span::new(start, start + name.len()),
                )
            })
            .collect::<Vec<_>>()
    };
    let mut expected = sites("Marker");
    assert_eq!(rename(declaration, "Stamp").unwrap().changes, expected);
    // The callee spells the constructor, not the implicit Fn::call method.
    let plan = rename(INPUT.find("Token()").unwrap(), "Mint").unwrap();
    assert_eq!(plan.changes, sites("Token"));
    expected.extend_from_slice(&plan.changes);
    expected.sort_by_key(|site| site.range.start);
    assert_eq!(
        queries.references(file, alias, true, &cancel).unwrap(),
        expected
    );
    let mut edited = INPUT.to_owned();
    for site in plan.changes.iter().rev() {
        edited.replace_range(site.range.start..site.range.end, "Mint");
    }
    sources
        .set("lib.kgr", edited.clone(), SourceLayer::Base)
        .unwrap();
    let after = project(&sources.snapshot(), None, "lib", &cancel);
    for input in [file, reader] {
        let diagnostics = after.diagnostics(input, &cancel).unwrap();
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
    }
    let snapshot = after.queries();
    let origin = snapshot
        .definition_location(file, declaration, &cancel)
        .unwrap()
        .unwrap();
    for (offset, _) in edited.match_indices("Mint") {
        assert_eq!(
            snapshot.definition_location(file, offset, &cancel).unwrap(),
            Some(origin)
        );
    }
    for binding in ["held", "stored", "first"] {
        let read = READER.rfind(binding).unwrap();
        let target = snapshot
            .definition_at(reader, read, &cancel)
            .unwrap()
            .unwrap();
        assert!(matches!(target.id, DeclarationId::Binding(_)));
        assert_eq!(
            target.origin.range.start,
            READER[..read].rfind(binding).unwrap()
        );
    }
}

#[test]
fn variant_patterns_follow_import_routes_without_capturing_new_bindings() {
    const INPUT: &str = include_str!("../../../tests/fixtures/lsp/refactor/variant-alias.kgr");
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let file = put(&mut sources, "lib.kgr", ModuleIdentity::root("lib"), INPUT);
    let physical = sources.snapshot();
    let views = [project(&physical, None, "lib", &cancel)];
    let index = LexicalIndex::update(None, &physical, &cancel).unwrap();
    let queries = WorkspaceQueries::new(&views, &views, &physical, Some(&index));
    let rename = |offset, name| {
        queries
            .rename(file, offset, Some(name), |_| true, &cancel)
            .unwrap()
    };
    for (name, replacement) in [("ready", "active"), ("Message", "Packet"), ("Up", "On")] {
        let sites = INPUT
            .match_indices(name)
            .map(|(start, _)| {
                physical_span(
                    physical.file(file).unwrap(),
                    Span::new(start, start + name.len()),
                )
            })
            .collect::<Vec<_>>();
        let selected = sites.last().unwrap().range.start;
        let changes = rename(selected, replacement).unwrap().changes;
        assert_eq!(changes, sites, "{name}");
    }
    // If the import captures 'other', a previously unconditional arm
    // will only match Flag::Up. The changed program still type checks.
    assert!(rename(INPUT.find("ready").unwrap(), "other").is_none());
    // A strong function hides the old variant behind a re-export, but
    // the new name could pass through both globs into an untouched arm.
    assert!(rename(INPUT.find("Down,").unwrap(), "visible").is_none());
    let tuple = INPUT.find("A(Flag)").unwrap();
    assert!(rename(tuple, "wrap").is_none());
    assert!(rename(tuple, "LIMIT").is_none());
    let constant = INPUT.find("LIMIT").unwrap();
    assert!(rename(constant, "A").is_none());
    assert_eq!(rename(constant, "MAX").unwrap().changes.len(), 2);
    assert!(rename(INPUT.find("OTHER: i32 =").unwrap(), "VALUE").is_none());
}

#[test]
fn inherent_constant_rename_checks_bounds_on_partially_open_receivers() {
    const INPUT: &str = include_str!("../../../tests/fixtures/lsp/refactor/constant-bounds.kgr");
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let file = put(&mut sources, "lib.kgr", ModuleIdentity::root("lib"), INPUT);
    let physical = sources.snapshot();
    let views = [project(&physical, None, "lib", &cancel)];
    let queries = WorkspaceQueries::new(&views, &views, &physical, None);
    let base = INPUT.find("BASE").unwrap();
    let rename = |name| {
        queries
            .rename(file, base, Some(name), |_| true, &cancel)
            .unwrap()
    };
    let check_trait = |view: &ProjectView, text: &str, name: &str| {
        let declaration = text.find(name).unwrap();
        let site = text.rfind(name).unwrap();
        assert!(site > declaration);
        assert_eq!(
            view.queries()
                .definition_location(file, site, &cancel)
                .unwrap(),
            Some(physical_span(
                view.source(file).unwrap(),
                Span::new(declaration, declaration + name.len()),
            ))
        );
    };
    let diagnostics = views[0].diagnostics(file, &cancel).unwrap();
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    for name in ["TAKEN", "OPEN", "ASSUMED"] {
        check_trait(&views[0], INPUT, name);
        assert_eq!(rename(name), None, "{name}");
    }
    check_trait(&views[0], INPUT, "MAX");
    let plan = rename("MAX").expect("No cannot satisfy Tag, independently of T");
    assert_eq!(
        plan.changes,
        [physical_span(
            physical.file(file).unwrap(),
            Span::new(base, base + 4)
        )]
    );
    let mut edited = INPUT.to_owned();
    edited.replace_range(base..base + 4, "MAX");
    sources
        .set("lib.kgr", edited.clone(), SourceLayer::Base)
        .unwrap();
    let after = project(&sources.snapshot(), None, "lib", &cancel);
    check_trait(&after, &edited, "MAX");
}

#[test]
fn inherent_constant_rename_checks_unedited_consumers_of_a_shared_provider() {
    const PROVIDER: &str =
        include_str!("../../../tests/fixtures/lsp/refactor/rename-constants.kgr");
    const SAFE: &str = include_str!("../../../tests/fixtures/lsp/refactor/constant-qualified.kgr");
    const READER: &str = include_str!("../../../tests/fixtures/lsp/refactor/constant-reader.kgr");
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let lib = put(
        &mut sources,
        "lib.kgr",
        ModuleIdentity::root("lib"),
        PROVIDER,
    );
    const CALL: &str = include_str!("../../../tests/fixtures/lsp/refactor/constant-call.kgr");
    let client = put(
        &mut sources,
        "client.kgr",
        ModuleIdentity::new("lib", ["client"]).unwrap(),
        CALL,
    );
    let safe = put(
        &mut sources,
        "safe/binding.kgr",
        ModuleIdentity::new("safe", ["binding"]).unwrap(),
        SAFE,
    );
    put(
        &mut sources,
        "reader/binding.kgr",
        ModuleIdentity::new("reader", ["binding"]).unwrap(),
        include_str!("../../../tests/fixtures/lsp/refactor/constant-direct.kgr"),
    );
    let incomplete = LexicalIndex::update(None, &sources.snapshot(), &cancel).unwrap();
    let reader = put(&mut sources, "app.kgr", ModuleIdentity::root("app"), READER);
    let physical = sources.snapshot();
    let views = [
        project(&physical, Some("safe"), "lib", &cancel),
        project(&physical, Some("reader"), "lib", &cancel),
    ];
    let index = LexicalIndex::update(Some(&incomplete), &physical, &cancel).unwrap();
    let check_target = |view: &ProjectView, file, at, name: &str| {
        let source = view.source(lib).unwrap();
        let start = source.text().find(name).unwrap();
        let expected = physical_span(source, Span::new(start, start + name.len()));
        assert_eq!(
            view.queries()
                .definition_location(file, at, &cancel)
                .unwrap(),
            Some(expected)
        );
    };
    let explicit = SAFE.find("MAX").unwrap();
    let receiver = READER.find("H::MAX").unwrap();
    let unqualified = receiver + "H::".len();
    // The same physical H::MAX reads the trait through different receivers.
    check_target(&views[0], safe, SAFE.find("<Owner").unwrap() + 1, "H");
    check_target(&views[0], reader, receiver, "Other");
    check_target(&views[1], reader, receiver, "H");
    check_target(&views[0], safe, explicit, "MAX");
    check_target(&views[0], reader, unqualified, "MAX");
    check_target(&views[1], reader, unqualified, "MAX");

    let safe_only = WorkspaceQueries::new(&views[..1], &views[..1], &physical, Some(&index));
    let shared = WorkspaceQueries::new(&views[..1], &views, &physical, Some(&index));
    let mut apply = |queries: &WorkspaceQueries<'_>, old: &str, name, client| {
        let start = PROVIDER.find(old).unwrap();
        let declaration = Span::new(start, start + old.len());
        let plan = queries
            .rename(lib, start, Some(name), |file| file == lib, &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(plan.selected, declaration);
        assert_eq!(
            plan.changes,
            [physical_span(physical.file(lib).unwrap(), declaration)]
        );
        let edit = plan.changes[0].range;
        let mut text = PROVIDER.to_owned();
        text.replace_range(edit.start..edit.end, name);
        sources.set("lib.kgr", text, SourceLayer::Base).unwrap();
        project(&sources.snapshot(), Some(client), "lib", &cancel)
    };
    let calls = views[0].module(client).unwrap();
    assert!(calls.checked_analysis().is_none());
    let qualified = apply(&safe_only, "BASE", "MAX", "safe");
    assert!(calls.checked_analysis().is_none());
    let base = PROVIDER.find("BASE").unwrap();
    let cold = WorkspaceQueries::new(&views[..1], &views[..1], &physical, Some(&incomplete));
    let plan = cold
        .rename(lib, base, Some("MAX"), |_| true, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(
        plan.changes,
        [physical_span(
            physical.file(lib).unwrap(),
            Span::new(base, base + 4)
        )]
    );
    assert!(calls.checked_analysis().is_none());
    let function = qualified.source(lib).unwrap().text().rfind("MAX").unwrap();
    assert_eq!(
        qualified
            .queries()
            .definition_location(client, CALL.find("MAX").unwrap(), &cancel)
            .unwrap(),
        Some(physical_span(
            qualified.source(lib).unwrap(),
            Span::new(function, function + 3)
        ))
    );
    check_target(&qualified, safe, explicit, "MAX");
    check_target(&qualified, reader, unqualified, "MAX");

    // Only the second consumer would lose trait lookup, even for a private member.
    for old in ["BASE", "HIDDEN"] {
        let alternate = apply(&shared, old, "ALT", "reader");
        check_target(&alternate, reader, unqualified, "MAX");
        let start = PROVIDER.find(old).unwrap();
        let rename = |name| shared.rename(lib, start, name, |_| true, &cancel).unwrap();
        assert_eq!(
            rename(None).unwrap().selected,
            Span::new(start, start + old.len())
        );
        assert_eq!(rename(Some("MAX")), None, "{old}");
    }
    let fallback = WorkspaceQueries::new(&views, &views, &physical, Some(&incomplete));
    assert_eq!(
        fallback
            .rename(lib, base, Some("MAX"), |_| true, &cancel)
            .unwrap(),
        None
    );
}

#[test]
fn shared_rename_requires_the_same_provider_and_checks_each_private_alias_scope() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let caller = include_str!("../../../tests/fixtures/lsp/refactor/shared-alias.kgr");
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
    let one = project(&physical, Some("app"), "lib-one", &cancel);
    let two = project(&physical, Some("second"), "lib-two", &cancel);
    let shared = [
        one.clone(),
        project(&physical, Some("second"), "lib-one", &cancel),
    ];
    let agreed = WorkspaceQueries::new(&shared, &shared, &physical, None);
    let local = caller.find("Local =").unwrap();
    let implementation = caller.find("impl Local {}").unwrap();
    assert_eq!(
        agreed.implementations(physical_id, local, &cancel).unwrap(),
        [physical_span(
            physical.file(physical_id).unwrap(),
            Span::new(implementation, implementation + "impl Local {}".len()),
        )],
    );
    let usage = caller.find("total()").unwrap();
    let plan = agreed
        .rename(physical_id, usage, Some("add"), |_| true, &cancel)
        .unwrap()
        .unwrap();
    let sites = plan
        .changes
        .iter()
        .map(|edit| edit.range.start)
        .collect::<Vec<_>>();
    assert_eq!(sites, [caller.find("total;").unwrap(), usage]);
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
            .implementations(physical_id, local, &cancel)
            .unwrap()
            .is_empty(),
    );
    assert!(
        queries
            .rename(physical_id, usage, Some("add"), |_| true, &cancel)
            .unwrap()
            .is_none()
    );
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
