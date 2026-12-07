use crate::{
    error::EmbeddingError, runtime::tests::language::library_namespaces::standard_session,
};
use kagari_source::source::SourceFile;

#[test]
fn invalid_iterator_outputs_and_overrides_are_diagnostics() {
    let engine = standard_session(Default::default());
    for source in [
        "fn removed(value: Cursor<i32>) {}",
        "struct C{} impl Iterator for C {type Item=i32;fn next(self)->i32 {42}}",
        "struct C {} impl Iterator for C { type Item = i32; fn next(self) -> Option<i32> { None } fn map<U>(self, f: fn(i32) -> U) -> core::iter::MapIterator<i32, U> { loop {} } }",
        "struct C {} impl Iterable for C { type Item = i32; fn iter(self) -> i32 { 42 } }",
        "fn take<T: Iterable<Item = String>>(x: T) {} fn bad(values: Iterator<Item = i32>) { take(values); }",
        "fn bad(it:Iterator<Item=i32>,other:Iterator<Item=bool>){it.chain(other);}",
        "fn bad(it:Iterator<Item=i32>){it.zip(42);}",
        "fn bad(it:Iterator<Item=i32>){it.filter_map(|x|x);}",
        "fn bad(it:Iterator<Item=i32>){it.for_each(|x|x);}",
    ] {
        assert!(
            matches!(
                engine.compile_to_artifact(
                    SourceFile::new("invalid-iterator.kgr", source),
                    Default::default(),
                ),
                Err(EmbeddingError::Diagnostics { .. })
            ),
            "{source}"
        );
    }
}

#[test]
fn removed_iterator_apis_are_rejected() {
    let engine = standard_session(Default::default());
    for source in [
        "fn bad(values: Iterable<Item = i32>) { values.into_iter(); }",
        "fn consume<I:IntoIterator>(values:I){}",
    ] {
        assert!(
            matches!(
                engine.compile_to_artifact(
                    SourceFile::new("removed-iterator-api.kgr", source),
                    Default::default(),
                ),
                Err(EmbeddingError::Diagnostics { .. })
            ),
            "{source}"
        );
    }
}
