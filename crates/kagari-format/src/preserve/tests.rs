use super::{OptionalCommas, same_structure, verify};
use crate::{FormatError, tests::spelling};
use kagari_base::cancellation::CancellationToken;
use kagari_source::source::SourceFile;
use kagari_syntax::{
    ast::visit::NodeRef,
    parser::{Parse, parse},
};

fn parse_text(text: &str) -> Parse {
    parse(
        &SourceFile::new("preservation.kgr", text),
        Default::default(),
        &Default::default(),
    )
    .unwrap()
}

#[test]
fn verification_refuses_a_lost_suffix_or_a_different_comment_attachment() {
    let cancel = CancellationToken::default();
    let text = "fn f() { 1; // note\n 2; }";
    let input = parse_text(text);
    assert!(input.diagnostics().is_empty());
    let trailing = SourceFile::new(
        "trailing.kgr",
        "fn f() {\r\n    1; // note\r\n    2;\r\n}\r\n",
    );
    let leading = SourceFile::new("leading.kgr", "fn f() {\n    1;\n    // note\n    2;\n}\n");
    let lost = SourceFile::new("lost.kgr", "fn f() {\n    1;\n    2;\n}\n");
    assert_eq!(spelling(text), spelling(leading.text()));
    let moved = parse_text(leading.text());
    assert!(moved.diagnostics().is_empty());
    assert!(
        same_structure(
            NodeRef::ModuleBody(input.module().body()),
            NodeRef::ModuleBody(moved.module().body()),
            &mut OptionalCommas::default(),
            &cancel,
        )
        .unwrap()
    );
    assert!(verify(&input, &trailing, None, &cancel).is_ok());
    for output in [leading, lost] {
        assert!(matches!(
            verify(&input, &output, None, &cancel),
            Err(FormatError::Preservation)
        ));
    }
}

#[test]
fn equal_lexical_tokens_do_not_prove_the_interpreted_operator() {
    let cancel = CancellationToken::default();
    let text = "fn f(x: i32) -> i32 { x >> 2 }";
    let changed = SourceFile::new("split.kgr", "fn f(x: i32) -> i32 { x > > 2 }");
    assert_eq!(spelling(text), spelling(changed.text()));
    let input = parse_text(text);
    assert!(input.diagnostics().is_empty());
    let split = parse_text(changed.text());
    assert!(
        !same_structure(
            NodeRef::ModuleBody(input.module().body()),
            NodeRef::ModuleBody(split.module().body()),
            &mut OptionalCommas::default(),
            &cancel,
        )
        .unwrap()
    );
    assert!(matches!(
        verify(&input, &changed, None, &cancel),
        Err(FormatError::Preservation)
    ));
}

#[test]
fn optional_comma_changes_preserve_the_comments_attached_to_surviving_tokens() {
    let cancel = CancellationToken::default();
    let input = parse_text("fn f() { call(value\n, // note\n); }");
    let same = SourceFile::new("same.kgr", "fn f() { call(value\n // note\n); }");
    let moved = SourceFile::new("moved.kgr", "fn f() { call(value, // note\n); }");
    assert!(input.diagnostics().is_empty());
    assert!(verify(&input, &same, None, &cancel).is_ok());
    assert!(matches!(
        verify(&input, &moved, None, &cancel),
        Err(FormatError::Preservation)
    ));
}

#[test]
fn verification_keeps_unclassified_generic_arguments_and_required_tuple_commas() {
    let cancel = CancellationToken::default();
    for (before, after) in [
        ("fn f() { call::<i32,>() }", "fn f() { call::<i32>() }"),
        ("fn f() { (1,) }", "fn f() { (1) }"),
    ] {
        let input = parse_text(before);
        let output = SourceFile::new("punctuation.kgr", after);
        assert!(input.diagnostics().is_empty());
        assert!(parse_text(after).diagnostics().is_empty());
        assert!(matches!(
            verify(&input, &output, None, &cancel),
            Err(FormatError::Preservation)
        ));
    }
}
