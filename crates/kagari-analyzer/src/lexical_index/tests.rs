use crate::lexical_index::LexicalIndex;
use kagari_base::cancellation::CancellationToken;
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use std::{collections::BTreeSet, sync::Arc};

const DEFINITION: &str = include_str!("../../tests/fixtures/lexical/definition.kgr");
const ALIAS: &str = include_str!("../../tests/fixtures/lexical/alias.kgr");
const TRANSITIVE: &str = include_str!("../../tests/fixtures/lexical/transitive.kgr");
const CONSUMER: &str = include_str!("../../tests/fixtures/lexical/consumer.kgr");
const NOISE: &str = include_str!("../../tests/fixtures/lexical/noise.kgr");
const GLOB: &str = include_str!("../../tests/fixtures/lexical/glob.kgr");

#[test]
fn aliases_select_only_token_candidates_and_keep_other_owners_during_an_edit() {
    let cancel = CancellationToken::default();
    let mut db = SourceDatabase::default();
    let names = [
        "untitled:definition",
        "untitled:alias",
        "untitled:duplicate",
        "untitled:transitive",
        "untitled:consumer",
        "untitled:noise",
        "untitled:glob",
    ];
    let files: Vec<_> = names
        .iter()
        .zip([DEFINITION, ALIAS, ALIAS, TRANSITIVE, CONSUMER, NOISE, GLOB])
        .map(|(name, text)| db.set(name, text.to_owned(), SourceLayer::Overlay).unwrap())
        .collect();

    let source = db.snapshot();
    let index = LexicalIndex::update(None, &source, &cancel).unwrap();
    let candidates =
        |index: &LexicalIndex, source| index.candidates("calculate", source, &cancel).unwrap();
    assert_eq!(
        candidates(&index, &source),
        Some(files[..5].iter().copied().collect())
    );
    assert_eq!(
        index
            .declarations()
            .filter(|(name, _)| name.starts_with("calc"))
            .flat_map(|(_, entries)| entries)
            .map(|entry| entry.file)
            .collect::<Vec<_>>(),
        [files[0]]
    );
    let name = index.named("calculate").next().unwrap();
    assert_eq!(&DEFINITION[name.span.start..name.span.end], "calculate");
    assert_eq!(
        index
            .matching_files(None, |name| name.starts_with("imp"), &cancel)
            .unwrap(),
        [files[3], files[4], files[6]].into()
    );
    assert_eq!(
        index
            .matching_files(Some("no_literal"), |_| false, &cancel)
            .unwrap(),
        [files[6]].into()
    );

    // A moved declaration changes outline coordinates but not identifier membership.
    db.set(names[0], format!("\n{DEFINITION}"), SourceLayer::Overlay)
        .unwrap();
    let moved = db.snapshot();
    let shifted = LexicalIndex::update(Some(&index), &moved, &cancel).unwrap();
    let current = shifted.named("calculate").next().unwrap();
    assert_eq!(current.span.start, name.span.start + 1);
    assert_eq!(current.revision, moved.file(files[0]).unwrap().revision());
    assert_eq!(candidates(&shifted, &moved), candidates(&index, &source));

    db.close_overlay(names[1]).unwrap();
    let removed = db.snapshot();
    assert_eq!(candidates(&index, &removed), None);
    let next = LexicalIndex::update(Some(&shifted), &removed, &cancel).unwrap();
    assert_eq!(
        candidates(&next, &removed),
        Some([files[0], files[2], files[3], files[4]].into())
    );
    assert!(Arc::ptr_eq(&index.files[&files[4]], &next.files[&files[4]]));

    db.set(names[2], NOISE.to_owned(), SourceLayer::Overlay)
        .unwrap();
    let edited = db.snapshot();
    assert_eq!(candidates(&next, &edited), None);
    let updated = LexicalIndex::update(Some(&next), &edited, &cancel).unwrap();
    assert_eq!(
        candidates(&updated, &edited),
        Some(BTreeSet::from([files[0]]))
    );
    assert_eq!(
        candidates(&index, &source),
        Some(files[..5].iter().copied().collect())
    );
}
