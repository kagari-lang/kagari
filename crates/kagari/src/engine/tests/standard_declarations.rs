use super::source_snapshots::standard_session;
use crate::error::EmbeddingError;
use kagari_source::source::SourceFile;
use rstest::rstest;

#[rstest]
#[case::array_free_len("std::array::len([1]);", "len")]
#[case::set_free_contains("std::set::contains([1], 1);", "set")]
#[case::array_join_receiver("[1].join(\",\");", "join")]
fn standard_operations_reject_unavailable_exports_and_receivers(
    #[case] body: &str,
    #[case] name: &str,
) {
    let engine = standard_session();
    let error = engine
        .compile_source(SourceFile::new(
            "removed-standard-api.kgr",
            format!("fn main() {{ {body} }}"),
        ))
        .unwrap_err();
    assert!(
        matches!(&error, EmbeddingError::Diagnostics { diagnostics }
        if diagnostics.iter().any(|diagnostic| diagnostic.message.contains(name))),
        "{error:?}"
    );
}
