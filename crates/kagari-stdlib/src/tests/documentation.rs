use crate::authored_standard;
use kagari_analyzer::AnalyzerQueries;
use kagari_core_source::LIBRARY as FOUNDATION;
use kagari_sema::db::SemanticDb;
use kagari_std_source::{LIBRARY, OUTPUT};
use std::collections::BTreeMap;

#[test]
fn standard_documentation_examples_check_against_the_authored_library() {
    let cancel = Default::default();
    let (input, _) =
        authored_standard::capture_profile("documentation.kgr", "", Default::default());
    let mut analysis = SemanticDb::default();
    let snapshot = analysis.snapshot(input, &cancel).unwrap();
    let queries = snapshot.queries();
    let mut examples = BTreeMap::new();
    for (package, module) in FOUNDATION
        .modules()
        .chain(LIBRARY.modules())
        .chain(OUTPUT.modules())
    {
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
            let mut lines = text.lines();
            while let Some(line) = lines.next() {
                if !matches!(line.trim(), "```kgr" | "```kagari") {
                    continue;
                }
                let mut example = String::new();
                loop {
                    let line = lines
                        .next()
                        .unwrap_or_else(|| panic!("unclosed example in {identity}"));
                    if line.trim() == "```" {
                        break;
                    }
                    example.push_str(line);
                    example.push('\n');
                }
                assert!(!example.trim().is_empty(), "empty example in {identity}");
                examples.entry(example).or_insert_with(|| identity.clone());
            }
        }
    }
    assert!(!examples.is_empty());
    let mut failures = Vec::new();
    for (index, (example, identity)) in examples.iter().enumerate() {
        let (input, root) = authored_standard::capture_profile(
            &format!("doc-{index}.kgr"),
            example,
            Default::default(),
        );
        let snapshot = analysis.snapshot(input, &cancel).unwrap();
        let result = snapshot
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap();
        if !result.diagnostics().is_empty() {
            failures.push(format!("{identity}\n{example}\n{:?}", result.diagnostics()));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}
