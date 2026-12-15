use crate::{ast::views::ItemView, tests::common};
use kagari_source::diagnostic::DiagnosticKind;

#[test]
fn recovery_reports_the_unfinished_construct_at_the_next_token() {
    for (text, token, kind) in [
        ("trait A }", "}", DiagnosticKind::ExpectedTraitBodyStart),
        ("impl A }", "}", DiagnosticKind::ExpectedImplBodyStart),
        ("struct A }", "}", DiagnosticKind::ExpectedStructBodyStart),
        ("enum A }", "}", DiagnosticKind::ExpectedEnumBodyStart),
        (
            "fn f() { if true {} else }",
            "}",
            DiagnosticKind::ExpectedElseBranch,
        ),
        (
            "fn f() { match true _ => 0 } }",
            "_",
            DiagnosticKind::ExpectedMatchBodyStart,
        ),
        (
            "fn f() { match true { _ 0 } }",
            "0",
            DiagnosticKind::ExpectedMatchArmArrow,
        ),
    ] {
        let parsed = common::parse(text);
        let [error] = &parsed.diagnostics()[..] else {
            panic!("{text}: {:?}", parsed.diagnostics());
        };
        assert_eq!(error.kind, kind, "{text}");
        let span = error.span.unwrap();
        assert_eq!(span.start, text.rfind(token).unwrap(), "{text}");
        assert_eq!(&text[span.start..span.end], token, "{text}");
        assert_eq!(parsed.module().text(), text);
    }
}

#[test]
fn keeps_partial_syntax_tree_when_parse_has_errors() {
    let context = "tests/fixtures/parser/keeps_partial_syntax_tree_when_parse_has_errors.kgr (logical source: test.kg)";
    let parse = common::parse(include_str!(
        "../../../tests/fixtures/parser/keeps_partial_syntax_tree_when_parse_has_errors.kgr"
    ));

    let module = parse.module();

    let Some(ItemView::FnDef(function)) = module.items().next() else {
        panic!("{context}: expected a function item");
    };

    assert_eq!(function.name_text().as_deref(), Some("add"), "{context}");

    assert_eq!(
        function
            .return_type()
            .and_then(common::type_name)
            .as_deref(),
        Some("int"),
        "{context}"
    );

    assert!(function.body().is_some(), "{context}");

    assert_eq!(module.items().count(), 1, "{context}");

    assert_eq!(parse.diagnostics().len(), 1, "{context}");
}
