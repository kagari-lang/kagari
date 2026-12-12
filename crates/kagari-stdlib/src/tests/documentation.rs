use crate::authored_standard;
use kagari_analyzer::AnalyzerQueries;
use kagari_sema::db::SemanticDb;
use kagari_std_source::LIBRARY;
use std::collections::BTreeSet;

#[test]
fn standard_documentation_examples_check_against_the_authored_library() {
    let cancel = Default::default();
    let (input, _) = authored_standard::capture("documentation.kgr", "", false);
    let mut analysis = SemanticDb::default();
    let snapshot = analysis.snapshot(input, &cancel).unwrap();
    let queries = snapshot.queries();
    let mut examples = BTreeSet::new();
    for (package, module) in LIBRARY.modules() {
        let identity = package.identity(module).unwrap();
        let documentation = queries.module_documentation(&identity).unwrap();
        assert!(!documentation.documentation.is_empty(), "{}", identity);
        let file = snapshot
            .modules()
            .find(|file| file.source().module_identity() == &identity)
            .unwrap();
        assert_eq!(documentation.location.file, file.source().id());
        assert!(
            file.signature_diagnostics(&Default::default())
                .unwrap()
                .is_empty(),
            "{:?}",
            file.signature_diagnostics(&Default::default()).unwrap()
        );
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
        let (input, root) = authored_standard::capture(&format!("doc-{index}.kgr"), example, false);
        let snapshot = analysis.snapshot(input, &cancel).unwrap();
        let result = snapshot
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap();
        if !result.diagnostics().is_empty() {
            failures.push(format!("{example}\n{:?}", result.diagnostics()));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}
