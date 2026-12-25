use crate::{AnalyzerQueries, file::FileQueries};
use kagari_base::cancellation::*;
use kagari_hir::hir::ids::*;
use kagari_sema::db::SemanticDb;
use kagari_sema::resolver::resolved::*;
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

use kagari_source::source_database::{SourceDatabase, SourceLayer};

#[test]
fn broken_body_preserves_neighbor_and_member_receiver() {
    let mut sources = SourceDatabase::default();
    let text = "struct P { var n: i32 } fn bad() { val p = P { n: 1 }; p. } fn good() -> i32 { val answer = 42; answer }";
    let file = sources
        .set("a.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = SemanticDb::default()
        .snapshot(sources.snapshot(), &CancellationToken::default())
        .unwrap();
    let facts = snapshot.module(file).unwrap();
    assert!(
        !facts
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    assert_eq!(
        FileQueries::new(facts, &Default::default())
            .unwrap()
            .member_receiver_type(text.find("p. }").unwrap() + 2),
        Some(Ty::structure(NominalTy {
            associated_types: Default::default(),
            declaration: facts
                .analyze(&Default::default())
                .unwrap()
                .facts()
                .declarations
                .definition(ResolvedName::Struct(StructId::new(0)))
                .unwrap()
                .clone(),
            arguments: Vec::new(),
        }))
    );
    let offset = text.rfind("answer").unwrap();
    assert_eq!(
        FileQueries::new(facts, &Default::default())
            .unwrap()
            .type_at(offset),
        Some(Ty::builtin(BuiltinType::I32))
    );
    assert_eq!(
        FileQueries::new(facts, &Default::default())
            .unwrap()
            .visible_bindings(offset)
            .iter()
            .map(|b| b.declaration.name.as_str())
            .collect::<Vec<_>>(),
        vec!["answer"]
    );
    assert!(
        facts
            .analyze(&Default::default())
            .unwrap()
            .clone()
            .into_codegen()
            .is_err()
    );
}

#[test]
fn local_function_signature_edits_refresh_facts_and_retain_old_navigation() {
    let mut sources = SourceDatabase::default();
    let original = "fn outer() -> i32 { fn inner() -> i32 { 42 } inner() }";
    let file = sources
        .set("local.kgr", original.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let first = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    assert!(
        first
            .module(file)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    let call = original.rfind("inner()").unwrap();
    let old_site = FileQueries::new(first.module(file).unwrap(), &Default::default())
        .unwrap()
        .definition_at(call)
        .unwrap()
        .source_location()
        .unwrap();
    for changed in [
        "fn outer() -> i32 { fn inner(arg: bool); inner() }",
        "fn outer() -> i32 { fn inner() -> bool { true } inner() }",
        "fn outer() -> i32 { fn renamed() -> i32 { 42 } inner() }",
        "fn outer() -> i32 { fn inner() -> i32 { true } inner() }",
    ] {
        sources
            .set("local.kgr", changed.into(), SourceLayer::Overlay)
            .unwrap();
        let next = db
            .snapshot(sources.snapshot(), &Default::default())
            .unwrap();
        if let Some(signature) = changed.find("bool") {
            assert_eq!(
                next.queries()
                    .type_at(file, signature, &Default::default())
                    .unwrap(),
                Some(Ty::builtin(BuiltinType::Bool)),
                "even an unfinished nested signature belongs to the header arena",
            );
            assert!(next.module(file).unwrap().checked_analysis().is_none());
        }
        let result = next
            .module(file)
            .unwrap()
            .analyze(&Default::default())
            .unwrap();
        assert!(!result.diagnostics().is_empty(), "{changed}");
        assert!(result.clone().into_codegen().is_err());
    }
    assert_eq!(
        FileQueries::new(first.module(file).unwrap(), &Default::default())
            .unwrap()
            .definition_at(call)
            .unwrap()
            .source_location()
            .unwrap(),
        old_site
    );
    assert_eq!(
        FileQueries::new(first.module(file).unwrap(), &Default::default())
            .unwrap()
            .type_at(call),
        Some(Ty::builtin(BuiltinType::I32))
    );
}

#[test]
fn local_function_navigation_distinguishes_shadowed_blocks_and_moved_sources() {
    let source = "fn outer() -> i32 { fn same() -> i32 { 1 } val first = same(); { fn same() -> i32 { 2 } same(); } same() }";
    let mut sources = SourceDatabase::default();
    let mut db = SemanticDb::default();
    let mut retained = Vec::new();
    for prefix in ["", "// moved 😀\r\n"] {
        let text = format!("{prefix}{source}");
        let file = sources
            .set("local-navigation.kgr", text.clone(), SourceLayer::Overlay)
            .unwrap();
        let snapshot = db
            .snapshot(sources.snapshot(), &Default::default())
            .unwrap();
        let facts = snapshot.module(file).unwrap();
        assert!(
            facts
                .analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .is_empty()
        );
        let first = text.find("fn same").unwrap() + 3;
        let second = text.rfind("fn same").unwrap() + 3;
        for (call, expected) in [
            (text.find("= same()").unwrap() + 2, first),
            (text.find("same(); }").unwrap(), second),
            (text.rfind("same()").unwrap(), first),
        ] {
            assert_eq!(
                FileQueries::new(facts, &Default::default())
                    .unwrap()
                    .definition_at(call)
                    .unwrap()
                    .source_location()
                    .unwrap()
                    .range
                    .start,
                expected
            );
            let visible = FileQueries::new(facts, &Default::default())
                .unwrap()
                .visible_bindings(call);
            let named = visible
                .iter()
                .filter(|binding| binding.declaration.name == "same")
                .collect::<Vec<_>>();
            assert_eq!(named.len(), 1);
            assert_eq!(
                named[0].declaration.source_location().unwrap().range.start,
                expected
            );
        }
        retained.push((snapshot, file, text.rfind("same()").unwrap(), first));
    }
    for (snapshot, file, call, expected) in retained {
        assert_eq!(
            FileQueries::new(snapshot.module(file).unwrap(), &Default::default())
                .unwrap()
                .definition_at(call)
                .unwrap()
                .source_location()
                .unwrap()
                .range
                .start,
            expected
        );
    }
}
