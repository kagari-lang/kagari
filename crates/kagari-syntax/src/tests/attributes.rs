use crate::ast::visit::NodeRef;

use crate::ast::views::ItemView;

use crate::{
    ast::borrow::AstNode,
    kind::SyntaxKind,
    parser::{ParseOptions, parse},
};

use kagari_source::{diagnostic::DiagnosticKind, source::SourceFile};

#[test]
fn test_controls_are_checked_inside_inactive_inline_syntax() {
    for (item, invalid) in [
        ("#[test()] fn f() {}", "#[test()]"),
        ("#[test] #[test] fn f() {}", "#[test]"),
        ("#[test] mod other;", "#[test]"),
        ("#[cfg(test, debug)] mod other;", "#[cfg(test, debug)]"),
        ("#[cfg(when = test)] mod other;", "#[cfg(when = test)]"),
        ("#[cfg(tool::test)] mod other;", "#[cfg(tool::test)]"),
        ("#[cfg(test)] #[cfg(test)] mod other;", "#[cfg(test)]"),
        ("fn f() { #[test] fn local() {} }", "#[test]"),
        ("impl T { #[cfg(test)] fn f() {} }", "#[cfg(test)]"),
    ] {
        let source = SourceFile::new(
            "invalid.kgr",
            format!("#[cfg(test)] mod tests {{ {item} }}"),
        );
        let parsed = parse(&source, ParseOptions::default(), &Default::default()).unwrap();
        let [diagnostic] = parsed.diagnostics().as_slice() else {
            panic!(
                "unexpected diagnostics for {item}: {:?}",
                parsed.diagnostics()
            )
        };
        assert!(
            matches!(
                diagnostic.kind,
                DiagnosticKind::InvalidTestDeclaration { .. }
            ),
            "{item}"
        );
        assert_eq!(
            diagnostic.span.unwrap().start,
            source.text().rfind(invalid).unwrap(),
            "{item}"
        );
    }
}

#[test]
fn outer_attributes_preserve_nested_arguments_trivia_and_item_dispatch() {
    let text = include_str!(
        "../../tests/fixtures/attributes/outer_attributes_nested_arguments_trivia_and_item_dispatch.kgr"
    );
    let source = SourceFile::new("attributes.kgr", text);
    let parsed = parse(&source, ParseOptions::default(), &Default::default())
        .expect("fresh cancellation token");
    assert!(
        parsed.diagnostics().is_empty(),
        "{:?}",
        parsed.diagnostics()
    );
    assert_eq!(parsed.module().text().to_owned(), text);
    let module = parsed.module();
    let attributes = NodeRef::ModuleBody(module.body())
        .descendants()
        .filter_map(|node| match node {
            NodeRef::Attribute(node) => Some(node),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(attributes.len(), 14);
    assert_eq!(
        attributes[0].path().unwrap().text().unwrap(),
        "tool::syntax"
    );
    let arguments = attributes[0]
        .args()
        .unwrap()
        .arguments()
        .collect::<Vec<_>>();
    assert_eq!(arguments.len(), 2);
    let nested = arguments[1].value().unwrap().elements().collect::<Vec<_>>();
    assert_eq!(nested.len(), 2);
    assert_eq!(nested[0].value().unwrap().elements().count(), 2);
    for attribute in attributes {
        assert_eq!(
            NodeRef::from(attribute).first_token().unwrap().kind(),
            SyntaxKind::Hash
        );
        assert_eq!(
            NodeRef::from(attribute).last_token().unwrap().kind(),
            SyntaxKind::RBracket
        );
    }
    assert_eq!(
        parsed.module().items().next().unwrap().documentation(),
        "Tagged module."
    );
}

#[test]
fn invalid_attribute_forms_are_rejected_and_following_functions_survive() {
    for prefix in [
        "@meta",
        "@meta(name = 1)",
        "#meta",
        "#![meta]",
        "#[meta",
        "#[meta(1)] ]",
        "#[meta(1]",
        "#[meta(tags = [1, 2)]",
        "#[meta = [Eq]",
        "#[derive = [host]",
        "#[]",
    ] {
        let source = SourceFile::new(
            "invalid-attribute.kgr",
            format!("{prefix}\nfn healthy() -> i32 {{ 42 }}\n#[meta] native struct N;"),
        );
        let parsed = parse(&source, ParseOptions::default(), &Default::default())
            .expect("fresh cancellation token");
        assert!(!parsed.diagnostics().is_empty(), "{prefix}");
        assert_eq!(parsed.module().text().to_owned(), source.text());
        assert!(parsed.module().items().any(|item| matches!(item, ItemView::FnDef(function) if function.name_text().as_deref() == Some("healthy"))), "{prefix}");
        assert!(
            matches!(
                parsed.module().items().last(),
                Some(ItemView::NativeTypeDef(_))
            ),
            "{prefix}"
        );
    }
    for text in [
        "#[meta = [Eq]\nhost struct H;",
        "#[meta = Eq,\nnative struct N;",
    ] {
        let source = SourceFile::new("modifier.kgr", text);
        let parsed = parse(&source, ParseOptions::default(), &Default::default()).unwrap();
        assert!(!parsed.diagnostics().is_empty());
        assert!(
            matches!(
                parsed.module().items().last(),
                Some(ItemView::NativeTypeDef(_))
            ),
            "{text}"
        );
    }
    for tail in [
        "#[meta = [1 @]]",
        "#[derive = [Eq]",
        "#[meta = sample::]",
        "#[tool::]",
    ] {
        let source = SourceFile::new(
            "separator.kgr",
            format!("{}{tail} fn healthy() {{}}", "#[meta]".repeat(64)),
        );
        let parsed = parse(&source, ParseOptions::default(), &Default::default()).unwrap();
        assert_eq!(parsed.diagnostics().len(), 1);
        assert!(matches!(
            parsed.module().items().next(),
            Some(ItemView::FnDef(_))
        ));
    }
    for prefix in ["@intrinsic(ArrayLen)", "#![intrinsic(ArrayLen)]"] {
        let source = SourceFile::new(
            "invalid-sdk.kgr",
            format!("{prefix}\npub native fn len<T>(value: [T]) -> u64;"),
        );
        let parsed = parse(&source, ParseOptions::default(), &Default::default()).unwrap();
        assert!(!parsed.diagnostics().is_empty(), "{prefix}");
    }
}
