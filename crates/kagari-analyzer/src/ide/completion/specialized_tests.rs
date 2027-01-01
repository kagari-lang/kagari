use super::{CompletionKind, CompletionList, CompletionRelevance};
use crate::{AnalyzerQueries, query_tests::with_foundation};
use kagari_sema::db::{ProjectView, SemanticDb};
use kagari_source::{
    identity::FileId,
    source_database::{SourceDatabase, SourceLayer},
};

const SOURCE: &str = include_str!("../../../tests/fixtures/lsp/completion-members.kgr");

fn snapshot(text: &str) -> (ProjectView, FileId) {
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("members.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = SemanticDb::default()
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    (snapshot, file)
}

fn candidates(view: &ProjectView, file: FileId, offset: usize) -> CompletionList {
    view.queries()
        .completion(file, offset, None, Default::default(), &Default::default())
        .unwrap()
        .unwrap()
}

#[test]
fn braced_fields_use_the_selected_owner_and_hide_written_or_private_fields() {
    let (view, file) = snapshot(SOURCE);
    for (at, relevance) in [
        (", ..point", CompletionRelevance::Expected),
        (", .. }", CompletionRelevance::Local),
    ] {
        let offset = SOURCE.find(at).unwrap() + 1;
        let list = candidates(&view, file, offset);
        let [remaining] = list.candidates.as_slice() else {
            panic!("unexpected fields {list:?}")
        };
        assert_eq!(remaining.kind, CompletionKind::Field);
        assert_eq!(remaining.label, "y");
        assert_eq!(remaining.insertion.as_deref(), Some("y,"));
        assert_eq!(remaining.detail.as_deref(), Some("i32"));
        assert_eq!(remaining.relevance, relevance);
        let site = remaining.origin.unwrap().range;
        assert_eq!(&SOURCE[site.start..site.end], "y");
    }
    let offset = SOURCE.find("Point {}").unwrap() + "Point {".len();
    let list = candidates(&view, file, offset);
    assert_eq!(
        list.candidates
            .iter()
            .map(|candidate| candidate.label.as_str())
            .collect::<Vec<_>>(),
        ["x", "y"]
    );
    let mismatched = SOURCE.replace("y: i32", "y: bool");
    let (view, file) = snapshot(&mismatched);
    let list = candidates(&view, file, mismatched.find(", ..point").unwrap() + 1);
    let [field] = list.candidates.as_slice() else {
        panic!("unexpected fields {list:?}")
    };
    assert_eq!(field.label, "y");
    assert_eq!(field.insertion.as_deref(), Some("y: "));
    assert_eq!(field.choice.template(), Some("y: $0,"));
    assert_eq!(field.relevance, CompletionRelevance::Local);
}

#[test]
fn impl_completion_offers_missing_stubs_with_declared_identity() {
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("members.kgr", SOURCE.into(), SourceLayer::Base)
        .unwrap();
    let view = SemanticDb::default()
        .snapshot(with_foundation(sources.snapshot()), &Default::default())
        .unwrap();
    let offset =
        SOURCE.find("impl Measure for Reader {").unwrap() + "impl Measure for Reader {".len();
    let list = candidates(&view, file, offset);
    assert_eq!(
        list.candidates
            .iter()
            .map(|candidate| candidate.label.as_str())
            .collect::<Vec<_>>(),
        ["Item", "LIMIT", "measure"]
    );
    for stub in list.candidates {
        assert_eq!(stub.kind, CompletionKind::Stub);
        assert!(stub.declaration.is_some());
        let insertion = stub.insertion.unwrap();
        match stub.label.as_str() {
            "Item" => assert_eq!(insertion, "type Item = ();"),
            "LIMIT" => assert_eq!(insertion, "const LIMIT: i32 = 0;"),
            "measure" => assert!(
                insertion.starts_with("fn measure(self) -> ")
                    && insertion.contains("::Item")
                    && insertion.ends_with("{ core::panic::todo() }")
            ),
            _ => panic!("unrecognized stub {}", stub.label),
        }
    }
}

#[test]
fn absent_placeholder_only_suppresses_method_stubs() {
    let (view, file) = snapshot(SOURCE);
    let offset =
        SOURCE.find("impl Measure for Reader {").unwrap() + "impl Measure for Reader {".len();
    let list = candidates(&view, file, offset);
    let labels: Vec<_> = list
        .candidates
        .iter()
        .map(|item| item.label.as_str())
        .collect();
    assert_eq!(labels, ["Item", "LIMIT"]);
}

#[test]
fn lint_policy_names_and_rule_ids_fill_only_attribute_positions() {
    let (view, file) = snapshot(SOURCE);
    let attribute = SOURCE.find("allow(").unwrap();
    let names = candidates(&view, file, attribute);
    let has = |name: &str| {
        names
            .candidates
            .iter()
            .any(|candidate| candidate.label == name)
    };
    assert!(["allow", "warn", "deny", "expect"].into_iter().all(has));
    assert!(!has("meta") && !has("tool"));
    let rule = SOURCE.find("unused_parameter").unwrap();
    let rules = candidates(&view, file, rule + "unused_".len());
    let selected = rules
        .candidates
        .iter()
        .find(|candidate| candidate.label == "unused_parameter")
        .unwrap();
    assert_eq!(selected.kind, CompletionKind::Attribute);
    assert_eq!(
        selected.insertion.as_deref().unwrap_or(&selected.label),
        "unused_parameter"
    );
    assert_eq!(
        &SOURCE[rules.replacement.start..rules.replacement.end],
        "unused_parameter"
    );
    for prefix in ["#[rpc::allow(", "val text = "] {
        let start = SOURCE.find(prefix).unwrap() + prefix.len();
        assert!(
            view.queries()
                .completion(
                    file,
                    start + "\"unused_".len(),
                    None,
                    Default::default(),
                    &Default::default()
                )
                .unwrap()
                .is_none()
        );
    }
}
