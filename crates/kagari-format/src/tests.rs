use crate::{FormatError, Newline, Options, RangeEdit, format, format_on_type, format_range};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_source::{diagnostic::DiagnosticKind, source::SourceFile};
use kagari_syntax::{
    ast::visit::{ElementRef, NodeRef},
    kind::SyntaxKind,
    lexer::lex,
    parser::{ParseLimits, parse},
    token::TokenKind,
};
use rstest::rstest;
use std::{
    fs,
    path::{Path, PathBuf},
};

fn formatted(text: &str, width: usize) -> String {
    format(
        &SourceFile::new("test.kgr", text),
        Options {
            max_width: width,
            ..Default::default()
        },
        &Default::default(),
    )
    .unwrap()
}

#[test]
fn grouped_tail_breaks_after_a_bare_block() {
    let output = formatted("fn f(){if ok{return true;}(a & b)!=0}", 100);
    assert!(output.contains("}\n    (a & b) != 0"), "{output}");
    assert_eq!(formatted(&output, 100), output);
}

#[test]
fn canonical_commas_follow_each_list_role() {
    let source = include_str!("../tests/fixtures/layout/grammar-commas.input.kgr");
    let wide = formatted(source, 100);
    let narrow = formatted(source, 34);
    assert!(
        wide.contains("emit(first_argument, middle_argument, final_argument);"),
        "{wide}"
    );
    assert!(
        narrow.contains("        final_argument,\n    );"),
        "{narrow}"
    );
    assert!(
        narrow.contains("        final_argument, // retain this suffix\n"),
        "{narrow}"
    );
    for (output, width) in [(&wide, 100), (&narrow, 34)] {
        for witness in ["(i32,)", "(value,)", "(pair);", "[1; 3]"] {
            assert!(output.contains(witness), "missing {witness:?}: {output}");
        }
        let (_, update) = output.split_once("val update").unwrap();
        let (_, after_base) = update.split_once("..base").unwrap();
        assert!(after_base.trim_start().starts_with('}'), "{output}");
        assert_eq!(formatted(output, width), *output);
    }
    assert!(
        wide.starts_with("#[derive(Debug)]\npub value /*tag*/ struct Point {\n    pub val x: i32,"),
        "{wide}"
    );
    assert!(wide.contains("val pair = (1, 2);"), "{wide}");
    assert!(
        wide.contains("Vec::[first_argument, middle_argument, final_argument];"),
        "{wide}"
    );
    assert!(
        wide.contains("Map<K, Vec<V>>::[first_argument: Vec::[x; 3], last: Vec::[]];"),
        "{wide}"
    );
    assert!(narrow.contains("final_argument,\n        ];"), "{narrow}");
    assert!(narrow.contains("last: Vec::[],\n        ];"), "{narrow}");
    assert!(wide.contains("Point { .. } = base"), "{wide}");
}

#[test]
fn typed_layout_groups_items_and_keeps_hugged_and_broken_calls_distinct() {
    let source = include_str!("../tests/fixtures/layout/typed-continuations.input.kgr");
    let wide = formatted(source, 100);
    assert!(
        wide.contains(
            "use core::cmp::Eq;\nuse core::cmp::Ord;\n\nconst FIRST: i32 = 1;\nconst LAST: i32 = 8;"
        ),
        "{wide}"
    );
    assert!(wide.contains("fn pair() -> (i32, i32)"), "{wide}");
    assert!(
        wide.contains("}\n\n// Explains the callable below.\nfn apply"),
        "{wide}"
    );
    assert!(wide.contains("callback: fn(i32) -> () = accept;\n\n    source.for_each(|item| {\n        consume(item);\n    });"), "{wide}");
    let narrow = formatted(source, 38);
    assert!(narrow.contains("receiver\n        .start()"), "{narrow}");
    assert!(narrow.contains("\n        .finish();"), "{narrow}");
    assert!(narrow.contains("+\n"), "{narrow}");
    assert_eq!(formatted(&wide, 100), wide);
    assert_eq!(formatted(&narrow, 38), narrow);
}

#[rstest]
#[case::native_declarations(
    "native-declarations",
    include_str!("../tests/fixtures/layout/native-declarations.input.kgr"),
    include_str!("../tests/fixtures/layout/native-declarations.expected.kgr"),
    100,
    true,
    Some(30)
)]
#[case::type_aliases(
    "type-aliases",
    include_str!("../tests/fixtures/layout/type-aliases.input.kgr"),
    include_str!("../tests/fixtures/layout/type-aliases.expected.kgr"),
    100,
    true,
    Some(30)
)]
#[case::module_where_clause(
    "type-alias-module-where-clause",
    include_str!("../tests/fixtures/layout/type-alias-module-where-clause.input.kgr"),
    include_str!("../tests/fixtures/layout/type-alias-module-where-clause.expected.kgr"),
    100,
    true,
    Some(30)
)]
#[case::commented_callback(
    "type-alias-commented-callback",
    include_str!("../tests/fixtures/layout/type-alias-commented-callback.input.kgr"),
    include_str!("../tests/fixtures/layout/type-alias-commented-callback.expected.kgr"),
    100,
    true,
    Some(30)
)]
#[case::trailing_where_clause(
    "type-alias-trailing-where-clause",
    include_str!("../tests/fixtures/layout/type-alias-trailing-where-clause.input.kgr"),
    include_str!("../tests/fixtures/layout/type-alias-trailing-where-clause.expected.kgr"),
    100,
    true,
    Some(30)
)]
#[case::function_bindings(
    "function-bindings",
    include_str!("../tests/fixtures/layout/function-bindings.input.kgr"),
    include_str!("../tests/fixtures/layout/function-bindings.expected.kgr"),
    100,
    true,
    None
)]
#[case::async_blocks_comments_postfix(
    "async-blocks-comments-postfix",
    include_str!("../tests/fixtures/layout/async-blocks-comments-postfix.input.kgr"),
    include_str!("../tests/fixtures/layout/async-blocks-comments-postfix.expected.kgr"),
    100,
    true,
    None
)]
#[case::narrow_call(
    "narrow-call",
    include_str!("../tests/fixtures/layout/narrow-call.input.kgr"),
    include_str!("../tests/fixtures/layout/narrow-call.expected.kgr"),
    25,
    false,
    None
)]
#[case::static_attributes_and_bindings("static-attributes-and-bindings", include_str!("../tests/fixtures/layout/static-attributes-and-bindings.input.kgr"), include_str!("../tests/fixtures/layout/static-attributes-and-bindings.expected.kgr"), 100, true, Some(30))]
#[case::static_inline_module_and_block("static-inline-module-and-block", include_str!("../tests/fixtures/layout/static-inline-module-and-block.input.kgr"), include_str!("../tests/fixtures/layout/static-inline-module-and-block.expected.kgr"), 100, true, Some(30))]
#[case::static_binding_comment("static-binding-comment", include_str!("../tests/fixtures/layout/static-binding-comment.input.kgr"), include_str!("../tests/fixtures/layout/static-binding-comment.expected.kgr"), 100, true, Some(30))]
#[case::attributed_generic_struct("attributed-generic-struct", include_str!("../tests/fixtures/layout/attributed-generic-struct.input.kgr"), include_str!("../tests/fixtures/layout/attributed-generic-struct.expected.kgr"), 100, true, None)]
#[case::unit_structs("unit-structs", include_str!("../tests/fixtures/layout/unit-structs.input.kgr"), include_str!("../tests/fixtures/layout/unit-structs.expected.kgr"), 100, true, Some(32))]
#[case::enum_variants("enum-variants", include_str!("../tests/fixtures/layout/enum-variants.input.kgr"), include_str!("../tests/fixtures/layout/enum-variants.expected.kgr"), 100, true, None)]
#[case::documented_siblings(
    "documented-siblings",
    include_str!("../tests/fixtures/layout/documented-siblings.input.kgr"),
    include_str!("../tests/fixtures/layout/documented-siblings.expected.kgr"),
    100,
    true,
    Some(30)
)]
#[case::trait_associated_items("trait-associated-items", include_str!("../tests/fixtures/layout/trait-associated-items.input.kgr"), include_str!("../tests/fixtures/layout/trait-associated-items.expected.kgr"), 100, true, None)]
#[case::grouped_use_alias("grouped-use-alias", include_str!("../tests/fixtures/layout/grouped-use-alias.input.kgr"), include_str!("../tests/fixtures/layout/grouped-use-alias.expected.kgr"), 100, true, Some(32))]
#[case::match_enum_pattern("match-enum-pattern", include_str!("../tests/fixtures/layout/match-enum-pattern.input.kgr"), include_str!("../tests/fixtures/layout/match-enum-pattern.expected.kgr"), 100, true, None)]
#[case::match_struct_rest_pattern("match-struct-rest-pattern", include_str!("../tests/fixtures/layout/match-struct-rest-pattern.input.kgr"), include_str!("../tests/fixtures/layout/match-struct-rest-pattern.expected.kgr"), 100, true, None)]
#[case::tuple_binding_pattern("tuple-binding-pattern", include_str!("../tests/fixtures/layout/tuple-binding-pattern.input.kgr"), include_str!("../tests/fixtures/layout/tuple-binding-pattern.expected.kgr"), 100, true, None)]
#[case::callable_array_tuple_types("callable-array-tuple-types", include_str!("../tests/fixtures/layout/callable-array-tuple-types.input.kgr"), include_str!("../tests/fixtures/layout/callable-array-tuple-types.expected.kgr"), 100, true, None)]
fn layout_fixtures(
    #[case] fixture: &str,
    #[case] input: &str,
    #[case] expected: &str,
    #[case] width: usize,
    #[case] check_idempotence: bool,
    #[case] narrow_width: Option<usize>,
) {
    assert_eq!(
        formatted(input, width),
        expected,
        "fixture=tests/fixtures/layout/{fixture}; width={width}"
    );
    if check_idempotence {
        assert_eq!(
            formatted(expected, width),
            expected,
            "fixture=tests/fixtures/layout/{fixture}; width={width}; idempotence"
        );
    }
    if let Some(width) = narrow_width {
        let narrow = formatted(input, width);
        assert_eq!(
            formatted(&narrow, width),
            narrow,
            "fixture=tests/fixtures/layout/{fixture}; width={width}; narrow idempotence"
        );
    }
}

#[test]
fn unit_struct_range_formats_only_the_selected_declaration() {
    let text = include_str!("../tests/fixtures/layout/unit-structs.input.kgr");
    let expected = include_str!("../tests/fixtures/layout/unit-structs.expected.kgr");
    let cancel = CancellationToken::default();
    let select = |text: &str| {
        let start = text.find("where").unwrap();
        let end = text.rfind(';').unwrap() + 1;
        format_range(
            &SourceFile::new("range.kgr", text),
            Span::new(start, end),
            Options::default(),
            &cancel,
        )
        .unwrap()
    };
    let edit = select(text).expect("unit struct range edit");
    let start = text.find("#[tag]").unwrap();
    let end = text.find(" // keep").unwrap();
    assert_eq!(edit.range, Span::new(start, end));
    assert_eq!(
        edit.replacement,
        &expected[expected.find("#[tag]").unwrap()..expected.find(" // keep").unwrap()]
    );
    let mut updated = text.to_owned();
    updated.replace_range(start..end, &edit.replacement);
    assert_eq!(select(&updated), None);
}

#[rstest]
#[case::smallest_statement("1;", "val first = 1;")]
#[case::sibling_sequence("2;", "val first = 1; // note\n        val second = 2;")]
fn range_preserves_siblings_grammar_and_trailing_comments(
    #[case] end_token: &str,
    #[case] replacement: &str,
) {
    let text = include_str!("../tests/fixtures/layout/range-siblings.input.kgr");
    let source = SourceFile::new("range.kgr", text);
    let first = text.find("val first").unwrap();
    let end = text.find(end_token).unwrap() + end_token.len();
    let edit = format_range(
        &source,
        Span::new(text.find("1;").unwrap(), end),
        Options::default(),
        &Default::default(),
    )
    .unwrap();
    assert_eq!(
        edit,
        Some(RangeEdit {
            range: Span::new(first, end),
            replacement: replacement.into(),
        })
    );
    let RangeEdit { range, replacement } = edit.unwrap();
    let mut updated = text.to_owned();
    updated.replace_range(range.start..range.end, &replacement);
    assert_eq!(&updated[..first], &text[..first]);
    assert_eq!(&updated[first + replacement.len()..], &text[end..]);
    assert!(updated.contains("val first = 1; // note\n"));

    let updated = SourceFile::new("range.kgr", &updated);
    let cancel = CancellationToken::default();
    let original_parse = parse(&source, Default::default(), &cancel).unwrap();
    let updated_parse = parse(&updated, Default::default(), &cancel).unwrap();
    assert!(updated_parse.diagnostics().is_empty());
    assert_eq!(
        grammar(NodeRef::ModuleBody(original_parse.module().body())),
        grammar(NodeRef::ModuleBody(updated_parse.module().body()))
    );
    assert_eq!(spelling(source.text()), spelling(updated.text()));
}

#[test]
fn on_type_uses_the_exact_range_unit_and_preservation_contract() {
    let text = include_str!("../tests/fixtures/layout/range-siblings.input.kgr");
    let source = SourceFile::new("range.kgr", text);
    let cancel = CancellationToken::default();
    for marker in ["1;", "use_it( first );", "2; // retained\n    }"] {
        let caret = text.find(marker).unwrap() + marker.len();
        let explicit = format_range(
            &source,
            Span::new(caret - 1, caret),
            Options::default(),
            &cancel,
        )
        .unwrap();
        let typed = format_on_type(&source, caret, Options::default(), &cancel).unwrap();
        if marker.ends_with(';') {
            assert!(explicit.is_some());
            assert_eq!(typed, explicit);
            assert_eq!(typed.unwrap().range.end, caret);
        } else {
            // The block contains attached line comments, unlike the statement.
            assert!(typed.is_none());
        }
    }
    cancel.cancel();
    assert!(matches!(
        format_on_type(
            &source,
            text.find(';').unwrap() + 1,
            Options::default(),
            &cancel
        ),
        Err(FormatError::Cancelled)
    ));
}

#[test]
fn on_type_never_expands_from_literals_comments_inner_tokens_or_recovery() {
    let template = include_str!("../tests/fixtures/layout/range-siblings.input.kgr");
    for (statement, marker) in [
        ("val x=\"text;\";", "text;"),
        ("val x=r#\"first\n}\"#;", "first\n}"),
        ("val x=\"{outside}\";", "outside}"),
        ("val x=';';", "';"),
        ("val x=b\"text;\";", "text;"),
        ("val x=1; // comment;", "comment;"),
        ("val x=/* inner } */1;", "inner }"),
        ("val x=/* inner */1;", "*/1;"),
        ("val x=\"{outside}\";", "}\";"),
        ("val x=[1; 3];", "[1;"),
        ("val x=if true {1} else {2};", "{1}"),
        ("val x=;", "x=;"),
    ] {
        let text = template.replace("val outside=0;", statement);
        let caret = text.find(marker).unwrap() + marker.len();
        let source = SourceFile::new("unsafe.kgr", text);
        assert_eq!(
            format_on_type(&source, caret, Options::default(), &Default::default()).unwrap(),
            None,
            "{statement}"
        );
    }
    let malformed = SourceFile::new("recovery.kgr", format!("{template}\nfn broken("));
    let caret = template.find(';').unwrap() + 1;
    assert!(
        format_range(
            &malformed,
            Span::new(caret - 1, caret),
            Options::default(),
            &Default::default()
        )
        .unwrap()
        .is_some()
    );
    assert_eq!(
        format_on_type(&malformed, caret, Options::default(), &Default::default()).unwrap(),
        None
    );
}

#[test]
fn on_type_limits_brace_input_and_output_but_not_explicit_ranges() {
    for body in [
        "val x=1;\n".repeat(10),
        "val x=1;".repeat(10),
        " ".repeat(1024),
    ] {
        let text = format!("fn large(){{{body}}}");
        let end = text.len();
        let source = SourceFile::new("large.kgr", text);
        let cancel = CancellationToken::default();
        let explicit = format_range(
            &source,
            Span::new(end - 1, end),
            Options::default(),
            &cancel,
        )
        .unwrap();
        assert!(explicit.is_some());
        assert_eq!(
            format_on_type(&source, end, Options::default(), &cancel).unwrap(),
            None
        );
    }
}

#[test]
fn on_type_counts_only_emitted_prefix_bytes_and_accepts_exact_limits() {
    let cancel = CancellationToken::default();
    let options = Options {
        max_width: 1000,
        newline: Newline::Crlf,
        ..Options::default()
    };
    // Six statements copy the prefix seven times, including the closing brace.
    for (statements, indent, name, expected_bytes, accepted) in [
        (6, 130, "boundary", 1024, true),
        (6, 130, "boundaryx", 1025, false),
        (7, 0, "boundary", 130, false),
    ] {
        let prefix = " ".repeat(indent);
        let body = "val x=1;".repeat(statements);
        let text = format!("{prefix}fn {name}(){{{body}}}");
        let end = text.len();
        let source = SourceFile::new("prefix.kgr", text);
        let explicit = format_range(&source, Span::new(end - 1, end), options, &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(explicit.range, Span::new(prefix.len(), end));
        assert_eq!(explicit.replacement.lines().count(), statements + 2);
        assert_eq!(explicit.replacement.len(), expected_bytes);
        let typed = format_on_type(&source, end, options, &cancel).unwrap();
        assert_eq!(typed, accepted.then_some(explicit));
    }
}

fn grammar(root: NodeRef<'_>) -> Vec<(bool, SyntaxKind, &str)> {
    fn visit<'a>(node: NodeRef<'a>, output: &mut Vec<(bool, SyntaxKind, &'a str)>) {
        output.push((true, node.kind(), ""));
        for element in node.elements() {
            match element {
                ElementRef::Node(child) => visit(child, output),
                ElementRef::Token(token) if token.kind() != SyntaxKind::Whitespace => {
                    output.push((true, token.kind(), token.text()));
                }
                ElementRef::Operator(operator) => {
                    output.push((true, operator.kind(), operator.text()));
                }
                ElementRef::Missing { .. } => panic!("expected a complete parse"),
                _ => {}
            }
        }
        output.push((false, node.kind(), ""));
    }
    let mut output = Vec::new();
    visit(root, &mut output);
    output
}

pub(crate) fn spelling(text: &str) -> Vec<(TokenKind, &str)> {
    lex(text)
        .into_iter()
        .filter(|token| token.kind != TokenKind::Whitespace)
        .map(|token| (token.kind, &text[token.span.start..token.span.end]))
        .collect()
}

#[test]
fn range_preserves_revision_coordinates_and_comments_before_a_recovered_sibling() {
    let text = "const UNTOUCHED:i32=0;\r\n/// Item docs.\r\nfn run(){val label=\"🙂\";} // keep\r\nfn broken(";
    let source = SourceFile::new("recoverable.kgr", text);
    let cancel = CancellationToken::default();
    let options = Options::default();
    let selected = text.find("label").unwrap();
    let edit = format_range(&source, Span::new(selected, selected), options, &cancel)
        .unwrap()
        .expect("complete item before independent recovery");
    let start = text.find("///").unwrap();
    let end = text.find("\r\nfn broken").unwrap();
    assert_eq!(edit.range, Span::new(start, end));
    assert_eq!(
        edit.replacement,
        "/// Item docs.\r\nfn run() {\r\n    val label = \"🙂\";\r\n} // keep"
    );
    let mut output = text.to_owned();
    output.replace_range(start..end, &edit.replacement);
    let output_end = start + edit.replacement.len();
    assert_eq!(&output[..start], &text[..start]);
    assert_eq!(&output[output_end..], &text[end..]);

    let updated = SourceFile::new("updated.kgr", output);
    let before = parse(&source, Default::default(), &cancel).unwrap();
    let after = parse(&updated, Default::default(), &cancel).unwrap();
    assert!(!before.diagnostics().is_empty());
    assert_eq!(before.diagnostics().len(), after.diagnostics().len());
    for (prior, next) in before.diagnostics().iter().zip(after.diagnostics()) {
        assert_eq!(prior.kind, next.kind);
        let old = prior.span.unwrap();
        let new = next.span.unwrap();
        assert_eq!(
            (old.start - end, old.end - end),
            (new.start - output_end, new.end - output_end)
        );
    }
    let second = updated.text().find("label").unwrap();
    assert_eq!(
        format_range(&updated, Span::new(second, second), options, &cancel).unwrap(),
        None
    );
    assert!(matches!(
        format(&source, options, &cancel),
        Err(FormatError::Diagnostics(_))
    ));
    let crlf = text.find("\r\n").unwrap() + 1;
    assert!(matches!(
        format_range(&source, Span::new(crlf, crlf), options, &cancel),
        Err(FormatError::InvalidRange)
    ));
}

#[test]
fn recovered_range_refuses_an_earlier_error_crossing_a_sibling_or_a_missing_seam() {
    let cancel = CancellationToken::default();
    let options = Options::default();
    for (text, anchor, crosses_sibling) in [
        ("@\nfn ok(){1}\nfn broken(", "fn ok", false),
        ("fn ok(){1}\nfn broken(", "fn ok", true),
        ("const VALUE: i32 = 1\nfn broken(", "const VALUE", false),
    ] {
        let source = SourceFile::new("refused.kgr", text);
        let start = text.find(anchor).unwrap();
        let end = if crosses_sibling { text.len() } else { start };
        let Err(FormatError::Diagnostics(original)) = format(&source, options, &cancel) else {
            panic!("expected input diagnostics for {text}");
        };
        assert!(matches!(
            format_range(&source, Span::new(start, end), options, &cancel),
            Err(FormatError::Diagnostics(records)) if records == original
        ));
    }
}

#[test]
fn recovered_range_refuses_parser_limit_exhaustion() {
    let cancel = CancellationToken::default();
    let depth = ParseLimits::default().max_nesting + 1;
    let text = format!(
        "fn ok(){{1}}\nfn limit(){{{}1{}}}",
        "(".repeat(depth),
        ")".repeat(depth)
    );
    let source = SourceFile::new("parser-limit.kgr", text);
    let parsed = parse(&source, Default::default(), &cancel).unwrap();
    assert!(parsed.diagnostics().iter().any(|diagnostic| {
        matches!(diagnostic.kind, DiagnosticKind::CompileLimitExceeded { .. })
    }));
    assert!(matches!(
        format_range(&source, Span::new(0, 0), Options::default(), &cancel),
        Err(FormatError::Diagnostics(_))
    ));
}

#[rstest]
#[case::crate_visible_static_trailing_comment(
    "#[tag] pub(crate) static val cache: Vec<i32> = make(); // retained\n"
)]
#[case::parent_visible_static_in_module("mod state { pub(super) static var count: i32 = 0; }")]
#[case::local_static("fn f(){static var count:i32=0;count+=1;}")]
fn static_visibility_is_idempotent(#[case] input: &str) {
    let once = formatted(input, 40);
    assert_eq!(formatted(&once, 40), once);
}

#[rstest]
#[case::missing_type("static val count = 0;")]
#[case::missing_initializer("static var count: i32;")]
#[case::public_local_static("fn f() { pub static val count: i32 = 0; }")]
#[case::impl_static("impl S { static var count: i32 = 0; }")]
fn static_invalid_declarations_are_not_formatted(#[case] input: &str) {
    assert!(
        matches!(
            format(
                &SourceFile::new("bad", input),
                Options::default(),
                &Default::default()
            ),
            Err(FormatError::Diagnostics(_))
        ),
        "{input}"
    );
}

#[rstest]
#[case::nested_async_blocks("fn f(){async{async{42}}}")]
#[case::commented_body_await_postfix("async fn f(){async // body\n{request().await?}.await;}")]
#[case::pending_in_interpolation(
    "fn f(){val pending=async{42};val text=\"before {pending} after\";}"
)]
fn async_blocks_preserve_layout_comments_and_postfix(#[case] input: &str) {
    let once = formatted(input, 30);
    assert_eq!(formatted(&once, 30), once, "input={input:?}; width=30");
}

#[test]
fn char_literals_preserve_spelling_and_structure() {
    check_fixture("char-literals.kgr");
    let input = r#"fn f(){val c:char='🙂';val close='}';val open='\u{7B_}';val s="{close} {open}";match c{'a'..='z'=>'\x7F',_=>'\''}}"#;
    for eol in ["\n", "\r\n"] {
        let source = format!("{input}{eol}");
        let once = formatted(&source, 30);
        for literal in [
            "'🙂'",
            "'}'",
            r"'\u{7B_}'",
            "'a'",
            "'z'",
            r"'\x7F'",
            r"'\''",
        ] {
            assert!(once.contains(literal), "{once}");
        }
        assert!(once.ends_with(eol));
        assert_eq!(formatted(&once, 30), once);
    }
}

#[rstest]
#[case::surrogate(r"'\u{D800}'")]
fn char_literals_with_invalid_decoded_values_are_not_formatted(#[case] literal: &str) {
    let text = format!("fn f() {{ val c = {literal}; }}");
    assert!(
        matches!(
            format(
                &SourceFile::new("bad.kgr", text),
                Options::default(),
                &Default::default()
            ),
            Err(FormatError::Diagnostics(_))
        ),
        "{literal:?}"
    );
}

#[test]
fn text_literals_preserve_multiline_bytes_and_hole_boundaries() {
    check_fixture("byte-literals.kgr");
    for eol in ["\n", "\r\n"] {
        for literal in [
            "\"\n  first\n\"",
            "\"\n{name}\n  {name:?}\n\"",
            "\"first\\\n  \t\n second\"",
            "r\"\n  {name} \\n\n\"",
            "r##\"\n  quote \"# {name}\n\"##",
            r#""\x00\x7F\u{1_F642_} \u{7B} {{}} {name}""#,
            "b\"\n  first {name:?}\n\"",
            "b\"first\\\n  \t\n second\"",
            "br\"\n  {name} \\n\n\"",
            "br##\"\n  quote \"# {name}\n\"##",
            r#"b"\x00\x7F\x80\xFF {} {{}} {name:?}""#,
            "b\"\"",
            "b'A'",
            r"b'\xFF'",
            r"b'\''",
        ] {
            let literal = literal.replace('\n', eol);
            let input = format!("fn f(name:String){{consume({literal});}}{eol}");
            let opposite_newline = if eol == "\n" {
                Newline::Crlf
            } else {
                Newline::Lf
            };
            for newline in [Newline::Preserve, opposite_newline] {
                let options = Options {
                    max_width: 20,
                    newline,
                    ..Default::default()
                };
                let once = format(
                    &SourceFile::new("text.kgr", &input),
                    options,
                    &Default::default(),
                )
                .unwrap();
                assert!(once.contains(&literal), "literal changed: {once:?}");
                let twice = format(
                    &SourceFile::new("text.kgr", &once),
                    options,
                    &Default::default(),
                )
                .unwrap();
                assert_eq!(twice, once);
            }
        }
    }
    for hashes in [0, 1, 255] {
        let delimiter = "#".repeat(hashes);
        for prefix in ["r", "br"] {
            let literal = format!("{prefix}{delimiter}\"raw {{name}} \\n\"{delimiter}");
            let once = formatted(&format!("fn f(){{{literal}}}"), 20);
            assert!(once.contains(&literal));
            assert_eq!(formatted(&once, 20), once);
        }
    }
}

#[rstest]
#[case::hole_expression(r#""{name + 1}""#)]
#[case::bytes_bad_hex(r#"b"\xFG""#)]
#[case::raw_bytes_unclosed_hash("br#\"unclosed\"")]
fn malformed_text_literals_are_not_formatted(#[case] literal: &str) {
    let input = format!("fn f(){{{literal}}}");
    assert!(
        matches!(
            format(
                &SourceFile::new("bad.kgr", input),
                Options::default(),
                &Default::default()
            ),
            Err(FormatError::Diagnostics(_))
        ),
        "{literal}"
    );
}

#[rstest]
#[case::shift_adjacency("fn f(x:i32)->i32{x>>2<<1}")]
#[case::struct_update_block_comment(
    "fn f(){val copy=Point{x:1,/* base */..make()};val all=Point{..base};}"
)]
#[case::struct_update_line_comment("fn f(){val x=Point{x:1,.. // base\nmake()};}")]
#[case::nested_generic_closers("fn f(x:Outer<Inner<i32>>){val y=x;}")]
#[case::unicode_interpolation_escaped_braces(
    "fn f(){val sum=1+2;val s=\"π {sum} literal {{brace}}\";}"
)]
#[case::operator_line_comment("fn f(){val sum=1 // comment\n + 2;val s=\"{sum}\";}")]
#[case::nested_dangling_and_trailing_comments(
    "// heading\nfn f(){/* dangling /* nested */ */}// trailing  "
)]
#[case::binding_trailing_comment("fn f(){val x=1;// trailing\nconsume(x);}")]
#[case::binding_surrounding_comments("fn f(){/* before */ val x=1; /* after */}")]
#[case::generic_local_function_value(
    "fn f(){fn id<T>(x:T)->T{x}val callback=id::<i32>;callback(42);}"
)]
#[case::local_function_body_and_tail_comments(
    "fn outer()->i32{val result=inner(41);/* helper */ fn inner(value:i32)->i32{// body\nvalue+1}/* tail */result}"
)]
#[case::local_function_attribute_and_async_closure(
    "fn outer(){#[allow(unused_parameter)] async fn inner(value:i32)->i32{value}val closure=async || 42;}"
)]
#[case::whitespace_only("  \n\t")]
#[case::semantic_error_is_formattable("fn f()->i32{true}")]
fn adjacency_interpolation_comments_and_boundaries_are_idempotent(#[case] text: &str) {
    let once = formatted(text, 40);
    assert_eq!(formatted(&once, 40), once, "{text}");
}

#[test]
fn preserves_crlf_and_canonical_empty_output() {
    for (input, expected) in [("fn f(){}\r\n", "fn f() {}\r\n"), ("", "\n")] {
        let once = formatted(input, 100);
        assert_eq!(once, expected);
        assert_eq!(formatted(&once, 100), once);
    }
}

#[test]
fn rejects_malformed_source() {
    assert!(matches!(
        format(
            &SourceFile::new("bad", "fn broken("),
            Options::default(),
            &Default::default()
        ),
        Err(FormatError::Diagnostics(_))
    ));
}

#[test]
fn pre_cancelled_formatting_returns_no_output() {
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert!(matches!(
        format(
            &SourceFile::new("cancelled", ""),
            Options::default(),
            &cancel
        ),
        Err(FormatError::Cancelled)
    ));
}

fn check_fixture(name: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/syntax")
        .join(name);
    let text = fs::read_to_string(&path).unwrap();
    let source = SourceFile::new(path.display().to_string(), text);
    let once = format(&source, Options::default(), &Default::default())
        .unwrap_or_else(|error| panic!("{}: {error:?}", path.display()));
    assert_eq!(formatted(&once, 100), once, "{}", path.display());
}

#[rstest]
#[case::grammar_witnesses("grammar-witnesses.kgr")]
#[case::closures("closures.kgr")]
#[case::binding_patterns("binding-patterns.kgr")]
#[case::struct_update("struct-update.kgr")]
#[case::string_interpolation("string-interpolation.kgr")]
#[case::generic_associated_types("generic-associated-types.kgr")]
#[case::async_declarations("async.kgr")]
#[case::attributes("attributes.kgr")]
#[case::inline_modules("inline-modules.kgr")]
fn representative_grammar_preserves_structure_and_is_idempotent(#[case] name: &str) {
    check_fixture(name);
    if name == "grammar-witnesses.kgr" {
        println!("KAGARI-COVERED grammar syntax/{name}");
    }
}

#[rstest]
#[ignore = "complete grammar fixture matrix runs in CI"]
fn complete_grammar_fixture_inventory(
    #[files("../../examples/syntax/*.kgr")]
    #[base_dir = "../../examples/syntax"]
    path: PathBuf,
) {
    check_fixture(path.file_name().unwrap().to_str().unwrap());
}
