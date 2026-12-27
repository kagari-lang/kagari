use crate::{
    AnalyzerQueries,
    file::SelectedBody,
    ide::{
        code_actions::{EditPlan, EditTarget, semantic_fixes, trait_members::TraitFixes},
        completion::{InsertionStyle, agreement},
        imports::{self, ImportQuery, shared::SharedRoutes},
    },
    query_tests::{
        first_use_project, fixture_module, project_packages, set_fixture, with_standard_sources,
    },
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity, span::Span};
use kagari_core_source::include_foundation;
use kagari_sema::{
    db::{ProjectView, SemanticDb},
    declarations::DeclarationId,
    resolver::resolved::ResolvedName,
};
use kagari_source::{
    diagnostic::{Diagnostic, DiagnosticKind},
    identity::FileId,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{language::constructors::NativeTypeConstructor, names::NameNamespace};

const API: &str = include_str!("../../../tests/fixtures/lsp/actions-api.kgr");
const ROOT: &str = include_str!("../../../tests/fixtures/lsp/actions-completion.kgr");
const CONFLICT: &str = include_str!("../../../tests/fixtures/lsp/actions-namespace-conflict.kgr");
const TRAIT: &str = include_str!("../../../tests/fixtures/lsp/actions-trait.kgr");

fn import_plan(view: &ProjectView, file: FileId, diagnostics: &[Diagnostic]) -> EditPlan {
    let cancel = CancellationToken::default();
    let input = view.source(file).unwrap();
    let mut plans = diagnostics
        .iter()
        .flat_map(|d| semantic_fixes(view, input, d, Default::default(), &cancel).unwrap());
    let plan = plans
        .next()
        .unwrap_or_else(|| panic!("{}: {diagnostics:?}", input.text()));
    assert_eq!(plans.next(), None, "{plan:?}");
    plan
}

#[test]
fn auto_import_edits_merge_groups_and_preserve_both_namespaces() {
    let cancel = CancellationToken::default();
    let grouped = ROOT
        .replace("mod api;", "mod api;\n\nuse crate::api::{alpha};")
        .replace("hel()", "helper()");
    let (view, id) = analyze(&grouped, &cancel);
    let diagnostics = view.diagnostics(id, &cancel).unwrap();
    let plan = import_plan(&view, id, &diagnostics);
    let [edit] = plan.edits.as_slice() else {
        panic!("{plan:?}")
    };
    let mut merged = grouped.clone();
    merged.replace_range(edit.span.start..edit.span.end, &edit.text);
    assert_eq!(merged, grouped.replace("{alpha}", "{alpha, helper}"));
    let (merged, id) = analyze(&merged, &cancel);
    assert!(merged.diagnostics(id, &cancel).unwrap().is_empty());

    let (view, id) = analyze(CONFLICT, &cancel);
    let input = view.source(id).unwrap();
    let at = CONFLICT.find("Tok)").unwrap();
    let span = Span::new(at, at + "Tok".len());
    let candidates = imports::suggestions(
        &view,
        input,
        ImportQuery {
            span,
            spelling: "Tok",
            namespace: NameNamespace::Type,
            exact: false,
        },
        Default::default(),
        &cancel,
    )
    .unwrap();
    let [candidate] = candidates.as_slice() else {
        panic!("{candidates:?}")
    };
    assert_eq!(candidate.replacement, "crate::api::Token");
    assert!(candidate.import.is_none());
    let mut edited = CONFLICT.to_owned();
    edited.replace_range(span.start..span.end, &candidate.replacement);
    let (edited, id) = analyze(&edited, &cancel);
    assert!(edited.diagnostics(id, &cancel).unwrap().is_empty());
}

#[test]
fn missing_type_heads_preserve_arguments_and_associated_calls() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let mut db = SemanticDb::default();
    let mut check = |text: &str| {
        let file = sources
            .set("main.kgr", text.into(), SourceLayer::Overlay)
            .unwrap();
        let view = db
            .snapshot(with_standard_sources(sources.snapshot()), &cancel)
            .unwrap();
        let diagnostics = view.diagnostics(file, &cancel).unwrap();
        (view, file, diagnostics)
    };
    for source in [
        "fn f(x: HashMap<i32, bool>) {}",
        "fn f(x: Option<HashMap<i32, bool>>) {}",
        "mod api { pub fn HashMap() {} } fn f() { val m = HashMap::new(); m.insert(1, true); }",
        "fn f() { val m = HashMap /*owner*/ ::new::<i32, bool>(); }",
    ] {
        let (view, file, diagnostics) = check(source);
        let plan = import_plan(&view, file, &diagnostics);
        assert_eq!(plan.title, "Import std::collections::HashMap");
        let [edit] = plan.edits.as_slice() else {
            panic!("{plan:?}")
        };
        let mut edited = source.to_owned();
        edited.replace_range(edit.span.start..edit.span.end, &edit.text);
        assert!(edited.contains(source), "{edited}");
        let (_, _, errors) = check(&edited);
        assert!(errors.is_empty(), "{edited}: {errors:?}");
    }
}

#[test]
fn import_qualification_changes_only_the_missing_alias() {
    let cancel = CancellationToken::default();
    for (declarations, usage) in [
        (
            "pub struct Cell<T> { val x: T } pub type Handle<T> = Cell<T>;",
            "fn f<T>(x: (Handle /*args*/ <T>, bool)) {}",
        ),
        (
            "pub struct Cell {} impl Cell { pub fn make(x: i32) {} } pub type Handle = Cell;",
            "fn f() { Handle /*owner*/ ::make(42); }",
        ),
        (
            "pub struct Cell {} impl Cell { pub fn make<T>(x: T) {} } pub use self::Cell as Handle;",
            "fn f() { Handle::make::<i32>(42); }",
        ),
    ] {
        let source = format!("mod items {{ {declarations} }} fn Handle() {{}} {usage}");
        let (view, file) = analyze(&source, &cancel);
        let diagnostics = view.diagnostics(file, &cancel).unwrap();
        let plan = import_plan(&view, file, &diagnostics);
        let [edit] = plan.edits.as_slice() else {
            panic!("{plan:?}")
        };
        assert_eq!(edit.text, "crate::items::Handle");
        let start = source.rfind("Handle").unwrap();
        assert_eq!(edit.span, Span::new(start, start + "Handle".len()));
        let mut edited = source.clone();
        edited.replace_range(edit.span.start..edit.span.end, &edit.text);
        let (view, file) = analyze(&edited, &cancel);
        let errors = view.diagnostics(file, &cancel).unwrap();
        assert!(errors.is_empty(), "{edited}: {errors:?}");
    }
}

#[test]
fn first_dependency_call_fix_identifies_the_exported_method() {
    let cancel = CancellationToken::default();
    let (provider, mut snapshot) = first_use_project();
    let mut app = "fn f() { val t = Token /*owner*/ ::make(); t.read(); }".to_owned();
    let (file, view) = snapshot(&app);
    let plan = import_plan(&view, file, &view.diagnostics(file, &cancel).unwrap());
    assert_eq!(plan.title, "Import dep::Token");
    let [edit] = plan.edits.as_slice() else {
        panic!("{plan:?}")
    };
    app.replace_range(edit.span.start..edit.span.end, &edit.text);
    let (file, view) = snapshot(&app);
    assert!(view.diagnostics(file, &cancel).unwrap().is_empty());
    let resolved = view
        .queries()
        .definition_location(file, app.find("make").unwrap(), &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(resolved.file, provider);
    let Some(EditTarget::Import { member, .. }) = plan.target else {
        panic!("{plan:?}")
    };
    assert_eq!(member, Some(resolved));
}

#[test]
fn import_agreement_includes_the_member_selected_through_a_shared_alias() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let app = "mod api { pub type Handle = dep::Token; } fn f() { Handle::make(); }";
    let file = set_fixture(&mut sources, "app", fixture_module("app", &[]), app);
    let packages = ["left", "right"];
    let providers = packages.map(|package| {
        set_fixture(
            &mut sources,
            package,
            fixture_module(package, &[]),
            "pub struct Token {} impl Token { pub fn make() {} }",
        )
    });
    let project = |sources: &SourceDatabase, package| {
        SemanticDb::default()
            .snapshot(
                project_packages(sources.snapshot(), &[("app", "dep", package)]),
                &cancel,
            )
            .unwrap()
    };
    let views = packages.map(|package| project(&sources, package));
    let mut routes = SharedRoutes::new(&views);
    let [left, right] = [0, 1].map(|index| {
        let view = &views[index];
        let diagnostics = view.diagnostics(file, &cancel).unwrap();
        let [diagnostic] = diagnostics.as_slice() else {
            panic!("{diagnostics:?}")
        };
        assert!(matches!(
            diagnostic.kind,
            DiagnosticKind::UnknownName { .. }
        ));
        let plans = semantic_fixes(
            view,
            view.source(file).unwrap(),
            diagnostic,
            imports::Search {
                lexical: None,
                shared: routes.owner(index),
            },
            &cancel,
        )
        .unwrap();
        let [plan] = plans.try_into().unwrap();
        assert_eq!(plan.title, "Import crate::api::Handle");
        plan
    });
    assert_eq!(left.edits, right.edits);
    assert_ne!(left.target, right.target);

    let [edit] = left.edits.as_slice() else {
        panic!("{left:?}")
    };
    let mut edited = app.to_owned();
    edited.replace_range(edit.span.start..edit.span.end, &edit.text);
    set_fixture(&mut sources, "app", fixture_module("app", &[]), &edited);
    for (index, plan) in [left, right].into_iter().enumerate() {
        let applied = project(&sources, packages[index]);
        let errors = applied.diagnostics(file, &cancel).unwrap();
        assert!(errors.is_empty(), "{edited}: {errors:?}");
        let resolved = applied
            .queries()
            .definition_location(file, edited.find("make").unwrap(), &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(resolved.file, providers[index]);
        let Some(EditTarget::Import { member, .. }) = plan.target else {
            panic!("{plan:?}")
        };
        assert_eq!(member, Some(resolved));
    }
}

#[test]
fn import_shorthand_value_preserves_the_field_when_qualification_is_required() {
    let cancel = CancellationToken::default();
    for conflict in ["", "struct x {}"] {
        let source = format!(
            "mod values {{ pub const x: i32 = 1; }} {conflict} struct Point {{ val x: i32 }} fn f() -> Point {{ Point {{ x }} }}"
        );
        let (view, file) = analyze(&source, &cancel);
        let diagnostics = view.diagnostics(file, &cancel).unwrap();
        let plan = import_plan(&view, file, &diagnostics);
        let [edit] = plan.edits.as_slice() else {
            panic!("{plan:?}")
        };
        let mut edited = source.clone();
        edited.replace_range(edit.span.start..edit.span.end, &edit.text);
        if conflict.is_empty() {
            assert_eq!(edited, format!("use crate::values::x;\n{source}"));
        } else {
            assert_eq!(
                edited,
                source.replace("Point { x }", "Point { x: crate::values::x }")
            );
        }
        let (applied, file) = analyze(&edited, &cancel);
        let errors = applied.diagnostics(file, &cancel).unwrap();
        assert!(errors.is_empty(), "{edited}: {errors:?}");
        let value = applied
            .queries()
            .definition_location(file, edited.rfind('x').unwrap(), &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(value.range.start, edited.find("x: i32 = 1").unwrap());
    }
}

#[test]
fn import_does_not_redirect_an_owner_or_guess_a_member() {
    let cancel = CancellationToken::default();
    for usage in [
        "struct Cell {} fn f() { Cell::make(); }",
        "struct Other {} use self::Other as Cell; fn f() { Cell::make(); }",
        "fn f<Cell>() { Cell::make(); }",
        "fn f() { Cell::secret(); }",
        "fn f() { Cell::missing(); }",
        "fn f() { Cell::make(1); }",
        "fn f() { Cell::make::<bool>(); }",
        "fn f(x: Cell<i32>) {}",
    ] {
        let source = format!(
            "mod items {{ pub struct Cell {{}} impl Cell {{ pub fn make() {{}} fn secret() {{}} }} }} {usage}"
        );
        let (view, file) = analyze(&source, &cancel);
        let diagnostics = view.diagnostics(file, &cancel).unwrap();
        let diagnostic = diagnostics
            .iter()
            .find(|d| {
                d.span
                    .is_some_and(|s| s.start == source.rfind("Cell").unwrap())
                    && matches!(
                        d.kind,
                        DiagnosticKind::UnknownName { .. } | DiagnosticKind::UnknownType { .. }
                    )
            })
            .unwrap_or_else(|| panic!("{source}: {diagnostics:?}"));
        let plans = semantic_fixes(
            &view,
            view.source(file).unwrap(),
            diagnostic,
            Default::default(),
            &cancel,
        )
        .unwrap();
        assert!(plans.is_empty(), "{source}: {plans:?}");
    }
}

#[test]
fn a_named_import_must_not_turn_a_pattern_binding_into_a_variant_test() {
    const SOURCE: &str = include_str!("../../../tests/fixtures/lsp/actions-pattern-import.kgr");
    let cancel = CancellationToken::default();
    let (view, id) = analyze(SOURCE, &cancel);
    let input = view.source(id).unwrap();
    let diagnostics = view.diagnostics(id, &cancel).unwrap();
    let mut applied = SOURCE.to_owned();
    let sites = [
        SOURCE.rfind("_active").unwrap(),
        SOURCE.find("_active)").unwrap(),
    ];
    for (index, start) in sites.into_iter().enumerate() {
        let span = Span::new(start, start + "_active".len());
        let diagnostic = diagnostics.iter().find(|d| d.span == Some(span)).unwrap();
        assert!(matches!(
            (index, &diagnostic.kind),
            (0, DiagnosticKind::UnknownName { .. }) | (1, DiagnosticKind::UnknownType { .. })
        ));
        let plans = semantic_fixes(&view, input, diagnostic, Default::default(), &cancel).unwrap();
        let [plan] = plans.as_slice() else {
            panic!("{plans:?}");
        };
        let [edit] = plan.edits.as_slice() else {
            panic!("{plan:?}");
        };
        assert_eq!(edit.span, span);
        assert_eq!(edit.text, "crate::palette::_active");
        applied.replace_range(span.start..span.end, &edit.text);

        let list = view
            .queries()
            .completion(id, start + 3, None, Default::default(), &cancel)
            .unwrap()
            .unwrap();
        let candidate = list
            .imports
            .iter()
            .find(|item| item.label == "_active")
            .unwrap();
        assert_eq!(candidate.replacement, edit.text);
        assert!(candidate.import.is_none());
    }
    let (updated, id) = analyze(&applied, &cancel);
    assert!(updated.diagnostics(id, &cancel).unwrap().is_empty());
    let binding = applied.find("_active if").unwrap();
    let head = updated
        .queries()
        .definition_at(id, binding, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(head.origin.range.start, binding);

    // Only a matching pattern on the actual glob route blocks this use.
    let safe = SOURCE.replace("use super::*;", "use super::Flag;");
    let (view, id) = analyze(&safe, &cancel);
    let list = view
        .queries()
        .completion(
            id,
            safe.rfind("_active").unwrap() + 3,
            None,
            Default::default(),
            &cancel,
        )
        .unwrap()
        .unwrap();
    assert!(
        list.imports
            .iter()
            .any(|item| item.label == "_active" && item.import.is_some())
    );
}

fn assert_unit_expression(view: &ProjectView, file: FileId, path: &str, declaration: &str) {
    let cancel = CancellationToken::default();
    let text = view.source(file).unwrap().text();
    let start = text.rfind(path).unwrap();
    let module = view.queries().analysis_at(file, start).unwrap();
    let body = SelectedBody::at(module, start, &cancel).unwrap().unwrap();
    let query = body.queries(&cancel);
    let facts = query.facts();
    let (expr, _) = facts
        .lowered
        .module
        .nodes
        .body_expression_sites(query.body_owner().unwrap())
        .find(|(_, span)| *span == Span::new(start, start + path.len()))
        .unwrap();
    let Some(ResolvedName::UnitConstructor(id)) = facts.names.expr_resolution(expr) else {
        panic!("{path} did not select a unit constructor");
    };
    assert_eq!(id.name(), Some(declaration));
    let init = facts.typed.type_table().struct_init(expr).unwrap();
    assert_eq!(init.structure, id);
}

const UNIT_IMPORT: &str = include_str!("../../../tests/fixtures/lsp/actions-unit-import.kgr");

fn assert_preserved_patterns(view: &ProjectView, file: FileId) {
    let cancel = CancellationToken::default();
    let source = view.source(file).unwrap().text();
    for (pattern, usage) in [
        ("Token =>", "=> Token"),
        ("Stored } =>", "=> Stored"),
        ("Input: i32", "(Input, 0)"),
    ] {
        let read = source.find(usage).unwrap() + usage.find(char::is_alphabetic).unwrap();
        let binding = view
            .queries()
            .definition_location(file, read, &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(binding.range.start, source.find(pattern).unwrap());
    }
}

#[test]
fn unit_import_preserves_local_and_glob_reader_pattern_identity() {
    let cancel = CancellationToken::default();
    let (view, file) = analyze(UNIT_IMPORT, &cancel);
    let diagnostics = view.diagnostics(file, &cancel).unwrap();
    let mut applied = UNIT_IMPORT.to_owned();
    for (name, at, value) in [
        ("Input", UNIT_IMPORT.rfind("Input").unwrap(), true),
        ("Stored", UNIT_IMPORT.rfind("Stored").unwrap(), true),
        ("Token", UNIT_IMPORT.rfind("Token").unwrap(), true),
        ("Token", UNIT_IMPORT.find("Token)").unwrap(), false),
    ] {
        let span = Span::new(at, at + name.len());
        let diagnostic = diagnostics.iter().find(|d| d.span == Some(span)).unwrap();
        let plans = semantic_fixes(
            &view,
            view.source(file).unwrap(),
            diagnostic,
            Default::default(),
            &cancel,
        )
        .unwrap();
        // Only the separate API fixture's braced Token introduces no Value.
        let plan = match plans.as_slice() {
            [plan] if value => plan,
            [record, plan] if !value && record.title == "Import crate::api::Token" => plan,
            _ => panic!("{diagnostic:?}: {plans:?}"),
        };
        let path = format!("crate::factory::{name}");
        let [edit] = plan.edits.as_slice() else {
            panic!("{plan:?}")
        };
        assert_eq!(edit.span, span);
        assert_eq!(edit.text, path);
        let list = view
            .queries()
            .completion(file, at + 3, None, Default::default(), &cancel)
            .unwrap()
            .unwrap();
        let [route] = list
            .imports
            .iter()
            .filter(|route| route.path == edit.text)
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        assert_eq!(route.unit_constructor, value, "{diagnostic:?}: {route:?}");
        assert!(route.import.is_none());
        assert_eq!(route.replacement, edit.text);
        applied.replace_range(edit.span.start..edit.span.end, &route.replacement);
    }
    let (updated, file) = analyze(&applied, &cancel);
    let errors = updated.diagnostics(file, &cancel).unwrap();
    assert!(errors.is_empty(), "{applied}: {errors:?}");
    assert_preserved_patterns(&updated, file);
    for name in ["Token", "Stored", "Input"] {
        assert_unit_expression(&updated, file, &format!("crate::factory::{name}"), "Marker");
    }
}

#[test]
fn unit_import_uses_the_value_winner_for_explicit_arguments() {
    const SOURCE: &str = include_str!("../../../tests/fixtures/lsp/actions-unit-application.kgr");
    let cancel = CancellationToken::default();
    for conflict in ["", "struct Tag {}\n"] {
        let mut text = format!("{conflict}{SOURCE}");
        let (view, file) = analyze(&text, &cancel);
        let diagnostics = view.diagnostics(file, &cancel).unwrap();
        let plan = import_plan(&view, file, &diagnostics);
        let [edit] = plan.edits.as_slice() else {
            panic!("{plan:?}")
        };
        let at = text.rfind("Tag::<").unwrap();
        let list = view
            .queries()
            .completion(file, at + 2, None, Default::default(), &cancel)
            .unwrap()
            .unwrap();
        let route = list
            .imports
            .iter()
            .find(|route| route.path == "crate::facade::Tag")
            .unwrap();
        assert!(route.unit_constructor);
        assert_eq!(route.target.name(), Some("Original"));
        assert_eq!(list.replacement, Span::new(at, at + 3));
        if let Some(import) = &route.import {
            assert_eq!(import, edit);
            assert_eq!(route.replacement, "Tag");
        } else {
            assert_eq!(list.replacement, edit.span);
            assert_eq!(route.replacement, edit.text);
        }
        text.replace_range(edit.span.start..edit.span.end, &edit.text);
        let path = if conflict.is_empty() {
            assert!(text.contains("use crate::facade::Tag;"));
            "Tag::<i32>"
        } else {
            "crate::facade::Tag::<i32>"
        };
        let (updated, file) = analyze(&text, &cancel);
        let errors = updated.diagnostics(file, &cancel).unwrap();
        assert!(errors.is_empty(), "{text}: {errors:?}");
        assert_unit_expression(&updated, file, path, "Original");
        let root = updated.module(file).unwrap();
        let ty = imports::resolve(root, "Tag", NameNamespace::Type, &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(ty.name(), Some("Tag"));
        assert_eq!(ty.module() == root.identity(), !conflict.is_empty());
    }
    for invalid in [
        SOURCE.replace("::<i32>", "::<i32, bool>"),
        SOURCE.replace("build()", "build(Tag: i32)"),
    ] {
        assert!(repair(&invalid, "E0205").is_none(), "{invalid}");
    }
}

#[test]
fn explicit_unit_import_checks_the_introduced_spelling_in_glob_readers() {
    let cancel = CancellationToken::default();
    let (bindings, _) = UNIT_IMPORT.split_once("fn make").unwrap();
    for (draft, label, safe) in [
        ("use crate::factory::To;", "Token", false),
        ("use crate::factory::Ma as Token;", "Marker", false),
        ("use crate::factory::Ma as Stored;", "Marker", false),
        ("use crate::factory::Ma as plain;", "Marker", false),
        ("use crate::factory::Ma as payload;", "Marker", false),
        ("use crate::factory::Ma as nested;", "Marker", false),
        ("use crate::factory::Ma as count;", "Marker", false),
        ("use crate::factory::To as held;", "Token", true),
        (
            "mod relay { pub use crate::factory::Ma as Stored; }",
            "Marker",
            false,
        ),
    ] {
        let mut source = format!("{draft}\n{bindings}");
        if draft.starts_with("mod relay") {
            source = source.replace("use super::*;", "use super::relay::*;");
        }
        let (view, file) = analyze(&source, &cancel);
        let menu = agreement::complete(
            &[&view],
            file,
            draft.rfind("::").unwrap() + 4,
            None,
            InsertionStyle::Plain,
            &cancel,
        )
        .unwrap()
        .unwrap();
        let item = menu.candidates.iter().find(|group| group[0].label == label);
        assert_eq!(item.is_some(), safe, "{source}");
        if let Some(group) = item {
            source.replace_range(
                menu.replacement.start..menu.replacement.end,
                &group[0].label,
            );
            let (updated, file) = analyze(&source, &cancel);
            let errors = updated.diagnostics(file, &cancel).unwrap();
            assert!(errors.is_empty(), "{source}: {errors:?}");
            assert_preserved_patterns(&updated, file);
        }
    }
}

#[test]
fn explicit_import_edits_preserve_the_effective_pattern_target() {
    const SOURCE: &str = include_str!("../../../tests/fixtures/lsp/actions-unit-masks.kgr");
    let cancel = CancellationToken::default();
    for (draft, unsafe_label, safe_label, constructor) in [
        ("use crate::a¦::Token;", "api_markers", "mask", false),
        (
            "mod relay { pub use crate::api_markers::*; use crate::api_markers::To¦; } use crate::relay::*;",
            "Token",
            "TokenRecord",
            true,
        ),
        (
            "mod relay { pub use crate::api_markers::*; use crate::mask::Token¦; } use crate::relay::*;",
            "Tokens",
            "Token",
            false,
        ),
        (
            "use crate::api_markers::*; use crate::mask::To¦;",
            "Token",
            "Tokens",
            true,
        ),
        (
            "use crate::api_markers::*; use crate::mask::Token¦;",
            "Tokens",
            "Token",
            false,
        ),
        (
            "use crate::api_markers::*; use crate::mask::Token¦ as Token;",
            "TokenType",
            "Tokens",
            false,
        ),
    ] {
        let source = format!("{}\n{SOURCE}", draft.replace('¦', ""));
        let (view, file) = analyze(&source, &cancel);
        let menu = agreement::complete(
            &[&view],
            file,
            draft.find('¦').unwrap(),
            None,
            InsertionStyle::Plain,
            &cancel,
        )
        .unwrap()
        .unwrap();
        let check_target = |view: &ProjectView, file, text: &str, constructor: bool| {
            let read = text.find("=> Token").unwrap() + 3;
            let selected = view
                .queries()
                .definition_location(file, read, &cancel)
                .unwrap()
                .unwrap();
            let expected = if constructor {
                text.find("struct Token;").unwrap() + 7
            } else {
                text.find("Token =>").unwrap()
            };
            assert_eq!(selected.range.start, expected, "{text}");
        };
        check_target(&view, file, &source, constructor);
        let candidate = |label| menu.candidates.iter().find(|group| group[0].label == label);
        assert!(candidate(unsafe_label).is_none(), "{draft}: {unsafe_label}");
        let item = &candidate(safe_label).unwrap_or_else(|| panic!("{draft}: {safe_label}"))[0];
        // Even the withheld edit type-checks. Only the arm's target detects the change.
        for (label, expected) in [
            (item.label.as_str(), constructor),
            (unsafe_label, !constructor),
        ] {
            let mut applied = source.clone();
            applied.replace_range(menu.replacement.start..menu.replacement.end, label);
            let (updated, file) = analyze(&applied, &cancel);
            let errors = updated.diagnostics(file, &cancel).unwrap();
            assert!(errors.is_empty(), "{applied}: {errors:?}");
            check_target(&updated, file, &applied, expected);
        }
    }
}

#[test]
fn import_replacement_checks_both_old_and_new_value_names() {
    const SOURCE: &str = include_str!("../../../tests/fixtures/lsp/actions-binding-masks.kgr");
    let cancel = CancellationToken::default();
    let (view, file) = analyze(SOURCE, &cancel);
    let errors = view.diagnostics(file, &cancel).unwrap();
    assert!(errors.is_empty(), "{errors:?}");
    let start = SOURCE.find("{Field, Arg, Late}").unwrap();
    // The first two edits expose constructors behind a named import. The
    // last removes the constructor test from only the second alternative.
    for (name, unsafe_label) in [("Field", "Fields"), ("Arg", "Args"), ("Late", "Later")] {
        let offset = start + SOURCE[start..].find(name).unwrap() + name.len();
        let menu =
            agreement::complete(&[&view], file, offset, None, InsertionStyle::Plain, &cancel)
                .unwrap()
                .unwrap();
        let offered = |label| menu.candidates.iter().any(|group| group[0].label == label);
        assert!(offered(name), "{name}");
        assert!(!offered(unsafe_label), "{unsafe_label}");
    }
}

#[test]
fn explicit_split_struct_leaf_requires_agreement_on_both_targets() {
    const SOURCE: &str = include_str!("../../../tests/fixtures/lsp/actions-unit-split.kgr");
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let file = set_fixture(&mut sources, "app", fixture_module("app", &[]), SOURCE);
    let packages = ["left", "right"];
    let providers = packages.map(|package| {
        set_fixture(
            &mut sources,
            package,
            fixture_module(package, &[]),
            "pub struct Tag<T>;",
        )
    });
    let project = |sources: &SourceDatabase, package| {
        SemanticDb::default()
            .snapshot(
                project_packages(sources.snapshot(), &[("app", "dep", package)]),
                &cancel,
            )
            .unwrap()
    };
    let views = packages.map(|package| project(&sources, package));
    let complete = |owners: &[_]| {
        agreement::complete(
            owners,
            file,
            SOURCE.find("Ta as").unwrap() + 2,
            None,
            InsertionStyle::Plain,
            &cancel,
        )
        .unwrap()
        .unwrap()
    };
    let menus = views.each_ref().map(|view| complete(&[view]));
    for menu in &menus {
        let [group] = menu.candidates.as_slice() else {
            panic!("{:?}", menu.candidates)
        };
        assert_eq!(group[0].label, "Tag");
        assert!(group[0].bindings.is_some());
    }
    // The Type site is shared, but each view would import a different constructor.
    let [left, right] = menus.each_ref().map(|menu| &menu.candidates[0][0]);
    assert_eq!(left.origin, right.origin);
    assert_ne!(left.bindings, right.bindings);
    assert!(complete(&[&views[0], &views[1]]).candidates.is_empty());
    let mut edited = SOURCE.to_owned();
    let span = menus[0].replacement;
    edited.replace_range(span.start..span.end, &menus[0].candidates[0][0].label);
    set_fixture(&mut sources, "app", fixture_module("app", &[]), &edited);
    let updated = project(&sources, packages[0]);
    let errors = updated.diagnostics(file, &cancel).unwrap();
    assert!(errors.is_empty(), "{edited}: {errors:?}");
    let definition = |at| {
        updated
            .queries()
            .definition_location(file, at, &cancel)
            .unwrap()
            .unwrap()
    };
    assert_eq!(
        definition(edited.find("Split)").unwrap()).range.start,
        edited.find("Tag {}").unwrap()
    );
    assert_eq!(
        definition(edited.find("Split::").unwrap()).file,
        providers[0]
    );
    assert_unit_expression(&updated, file, "Split::<i32>", "Tag");
}

#[test]
fn trait_stub_applies_the_implementation_type_arguments() {
    let cancel = CancellationToken::default();
    let (view, id) = analyze(TRAIT, &cancel);
    let input = view.source(id).unwrap();
    let diagnostics = view.diagnostics(id, &cancel).unwrap();
    let mut members = TraitFixes::default();
    assert_eq!(diagnostics.len(), 4, "{diagnostics:?}");
    for diagnostic in &diagnostics {
        assert!(members.record(diagnostic));
    }
    let plans = members.plans(&view, input, &cancel).unwrap();
    let [(_, plan)] = plans.as_slice() else {
        panic!("{plans:?}: {diagnostics:?}")
    };
    let [edit] = plan.edits.as_slice() else {
        panic!("{plan:?}")
    };
    let mut implemented = TRAIT.to_owned();
    implemented.replace_range(edit.span.start..edit.span.end, &edit.text);
    let (view, id) = analyze(&implemented, &cancel);
    let diagnostics = view.diagnostics(id, &cancel).unwrap();
    assert!(diagnostics.is_empty(), "{implemented}\n{diagnostics:?}");
}

const DESTINATION: &str = include_str!("../../../tests/fixtures/lsp/actions-destination.kgr");
const LIMIT: &str = include_str!("../../../tests/fixtures/lsp/actions-limit.kgr");

#[test]
fn trait_stub_resolves_string_and_both_binder_levels_at_the_destination() {
    let cancel = CancellationToken::default();
    let fixed = repair(DESTINATION, "E0228").unwrap();
    let (view, id) = analyze(&fixed, &cancel);
    let diagnostics = view.diagnostics(id, &cancel).unwrap();
    assert!(diagnostics.is_empty(), "{fixed}\n{diagnostics:?}");
    let definition = |offset| {
        view.queries()
            .definition_at(id, offset, &cancel)
            .unwrap()
            .unwrap()
    };
    assert_eq!(
        definition(fixed.rfind("String").unwrap()).id,
        DeclarationId::Definition(NativeTypeConstructor::String.declaration())
    );
    assert_eq!(fixed.matches("core::panic::todo()").count(), 2);
    let generated = fixed.rfind("fn take").unwrap();
    let at = |fragment: &str| {
        generated + fixed[generated..].find(fragment).unwrap() + fragment.len() - 1
    };
    assert_eq!(
        definition(at("value: V")).origin.range.start,
        fixed.find("impl<V").unwrap() + 5
    );
    assert_eq!(definition(at("other: U")).origin.range.start, at("take<U"));
}

#[test]
fn trait_stub_avoids_capture_by_destination_values_and_new_parameters() {
    let cancel = CancellationToken::default();
    let source = DESTINATION.replace("value: T", "todo: T");
    let imported = repair(&format!("use core::panic::todo;\n{source}"), "E0228").unwrap();
    assert!(imported.contains("{ todo() }"), "{imported}");
    assert!(imported.contains("{ core::panic::todo() }"), "{imported}");
    let shadowed = repair(
        &format!("fn todo() -> ! {{ loop {{}} }}\n{source}"),
        "E0228",
    )
    .unwrap();
    assert_eq!(shadowed.matches("core::panic::todo()").count(), 2);
    for fixed in [imported, shadowed] {
        let (view, id) = analyze(&fixed, &cancel);
        let diagnostics = view.diagnostics(id, &cancel).unwrap();
        assert!(diagnostics.is_empty(), "{fixed}\n{diagnostics:?}");
        for (at, _) in fixed.match_indices("todo() }") {
            let target = view
                .queries()
                .definition_at(id, at, &cancel)
                .unwrap()
                .unwrap();
            let DeclarationId::Definition(definition) = &target.id else {
                panic!("{target:?}")
            };
            assert_eq!(
                definition.module(),
                &fixture_module("kagari-core", &["panic"])
            );
        }
    }
}

#[test]
fn trait_stub_rejects_capture_but_retains_independent_completion() {
    let cancel = CancellationToken::default();
    let source = DESTINATION
        .replace("struct String {}", "use alloc::string::String;")
        .replace(
            "impl<V> contracts::Read<V> for Handle<V>",
            "impl<String> contracts::Read<String> for Handle<String>",
        )
        .replace(
            "take<U>(self, value: T, other: U) -> U",
            "take<String>(self, value: T, other: String) -> String",
        );
    let (view, id) = analyze(&source, &cancel);
    let diagnostics = view.diagnostics(id, &cancel).unwrap();
    let captured = diagnostics.iter().find(|diagnostic| {
        matches!(&diagnostic.kind, DiagnosticKind::TraitMethodMismatch { method_name, .. } if method_name == "take")
    }).unwrap_or_else(|| panic!("{diagnostics:?}"));
    let fixes = semantic_fixes(
        &view,
        view.source(id).unwrap(),
        captured,
        Default::default(),
        &cancel,
    )
    .unwrap();
    assert!(fixes.is_empty(), "{fixes:?}");
    let offset = source.rfind('{').unwrap() + 1;
    let list = view
        .queries()
        .completion(id, offset, None, Default::default(), &cancel)
        .unwrap()
        .unwrap();
    let [stub] = list.candidates.as_slice() else {
        panic!("{list:?}")
    };
    assert_eq!(stub.label, "read");
    let mut applied = source;
    applied.replace_range(
        list.replacement.start..list.replacement.end,
        stub.insertion.as_deref().unwrap(),
    );
    let (view, id) = analyze(&applied, &cancel);
    let result = view
        .queries()
        .definition_at(id, applied.rfind("String").unwrap(), &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(
        result.id,
        DeclarationId::Definition(NativeTypeConstructor::String.declaration())
    );
    let remaining = view.diagnostics(id, &cancel).unwrap();
    assert!(
        matches!(remaining.as_slice(), [diagnostic] if diagnostic.kind == captured.kind),
        "{applied}\n{remaining:?}"
    );
}

#[test]
fn trait_stub_requires_a_supported_absent_constant_for_e0209() {
    let fixed = repair(LIMIT, "E0209").unwrap();
    assert!(fixed.contains("const MAX: i32 = 0;"));
    assert_eq!(fixed.matches("const DEFAULT").count(), 1);
    check_expressions(&fixed, 0);
    let mixed = LIMIT.replace("const MAX: i32;", "const MAX: i32; fn read(self) -> bool;");
    let invalid = mixed.replace("Box<T> {}", "Box<T> { const MAX: bool = false; }");
    assert!(repair(&invalid, "E0209").is_none());
    let shadowed = mixed.replace("impl<T> Limit for Box<T>", "impl<i32> Limit for Box<i32>");
    assert!(repair(&shadowed, "E0209").is_none());
    let offset = shadowed.rfind('{').unwrap() + 1;
    let cancel = CancellationToken::default();
    let (view, id) = analyze(&shadowed, &cancel);
    let list = view
        .queries()
        .completion(id, offset, None, Default::default(), &cancel)
        .unwrap()
        .unwrap();
    let labels = list
        .candidates
        .iter()
        .map(|candidate| candidate.label.as_str())
        .collect::<Vec<_>>();
    assert_eq!(labels, ["read"]);
}

#[test]
fn making_a_local_writable_requires_safe_writes_and_unchanged_capture_semantics() {
    const INPUT: &str = include_str!("../../../tests/fixtures/lsp/actions-bindings.kgr");
    let cancel = CancellationToken::default();
    let input = INPUT
        .replace("var /* count */", "val /* count */")
        .replace('\n', "\r\n");
    for (extra, expected) in [
        ("current = 4;", true),
        ("current = false;", false),
        ("val read = || current;", false),
        ("val read = async { current };", false),
    ] {
        let source = input.replace("current += step;", &format!("current += step; {extra}"));
        let (view, file) = analyze(&source, &cancel);
        let errors = view.diagnostics(file, &cancel).unwrap();
        let start = source.find("current +=").unwrap();
        let assignment = errors
            .iter()
            .find(|error| {
                matches!(error.kind, DiagnosticKind::InvalidAssignmentTarget { .. })
                    && error.span == Some(Span::new(start, start + "current".len()))
            })
            .unwrap_or_else(|| panic!("{source}: {errors:?}"));
        let fixes = semantic_fixes(
            &view,
            view.source(file).unwrap(),
            assignment,
            Default::default(),
            &cancel,
        )
        .unwrap();
        if !expected {
            assert!(fixes.is_empty(), "{source}: {fixes:?}");
            continue;
        }
        let [plan] = fixes.as_slice() else {
            panic!("{fixes:?}")
        };
        let [edit] = plan.edits.as_slice() else {
            panic!("{plan:?}")
        };
        let mut repaired = source.clone();
        repaired.replace_range(edit.span.start..edit.span.end, &edit.text);
        assert_eq!(
            repaired,
            source.replacen("val /* count */", "var /* count */", 1)
        );
        let (view, file) = analyze(&repaired, &cancel);
        assert!(view.diagnostics(file, &cancel).unwrap().is_empty());
    }
}

const AGGREGATES: &str = include_str!("../../../tests/fixtures/lsp/actions-missing.kgr");

fn repair(source: &str, code: &str) -> Option<String> {
    let cancel = CancellationToken::default();
    let (view, id) = analyze(source, &cancel);
    let diagnostics = view.diagnostics(id, &cancel).unwrap();
    let item = diagnostics
        .iter()
        .find(|d| d.kind.code() == code)
        .unwrap_or_else(|| panic!("{source}\n{diagnostics:?}"));
    let plans = semantic_fixes(
        &view,
        view.source(id).unwrap(),
        item,
        Default::default(),
        &cancel,
    )
    .unwrap();
    let [plan] = plans.as_slice() else {
        assert!(plans.is_empty(), "{plans:?}");
        return None;
    };
    let mut result = source.to_owned();
    for edit in plan.edits.iter().rev() {
        result.replace_range(edit.span.start..edit.span.end, &edit.text);
    }
    Some(result)
}

fn check_expressions(source: &str, placeholders: usize) {
    let cancel = CancellationToken::default();
    let (view, id) = analyze(source, &cancel);
    let diagnostics = view.diagnostics(id, &cancel).unwrap();
    assert_eq!(diagnostics.len(), placeholders, "{source}\n{diagnostics:?}");
    for diagnostic in &diagnostics {
        let span = diagnostic.span.unwrap();
        assert_eq!(&source[span.start..span.end], "__todo");
        assert_eq!(diagnostic.kind.code(), "E0101");
    }
}

#[test]
fn missing_labels_preserve_existing_effects_and_require_matching_visible_locals() {
    let original = AGGREGATES.replace('\n', "\r\n");
    let partial = original.replace(
        "tick(), // Evaluate once.\r\n        ready,\r\n        amount,",
        "tick() // Evaluate once.",
    );
    let fixed = repair(&partial, "E0222").unwrap();
    assert_eq!(fixed, original);
    check_expressions(&fixed, 0);

    let empty = AGGREGATES.replace("Signal::Hit { ready, amount }", "Signal::Hit {}");
    assert_eq!(repair(&empty, "E0222").unwrap(), AGGREGATES);

    let shadow = empty.replace(
        "Signal::Hit {}",
        "static val amount: i32 = tick();\n    Signal::Hit {}",
    );
    let fixed = repair(&shadow, "E0222").unwrap();
    assert!(
        fixed.contains("Signal::Hit { ready, amount: __todo }"),
        "{fixed}"
    );
    check_expressions(&fixed, 1);
    let occupied = shadow.replace("Signal::Hit {}", "val __todo=1;\n    Signal::Hit {}");
    assert!(repair(&occupied, "E0222").is_none());
    for invalid in [
        "Signal::Hit { ready, ready }",
        "Signal::Hit { typo: ready }",
    ] {
        assert!(repair(&empty.replace("Signal::Hit {}", invalid), "E0222").is_none());
    }
}

#[test]
fn match_arms_use_checked_partial_payload_and_guard_coverage_in_order() {
    let suffix = "        Signal::Pair(..) => 2,\n        Signal::Hit { .. } => 3,\n        Signal::Done => 4,\n";
    let partial = AGGREGATES.replace(suffix, "");
    let fixed = repair(&partial, "E0301").unwrap();
    let expected = suffix
        .replace("=> 2", "=> __todo")
        .replace("=> 3", "=> __todo")
        .replace("=> 4", "=> __todo");
    assert_eq!(fixed, AGGREGATES.replace(suffix, &expected));
    check_expressions(&fixed, 3);
    check_expressions(&fixed.replace("__todo", "0"), 0);

    let aliases = partial.replace("Signal<i32>", "Signal").replace(
        "use crate::events::Signal;",
        "type Other = crate::events::Signal<bool>;\ntype Signal = crate::events::Signal<i32>;",
    );
    let fixed = repair(&aliases, "E0301").unwrap();
    assert!(fixed.contains(&expected), "{fixed}");
    check_expressions(&fixed.replace("__todo", "0"), 0);
}

fn analyze(text: &str, cancel: &CancellationToken) -> (ProjectView, FileId) {
    let mut sources = SourceDatabase::default();
    let module = ModuleIdentity::root("actions");
    sources
        .bind_module("/editor/root.kgr", module.clone())
        .unwrap();
    sources
        .bind_module("/editor/api.kgr", module.child("api").unwrap())
        .unwrap();
    let input = sources
        .set("/editor/root.kgr", text.into(), SourceLayer::Overlay)
        .unwrap();
    sources
        .set("/editor/api.kgr", API.into(), SourceLayer::Overlay)
        .unwrap();
    let snapshot = include_foundation(sources.snapshot(), cancel).unwrap();
    let view = SemanticDb::default().snapshot(snapshot, cancel).unwrap();
    (view, input)
}
