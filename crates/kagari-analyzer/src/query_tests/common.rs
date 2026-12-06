use kagari_sema::{analysis::AnalysisSnapshot, declarations::Declaration};

#[track_caller]
pub(super) fn assert_source_spelling(
    snapshot: &AnalysisSnapshot,
    declaration: &Declaration,
    uri: &str,
    spelling: &str,
) {
    let location = declaration.source_location().expect("authored declaration");
    let source = snapshot.source(location.file).expect("declaration source");
    assert_eq!(source.name(), uri);
    let range = source.local_range(location).expect("current source range");
    assert_eq!(&source.text()[range.start..range.end], spelling);
}
