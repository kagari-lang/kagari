use super::*;

#[test]
fn replay_preserves_grammatical_operators_and_significant_gaps() {
    // The attribute path is an HIR value. The gap in it is significant,
    // unlike the comment separating this declaration from its initializer.
    let source = SourceFile::new(
        "input.kgr",
        concat!(
            "#[meta(api:: /* gap */ tag)] static val f: fn(i32) -> i32 = /* omit */ |x| x >> 1;",
            "static val n: Outer<Inner<i32>> = make();",
            "static val label: String = \"value={n:?}\";",
        ),
    );
    let cancel = CancellationToken::default();
    let (bytes, length) = encode(&source, &cancel).unwrap();
    assert!(!bytes.windows(4).any(|part| part == b"omit"));
    let rendered = decode(&bytes, &cancel).unwrap();
    assert_eq!(length, rendered.len());
    assert_eq!(
        rendered,
        concat!(
            "# [ meta ( api:: /* gap */ tag ) ] static val f : fn ( i32 ) -> i32 = | x | x >> 1 ; ",
            "static val n : Outer < Inner < i32 > > = make ( ) ; ",
            "static val label : String = \"value={n:?}\" ;",
        )
    );
}

#[test]
fn import_rejects_forged_structure_even_when_the_virtual_text_parses() {
    let cancel = CancellationToken::default();
    let (mut bytes, _) = encode(&SourceFile::new("empty.kgr", ""), &cancel).unwrap();
    let reject = |input: &[u8], reason: &str| {
        let Err(EmbeddingError::Source { message }) = decode(input, &cancel) else {
            panic!("expected a syntax record error");
        };
        assert_eq!(message, format!("invalid library syntax: {reason}"));
    };
    // Both kinds render the same empty text. Only a physical root is canonical.
    bytes[..2].copy_from_slice(&(SyntaxKind::ModuleBlock as u16).to_le_bytes());
    reject(&bytes, "noncanonical syntax tree");
    bytes[2..].copy_from_slice(&u32::MAX.to_le_bytes());
    reject(&bytes, "too many elements");
    bytes[2..].copy_from_slice(&1u32.to_le_bytes());
    reject(&bytes, "truncated record");
    let deep = bytes.repeat(ParseLimits::default().max_tree_depth + 1);
    reject(&deep, "invalid node kind or depth");
    cancel.cancel();
    assert!(matches!(
        decode(&deep, &cancel),
        Err(EmbeddingError::Cancelled)
    ));
}
