use super::{
    CompletionKind, Insertion, SemanticDb, SourceDatabase, analyze, analyze_with, fixture_module,
    project_packages, set_fixture, with_standard_sources,
};
use crate::{
    AnalyzerQueries,
    ide::completion::{InsertionStyle, agreement},
    query_tests::first_use_project,
};

#[test]
fn constructor_imports_follow_the_edited_segment() {
    let cancel = Default::default();
    for (draft, label, invoke) in [
        ("H¦", "HashMap", false),
        ("Has¦", "HashMap", false),
        ("HashMap¦", "HashMap", false),
        ("Hash¦::new()", "HashMap", false),
        ("HashMap::¦", "new", true),
        ("HashMap::ne¦", "new", true),
        ("HashMap::ne¦::<i32, bool>()", "new", false),
    ] {
        // The parser can consume the next statement as the missing segment.
        let separator = if draft.ends_with("::¦") { "\n" } else { "; " };
        let marked = format!(
            "mod api {{ pub fn HashMap() {{}} }} fn f() {{ val m = {draft}{separator}m.insert(1, true); }}"
        );
        let mut source = marked.replace('¦', "");
        let (file, view) = analyze_with(&source, with_standard_sources);
        let menu = agreement::complete(
            &[&view],
            file,
            marked.find('¦').unwrap(),
            None,
            InsertionStyle::Arguments,
            true,
            &cancel,
        )
        .unwrap()
        .unwrap();
        let (route, group) = menu
            .imports
            .iter()
            .find(|(route, group)| {
                route.path == "std::collections::HashMap" && group[0].label == label
            })
            .unwrap_or_else(|| panic!("{draft}"));
        assert_eq!(
            group[0].kind,
            if label == "new" {
                CompletionKind::Method
            } else {
                CompletionKind::Struct
            }
        );
        let edit = route.import.as_ref().unwrap();
        assert!(edit.text.contains("use std::collections::HashMap;"));
        assert_eq!(group[0].insertion.as_deref(), Some(label));
        if invoke {
            assert!(matches!(&group[0].choice, Insertion::Invoke(params) if params.arity() == 0));
        } else {
            assert_eq!(group[0].choice, Insertion::Plain);
        }
        if draft.contains("::") {
            assert!(
                !menu
                    .imports
                    .iter()
                    .any(|(route, _)| route.path == "crate::api::HashMap")
            );
        }
        if draft.contains("::<") {
            source.replace_range(
                menu.replacement.start..menu.replacement.end,
                &route.replacement,
            );
            source.replace_range(edit.span.start..edit.span.end, &edit.text);
            let (file, applied) = analyze_with(&source, with_standard_sources);
            let diagnostics = applied.diagnostics(file, &cancel).unwrap();
            assert!(diagnostics.is_empty(), "{source}: {diagnostics:?}");
            let target = applied
                .queries()
                .definition_location(file, source.find("new").unwrap(), &cancel)
                .unwrap();
            assert_eq!(target, group[0].origin);
        }
    }
}

#[test]
fn first_dependency_constructor_resolves_to_the_proposed_member() {
    let cancel = Default::default();
    let (definition, mut snapshot) = first_use_project();
    let provider = fixture_module("provider", &[]);
    for (draft, owner, label) in [
        ("Token::ma¦", "Token", Some("make")),
        ("Token::¦", "Token", Some("make")),
        ("To¦::make()", "Token", Some("Token")),
        ("Handle::make¦()", "Handle", Some("make")),
        ("val t = Token::ma¦; t.read()", "Token", Some("make")),
        ("val t = Token::¦; t.read()", "Token", Some("make")),
        ("Token::ma¦().read()", "Token", Some("make")),
        ("Token::ma¦(); missing.read()", "Token", None),
        ("Token::hi¦", "Token", None),
        ("To¦::make(1)", "Token", None),
        ("Other::make(); Token::ma¦", "Token", None),
    ] {
        let marked = format!("fn f() {{ {draft}; }}");
        let mut source = marked.replace('¦', "");
        let (file, view) = snapshot(&source);
        let importer = view.queries().analysis_at(file, 0).unwrap();
        let active = importer.aggregates(&cancel).unwrap();
        assert!(!active.scope(&cancel).unwrap().includes_module(&provider));
        let menu = agreement::complete(
            &[&view],
            file,
            marked.find('¦').unwrap(),
            None,
            InsertionStyle::Arguments,
            true,
            &cancel,
        )
        .unwrap()
        .unwrap();
        let path = format!("dep::{owner}");
        let mut routes = menu.imports.iter().filter(|(route, group)| {
            route.path == path && label.is_none_or(|label| group[0].label == label)
        });
        let first = routes.next();
        assert_eq!(first.is_some(), label.is_some(), "{draft}");
        assert!(routes.next().is_none(), "{draft}");
        let Some((route, group)) = first else {
            continue;
        };
        let edit = route.import.as_ref().unwrap();
        assert_eq!(edit.text.trim(), format!("use {path};"));
        let replacement = if draft.ends_with('¦') || draft.contains("¦;") {
            assert!(matches!(&group[0].choice, Insertion::Invoke(params) if params.arity() == 0));
            format!("{}()", route.replacement)
        } else {
            assert_eq!(group[0].choice, Insertion::Plain);
            route.replacement.clone()
        };
        source.replace_range(menu.replacement.start..menu.replacement.end, &replacement);
        source.replace_range(edit.span.start..edit.span.end, &edit.text);
        let (file, applied) = snapshot(&source);
        let errors = applied.diagnostics(file, &cancel).unwrap();
        assert!(errors.is_empty(), "{source}: {errors:?}");
        let resolved = applied
            .queries()
            .definition_location(file, source.find("make").unwrap(), &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(resolved.file, definition);
        if group[0].kind == CompletionKind::Method {
            assert_eq!(Some(resolved), group[0].origin);
        }
    }
}

#[test]
fn imported_call_requires_a_callable_member_and_viable_owner() {
    let cancel = Default::default();
    let (provider, mut snapshot) = first_use_project();
    let mut offered = Vec::new();
    for draft in [
        "Limits::MA¦",
        "(Limits::MA¦)()",
        "Li¦::MAX()",
        "Disabled::ma¦()",
        "Active::ma¦()",
    ] {
        let marked = format!("fn f() {{ {draft}; }}");
        let (file, view) = snapshot(&marked.replace('¦', ""));
        assert!(view.diagnostics(provider, &cancel).unwrap().is_empty());
        let menu = agreement::complete(
            &[&view],
            file,
            marked.find('¦').unwrap(),
            None,
            InsertionStyle::Arguments,
            true,
            &cancel,
        )
        .unwrap()
        .unwrap();
        for (route, _) in menu.imports {
            offered.push((draft, route.replacement));
        }
    }
    assert_eq!(
        offered,
        [
            ("Limits::MA¦", "MAX".to_owned()),
            ("Active::ma¦()", "make".to_owned())
        ]
    );
}

#[test]
fn joint_leaf_selects_the_written_intention() {
    let cancel = Default::default();
    for (draft, kind) in [
        ("To¦", CompletionKind::Function),
        ("To¦:: /* keep */ <i32>()", CompletionKind::Function),
        ("To¦::new()", CompletionKind::Struct),
        ("Token::ne¦()", CompletionKind::Method),
    ] {
        let marked = format!(
            "mod api {{ pub struct Token {{}} pub fn Token<T>() {{}} impl Token {{ pub fn new() {{}} }} }} fn f() {{ {draft}; }}"
        );
        let (file, view) = analyze(&marked.replace('¦', ""));
        let menu = agreement::complete(
            &[&view, &view],
            file,
            marked.find('¦').unwrap(),
            None,
            InsertionStyle::Arguments,
            true,
            &cancel,
        )
        .unwrap()
        .unwrap();
        let mut matching = menu
            .imports
            .iter()
            .filter(|(route, _)| route.path == "crate::api::Token");
        let (route, group) = matching.next().unwrap_or_else(|| panic!("{draft}"));
        assert!(matching.next().is_none());
        assert!(route.import.is_some() && route.bindings.is_some());
        assert_eq!(group.len(), 2);
        assert_eq!(group[0].kind, kind, "{draft}");
        if draft.contains("::") {
            assert_eq!(group[0].choice, Insertion::Plain);
        }
    }
}

#[test]
fn recovery_requires_an_unbound_head_and_accessible_member() {
    let cancel = Default::default();
    for (scope, draft, expected) in [
        ("fn f()", "Alias::ne¦", Some("new")),
        ("fn f()", "Token::ne¦", Some("new")),
        ("fn f()", "Token::hi¦", None),
        ("fn f()", "To¦::hidden()", None),
        ("fn f()", "To¦::absent()", None),
        ("fn f<Token>()", "Token::ne¦", None),
        ("fn f(Token:i32)", "Token::ne¦", None),
        ("struct Token {} fn f()", "Token::ne¦", None),
        ("type Token = i32; fn f()", "Token::ne¦", None),
        ("fn Token() {} fn f()", "Token::ne¦", None),
        ("fn f<Token>()", "To¦::new()", Some("crate::api::Token")),
    ] {
        let marked = format!(
            "mod api {{ pub struct Token {{}} pub type Alias = Token; impl Token {{ pub fn new() {{}} fn hidden() {{}} }} }} {scope} {{ {draft}; }}"
        );
        let (file, view) = analyze(&marked.replace('¦', ""));
        let menu = agreement::complete(
            &[&view],
            file,
            marked.find('¦').unwrap(),
            None,
            InsertionStyle::Plain,
            false,
            &cancel,
        )
        .unwrap()
        .unwrap();
        let mut imports = menu
            .imports
            .iter()
            .filter(|(route, _)| route.path.starts_with("crate::api::"));
        let first = imports.next();
        assert_eq!(
            first.map(|(route, _)| route.replacement.as_str()),
            expected,
            "{marked}"
        );
        assert!(imports.next().is_none(), "{marked}");
        if let Some((route, group)) = first {
            assert_eq!(group[0].choice, Insertion::Plain);
            assert_eq!(route.import.is_some(), expected == Some("new"));
        }
    }
}

#[test]
fn only_closed_argument_lists_constrain_imported_calls() {
    let cancel = Default::default();
    for (draft, expected) in [
        ("To¦::make()", &["crate::empty::Token"][..]),
        ("Token::ma¦(1)", &["crate::one::Token"]),
        ("To¦::make(", &["crate::empty::Token", "crate::one::Token"]),
        ("fetch¦::<i32>()", &["crate::one::fetch"]),
        ("fetch¦::<i32, bool>()", &[]),
        ("fetch¦::<i32>(", &["crate::one::fetch"]),
        ("To¦::make::<i32>()", &[]),
        (
            "outer(To¦::make)",
            &["crate::empty::Token", "crate::one::Token"],
        ),
    ] {
        let marked = format!(
            "mod empty {{ pub struct Token {{}} impl Token {{ pub fn make() {{}} }} pub fn fetch() {{}} }}
             mod one {{ pub struct Token {{}} impl Token {{ pub fn make(n:i32) {{}} }} pub fn fetch<T>() {{}} }}
             fn fetch() {{}} fn f() {{ {draft}; }}"
        );
        let (file, view) = analyze(&marked.replace('¦', ""));
        let menu = agreement::complete(
            &[&view],
            file,
            marked.find('¦').unwrap(),
            None,
            InsertionStyle::Arguments,
            true,
            &cancel,
        )
        .unwrap()
        .unwrap();
        if draft.starts_with("fetch") {
            assert!(
                !menu
                    .candidates
                    .iter()
                    .any(|group| group[0].label == "fetch"),
                "{draft}"
            );
        }
        let paths = menu
            .imports
            .iter()
            .map(|(route, _)| route.path.as_str())
            .filter(|path| path.ends_with("::Token") || path.ends_with("::fetch"))
            .collect::<Vec<_>>();
        assert_eq!(paths, expected, "{draft}");
    }
}

#[test]
fn shared_constructor_checks_the_companion_binding() {
    let cancel = Default::default();
    let mut sources = SourceDatabase::default();
    let app = "mod types { pub struct Token {} impl Token { pub fn new() {} } }
               mod api { pub use crate::types::Token; pub use dep::*; }
               mod fallback { pub use crate::types::Token; } fn f() { Token::ne; }";
    let file = set_fixture(&mut sources, "app", fixture_module("app", &[]), app);
    set_fixture(
        &mut sources,
        "left",
        fixture_module("left", &[]),
        "pub fn Token() {}",
    );
    set_fixture(
        &mut sources,
        "right",
        fixture_module("right", &[]),
        "pub fn other() {}",
    );
    let views = ["left", "right"].map(|package| {
        SemanticDb::default()
            .snapshot(
                project_packages(sources.snapshot(), &[("app", "dep", package)]),
                &cancel,
            )
            .unwrap()
    });
    let selected = |owners: &[_]| {
        agreement::complete(
            owners,
            file,
            app.rfind("ne;").unwrap() + 2,
            None,
            InsertionStyle::Plain,
            false,
            &cancel,
        )
        .unwrap()
        .unwrap()
        .imports
        .into_iter()
        .filter(|(_, group)| group[0].label == "new")
        .map(|(route, _)| route.path)
        .collect::<Vec<_>>()
    };
    assert_eq!(selected(&[&views[0]]), ["crate::api::Token"]);
    assert_eq!(selected(&[&views[1]]), ["crate::api::Token"]);
    // The same canonical owner, but only the later route agrees in both namespaces.
    assert_eq!(
        selected(&[&views[0], &views[1]]),
        ["crate::fallback::Token"]
    );
}
