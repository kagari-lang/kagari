use crate::AnalyzerQueries;
use crate::file::FileQueries;
use crate::query_tests::imports_tests::insert;
use kagari_sema::db::{ProjectView, SemanticDb};
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer},
};

#[test]
fn unit_form_edits_refresh_an_untouched_consumer_like_fresh_analysis() {
    let mut sources = SourceDatabase::default();
    let api = insert(&mut sources, "api", "");
    let text = "use pkg::api::Tag; fn make() -> Tag<i32> { Tag::<i32> }";
    let root = insert(&mut sources, "root", text);
    let value = text.find("Tag::<").unwrap();
    let cancel = Default::default();
    let mut db = SemanticDb::default();
    for form in [" {}", "", ";", " {}"] {
        let provider = format!("pub struct Tag<T>{form}\npub fn next() {{}}");
        sources
            .set("mem://api", provider, SourceLayer::Overlay)
            .unwrap();
        let warm = db.snapshot(sources.snapshot(), &cancel).unwrap();
        let fresh = SemanticDb::default()
            .snapshot(sources.snapshot(), &cancel)
            .unwrap();
        let inspect = |view: &ProjectView| {
            let queries = view.queries();
            let definition = queries.definition_location(root, value, &cancel).unwrap();
            let list = queries
                .completion(root, value + 2, None, Default::default(), &cancel)
                .unwrap()
                .unwrap();
            let tags: Vec<_> = list
                .candidates
                .into_iter()
                .filter(|item| item.label == "Tag")
                .collect();
            (view.diagnostics(root, &cancel).unwrap(), definition, tags)
        };
        let result = inspect(&warm);
        assert_eq!(result, inspect(&fresh), "{form:?}");
        let (diagnostics, definition, tags) = result;
        assert_eq!(
            warm.diagnostics(api, &cancel).unwrap().is_empty(),
            !form.is_empty()
        );
        if form == ";" {
            assert!(diagnostics.is_empty(), "{diagnostics:?}");
            let origin = definition.unwrap();
            assert_eq!(origin.file, api);
            assert_eq!(tags.len(), 1);
            assert_eq!(tags[0].origin, Some(origin));
        } else {
            assert!(!diagnostics.is_empty());
            assert!(definition.is_none(), "{form:?}: {definition:?}");
            assert!(tags.is_empty(), "{form:?}: {tags:?}");
        }
    }
}

#[test]
fn transitive_alias_rename_invalidates_unchanged_caller() {
    let mut sources = SourceDatabase::default();
    insert(
        &mut sources,
        "library",
        "pub struct Data {} pub fn value() -> i32 { 1 }",
    );
    insert(
        &mut sources,
        "exports",
        "pub use pkg::library::{Data as old, value as old};",
    );
    insert(&mut sources, "facade", "pub use pkg::exports::*;");
    let text =
        "use pkg::facade as m; fn keep(x: m::old) -> m::old { x } fn main() -> i32 { m::old() }";
    let root = insert(&mut sources, "root", text);

    let offset = text.rfind("old()").unwrap();
    let mut analysis = SemanticDb::default();
    let first = analysis
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    assert!(
        first
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    assert!(
        FileQueries::new(first.module(root).unwrap(), &Default::default())
            .unwrap()
            .source_function_at(offset)
            .is_some()
    );
    sources
        .set(
            "mem://exports",
            "pub use pkg::library::{Data as old, value as new};".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let incremental = analysis
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let fresh = SemanticDb::default()
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let result = incremental.module(root).unwrap();
    assert_eq!(
        result.analyze(&Default::default()).unwrap().diagnostics(),
        fresh
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
    );
    assert!(
        result
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .any(|d| matches!(&d.kind, DiagnosticKind::UnknownName { name } if name == "m::old"))
    );
    assert!(
        FileQueries::new(result, &Default::default())
            .unwrap()
            .source_function_at(offset)
            .is_none()
    );
    assert!(
        incremental
            .queries()
            .source_target_at(root, offset, &Default::default())
            .unwrap()
            .is_none()
    );
    assert!(
        incremental
            .check_program(root, &Default::default())
            .is_err()
    );

    assert!(
        first
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    assert!(
        FileQueries::new(first.module(root).unwrap(), &Default::default())
            .unwrap()
            .source_function_at(offset)
            .is_some()
    );
}

#[test]
fn alias_target_swap_updates_calls_after_trivia_edit() {
    let mut sources = SourceDatabase::default();
    insert(
        &mut sources,
        "library",
        "pub struct Data {} pub fn number() -> i32 { 1 } pub fn flag() -> bool { true }",
    );
    insert(
        &mut sources,
        "exports",
        "pub use pkg::library::{Data as selected, number as selected, flag as spare};",
    );
    insert(&mut sources, "facade", "pub use pkg::exports::*;");
    let text = "use pkg::facade as m; fn main() -> i32 { val item: m::selected = m::selected {}; m::selected() }";
    let root = insert(&mut sources, "root", text);
    let mut analysis = SemanticDb::default();
    let first = analysis
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    assert!(
        first
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    sources
        .set(
            "mem://exports",
            "pub use pkg::library::{Data as selected, flag as selected, number as spare};".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    sources
        .set(
            "mem://root",
            format!("// trivia edit\n{text}"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let incremental = analysis
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let fresh = SemanticDb::default()
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let result = incremental
        .module(root)
        .unwrap()
        .analyze(&Default::default())
        .unwrap();
    let old_type = first
        .queries()
        .definition_at(
            root,
            text.find("m::selected").unwrap() + 3,
            &Default::default(),
        )
        .unwrap()
        .unwrap();
    let new_offset = "// trivia edit\n".len() + text.find("m::selected").unwrap() + 3;
    let new_type = incremental
        .queries()
        .definition_at(root, new_offset, &Default::default())
        .unwrap()
        .unwrap();
    assert_eq!(
        old_type.source_location().unwrap(),
        new_type.source_location().unwrap()
    );
    assert_eq!(
        new_type.source_location().unwrap(),
        fresh
            .queries()
            .definition_at(root, new_offset, &Default::default())
            .unwrap()
            .unwrap()
            .source_location()
            .unwrap()
    );
    assert_eq!(
        result.diagnostics(),
        fresh
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
    );
    assert!(result.diagnostics().iter().any(|d| matches!(&d.kind, DiagnosticKind::ReturnTypeMismatch { expected, found, .. } if expected == "i32" && found == "bool")));
}

#[test]
fn transitive_type_alias_swap_changes_the_current_signature_type() {
    let mut sources = SourceDatabase::default();
    insert(&mut sources, "library", "pub struct A {} pub struct B {}");
    insert(
        &mut sources,
        "exports",
        "pub use pkg::library::{A as Selected, B as Spare};",
    );
    insert(&mut sources, "facade", "pub use pkg::exports::*;");
    let text = "use pkg::facade as m; fn accept(x: m::Selected) {}";
    let root = insert(&mut sources, "root", text);
    let offset = text.find("m::Selected").unwrap();
    let mut analysis = SemanticDb::default();
    let first = analysis
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    assert!(
        first
            .module(root)
            .unwrap()
            .signature_diagnostics(&Default::default())
            .unwrap()
            .is_empty()
    );
    let old_type = FileQueries::new(first.module(root).unwrap(), &Default::default())
        .unwrap()
        .type_at(offset)
        .unwrap();
    sources
        .set(
            "mem://exports",
            "pub use pkg::library::{B as Selected, A as Spare};".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let current = analysis
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let fresh = SemanticDb::default()
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let result = current.module(root).unwrap();
    let current_type = FileQueries::new(result, &Default::default())
        .unwrap()
        .type_at(offset)
        .unwrap();
    assert_eq!(
        FileQueries::new(fresh.module(root).unwrap(), &Default::default())
            .unwrap()
            .type_at(offset),
        Some(current_type.clone())
    );
    assert_ne!(current_type, old_type);
    assert_eq!(
        FileQueries::new(first.module(root).unwrap(), &Default::default())
            .unwrap()
            .type_at(offset),
        Some(old_type)
    );
}
