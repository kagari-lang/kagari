use super::*;
use kagari_base::identity::ModuleIdentity;
use kagari_source::{
    line_index::PositionEncoding,
    source_database::{CapturedSource, SourceDatabase, SourceLayer},
};
use lsp_types::{
    Position, Range, TextDocumentContentChangeEvent, TextDocumentIdentifier, TextDocumentItem,
    VersionedTextDocumentIdentifier,
};

fn documents() -> TextState {
    TextState::new(SourceDatabase::new("c:/project").unwrap())
}

fn open(uri: &str, version: i32, text: &str) -> DidOpenTextDocumentParams {
    DidOpenTextDocumentParams {
        text_document: TextDocumentItem::new(
            uri.parse().unwrap(),
            "kagari".into(),
            version,
            text.into(),
        ),
    }
}

fn full(text: &str) -> TextDocumentContentChangeEvent {
    TextDocumentContentChangeEvent {
        range: None,
        range_length: None,
        text: text.into(),
    }
}

fn change(
    uri: &str,
    version: i32,
    content_changes: Vec<TextDocumentContentChangeEvent>,
) -> DidChangeTextDocumentParams {
    DidChangeTextDocumentParams {
        text_document: VersionedTextDocumentIdentifier::new(uri.parse().unwrap(), version),
        content_changes,
    }
}

fn close(uri: &str) -> DidCloseTextDocumentParams {
    DidCloseTextDocumentParams {
        text_document: TextDocumentIdentifier::new(uri.parse().unwrap()),
    }
}

#[test]
fn overlays_restore_base_or_disappear_and_reopen_preserves_identity() {
    for base in [None, Some("retained base")] {
        let mut sources = SourceDatabase::new("c:/project").unwrap();
        let uri = "file:///C:/project/a%20b.kgr";
        let name = "c:/project/a b.kgr";
        if let Some(text) = base {
            sources.set(name, text.into(), SourceLayer::Base).unwrap();
        }
        let mut docs = TextState::new(sources);
        docs.open(open(uri, 8, "你好😀\r\n")).unwrap();
        let id = docs.sources.file_id(name).unwrap();
        let retained = docs.sources.snapshot();
        docs.change(change(uri, 10, vec![full("fn {")])).unwrap();
        let edited = docs.sources.snapshot();
        assert_eq!(edited.file(id).unwrap().text(), "fn {");
        docs.close(close(uri)).unwrap();
        assert_eq!(docs.sources.snapshot().file(id).map(|f| f.text()), base);
        assert_eq!(retained.file(id).unwrap().text(), "你好😀\r\n");
        assert_eq!(edited.file(id).unwrap().text(), "fn {");
        docs.open(open(uri, 1, "")).unwrap();
        assert_eq!(docs.sources.file_id(name), Some(id));
        assert_eq!(docs.sources.snapshot().file(id).unwrap().text(), "");
        docs.change(change(uri, 2, vec![full("new lifecycle")]))
            .unwrap();
    }
}

#[test]
fn invalid_notifications_do_not_partially_commit_text_or_versions() {
    let mut docs = documents();
    let uri = "untitled:Untitled-1";
    assert!(docs.change(change(uri, 1, vec![full("unopened")])).is_err());
    assert!(docs.close(close(uri)).is_err());
    assert!(docs.sources.file_id(uri).is_none());
    docs.open(open(uri, 4, "before")).unwrap();
    let id = docs.sources.file_id(uri).unwrap();
    let before = docs.sources.snapshot();
    assert!(docs.open(open(uri, 99, "duplicate")).is_err());
    for version in [3, 4] {
        assert!(
            docs.change(change(uri, version, vec![full("stale")]))
                .is_err()
        );
    }
    let mut ranged = full("ranged");
    ranged.range = Some(Range::new(Position::new(0, 0), Position::new(1, 0)));
    let mut length_only = full("length only");
    length_only.range_length = Some(1);
    for invalid in [ranged, length_only] {
        assert!(
            docs.change(change(uri, 5, vec![full("partial"), invalid]))
                .is_err()
        );
        assert_eq!(docs.sources.snapshot().revision(), before.revision());
        assert_eq!(docs.sources.snapshot().file(id).unwrap().text(), "before");
    }
    docs.change(change(uri, 5, vec![full("intermediate"), full("after")]))
        .unwrap();
    assert_eq!(docs.sources.snapshot().file(id).unwrap().text(), "after");
    assert_eq!(before.file(id).unwrap().text(), "before");
}

#[test]
fn multiline_text_edits_preserve_physical_offsets_and_retained_revisions() {
    for eol in ["\n", "\r\n"] {
        let mut docs = documents();
        let uri = "untitled:strings.kgr";
        let original = [
            "fn f() { val text = r#\"",
            "🙂 {literal} \\n",
            "\"#; val cooked = \"",
            "🙂é {name:?}",
            "\"; val byte = b'\\xFF'; val bytes = b\"",
            "{bytes} \\x00\\xFF\\",
            "  continued\"; val raw_bytes = br#\"",
            "{raw_bytes} \\xFF",
            "\"#; }",
        ]
        .join(eol);
        docs.open(open(uri, 1, &original)).unwrap();
        let id = docs.sources.file_id(uri).unwrap();
        let retained = docs.sources.snapshot();
        let mut version = 1;
        for edited in [
            original.replace("\"#;", "\";"),
            original.replace("{bytes}", "🙂 {bytes}"),
            original.clone(),
        ] {
            version += 1;
            docs.change(change(uri, version, vec![full(&edited)]))
                .unwrap();
            let snapshot = docs.sources.snapshot();
            let file = snapshot.file(id).unwrap();
            assert_eq!(file.text(), edited);
            let offset = edited.find("{name").unwrap();
            let position = file.position(offset, PositionEncoding::Utf16).unwrap();
            assert_eq!(position.line, 3);
            assert_eq!(position.character, 4);
            assert_eq!(file.offset(position, PositionEncoding::Utf16), Some(offset));
            let byte_offset = edited.find("{bytes}").unwrap();
            let byte_position = file.position(byte_offset, PositionEncoding::Utf16).unwrap();
            assert_eq!(byte_position.line, 5);
            assert_eq!(
                byte_position.character,
                if edited.contains("🙂 {bytes}") {
                    3
                } else {
                    0
                }
            );
            assert_eq!(
                file.offset(byte_position, PositionEncoding::Utf16),
                Some(byte_offset)
            );
            assert_eq!(retained.file(id).unwrap().text(), original);
        }
    }
}

#[test]
fn export_file_uris_share_one_editable_buffer() {
    const NAME: &str = "c:/project/declarations/api.kgr";
    const URI: &str = "file:///c:/project/declarations/api.kgr";
    const EQUIVALENT_URI: &str = "file:///C:/project/declarations/%61pi.kgr";
    let mut sources = SourceDatabase::new("c:/project").unwrap();
    let generated = CapturedSource {
        key: NAME.into(),
        display_name: NAME.into(),
        module: ModuleIdentity::single_file("host"),
        text: "// published".into(),
    };
    let snapshot = sources
        .replace_generated(vec![generated], &Default::default())
        .unwrap();
    let mut docs = TextState::new(sources);
    let file = docs.sources.file_id(NAME).unwrap();
    docs.open(open(URI, 1, "// editor text")).unwrap();
    assert_eq!(
        docs.sources.snapshot().file(file).unwrap().text(),
        "// editor text"
    );
    assert!(
        docs.open(open(EQUIVALENT_URI, 1, "// published"))
            .unwrap_err()
            .contains("already open")
    );
    docs.change(change(EQUIVALENT_URI, 2, vec![full("// updated overlay")]))
        .unwrap();
    assert_eq!(
        docs.sources.snapshot().file(file).unwrap().text(),
        "// updated overlay"
    );
    docs.close(close(EQUIVALENT_URI)).unwrap();
    assert_eq!(
        docs.sources.snapshot().file(file).unwrap().text(),
        snapshot.file(file).unwrap().text()
    );
}

#[test]
fn protocol_versions_advance_independently_of_source_revisions() {
    let mut docs = documents();
    let uri = "memory://scratch/main.kgr?view=1#body";
    docs.open(open(uri, -1, "same")).unwrap();
    let before = docs.sources.snapshot().revision();
    let mut same = full("same");
    same.range = Some(Range::new(Position::new(0, 0), Position::new(0, 4)));
    docs.change(change(uri, 7, vec![same])).unwrap();
    assert_eq!(docs.sources.snapshot().revision(), before);
    assert!(docs.change(change(uri, 7, vec![full("stale")])).is_err());
    docs.change(change(uri, 8, vec![])).unwrap();
    assert!(docs.change(change(uri, 8, vec![full("stale")])).is_err());
    assert_eq!(docs.sources.snapshot().revision(), before);
}

#[test]
fn aliases_share_open_state_and_rejected_inputs_create_no_sources() {
    let mut docs = documents();
    docs.open(open("file:///C:/project/a%20b.kgr", 1, "before"))
        .unwrap();
    assert!(
        docs.open(open("file://localhost/c:/project/a%20b.kgr", 2, "alias"))
            .is_err()
    );
    docs.change(change(
        "file:///c:/project/a%20b.kgr",
        2,
        vec![full("after")],
    ))
    .unwrap();
    docs.close(close("file://localhost/C:/project/a%20b.kgr"))
        .unwrap();
    assert_eq!(docs.sources.snapshot().files().count(), 0);
    let revision = docs.sources.snapshot().revision();
    for uri in [
        "file://server/share/a.kgr",
        "file:////server/share/a.kgr",
        "file:///C:/a.kgr?query",
    ] {
        assert!(docs.open(open(uri, 1, "rejected")).is_err());
    }
    let mut wrong_language = open("untitled:Other", 1, "");
    wrong_language.text_document.language_id = "rust".into();
    assert!(docs.open(wrong_language).is_err());
    assert_eq!(docs.sources.snapshot().revision(), revision);
    assert!(docs.sources.file_id("untitled:Other").is_none());
}
