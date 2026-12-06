use crate::{authored_standard, source};
use kagari_analyzer::AnalyzerQueries;
use kagari_sema::analysis::AnalysisDatabase;
use std::collections::BTreeSet;

#[test]
fn standard_documentation_examples_check_against_the_authored_library() {
    let cancel = Default::default();
    let (input, _) = authored_standard::capture("documentation.kgr", "", false, &[]);
    let mut analysis = AnalysisDatabase::default();
    let snapshot = analysis.declarations(input, &cancel).unwrap();
    let queries = snapshot.queries();
    let mut examples = BTreeSet::new();
    for module in source::modules() {
        let documentation = queries.module_documentation(&module.identity).unwrap();
        assert!(
            !documentation.documentation.is_empty(),
            "{}",
            module.identity
        );
        let file = snapshot
            .files()
            .find(|file| file.source().module_identity() == &module.identity)
            .unwrap();
        assert_eq!(documentation.location.file, file.source().id());
        assert!(file.diagnostics().is_empty(), "{:?}", file.diagnostics());
        let comments = file.declarations().iter().filter_map(|declaration| {
            queries
                .documentation(&declaration.id)
                .map(|doc| doc.documentation)
        });
        for text in std::iter::once(documentation.documentation).chain(comments) {
            for block in text.split("```kgr\n").skip(1) {
                examples.insert(block.split_once("```").unwrap().0.to_owned());
            }
        }
    }
    assert!(!examples.is_empty());
    let mut failures = Vec::new();
    for (index, example) in examples.iter().enumerate() {
        let (input, root) =
            authored_standard::capture(&format!("doc-{index}.kgr"), example, false, &[]);
        let snapshot = analysis.snapshot(input, &cancel).unwrap();
        let result = snapshot.file(root).unwrap().result();
        if !result.diagnostics().is_empty() {
            failures.push(format!("{example}\n{:?}", result.diagnostics()));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}
