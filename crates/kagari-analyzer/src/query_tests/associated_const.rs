use crate::AnalyzerQueries;
use kagari_hir::analysis::AnalysisDatabase;
use kagari_hir::types::*;
use kagari_hir::{declarations::DeclarationId, typeck::scalar::ScalarValue};
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::scalar::{BuiltinType, IntegerType};

#[test]
fn associated_constant_targets_and_values_follow_source_revisions() {
    let text = "trait Limit { const VALUE: i32 = 21; } struct N {} impl Limit for N {} fn edit() -> i32 { 1 } fn keep<T: Limit>(x: T) -> i32 { <T as Limit>::VALUE }";
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("cache.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = AnalysisDatabase::default();
    let snapshot = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let analysis = snapshot.file(file).unwrap();
    assert!(analysis.result().diagnostics().is_empty());
    let declaration = analysis
        .queries()
        .definition_at(text.rfind("VALUE").unwrap())
        .unwrap();
    assert_eq!(
        declaration.source_location().unwrap().range.start,
        text.find("VALUE").unwrap()
    );
    assert_eq!(
        analysis.queries().type_at(text.rfind("VALUE").unwrap()),
        Some(TypeId::Builtin(BuiltinType::I32))
    );
    let DeclarationId::Definition(owner) = &analysis
        .result()
        .facts()
        .declarations
        .iter()
        .find(|declaration| declaration.name == "keep")
        .unwrap()
        .id
    else {
        panic!("function identity")
    };
    let old = db
        .body(sources.snapshot(), owner, &Default::default())
        .unwrap()
        .unwrap();
    let id = old
        .lowered()
        .module
        .nodes
        .expressions()
        .find(|(id, _)| old.type_table().associated_const(*id).is_some())
        .unwrap()
        .0;
    let edited = text.replace("{ 1 }", "{ val n = 2; n }");
    sources
        .set("cache.kgr", edited.clone(), SourceLayer::Overlay)
        .unwrap();
    let current = db
        .body(sources.snapshot(), owner, &Default::default())
        .unwrap()
        .unwrap();
    assert!(current.type_table().associated_const(id).is_none());
    let current_const = current
        .lowered()
        .module
        .nodes
        .expressions()
        .find_map(|(id, _)| current.type_table().associated_const(id))
        .expect("current associated constant target");
    assert_eq!(
        current_const,
        old.type_table().associated_const(id).unwrap()
    );
    sources
        .set(
            "cache.kgr",
            edited.replace("= 21", "= 42"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let snapshot = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let facts = snapshot.file(file).unwrap().result().facts();
    assert!(
        facts
            .typed
            .const_values()
            .values()
            .any(|value| value == &ScalarValue::integer(42, IntegerType::I32).unwrap())
    );
    assert!(
        analysis
            .result()
            .facts()
            .typed
            .const_values()
            .values()
            .any(|value| value == &ScalarValue::integer(21, IntegerType::I32).unwrap())
    );
}
