use crate::{
    ast::{
        borrow::AstNode,
        expr::Pattern,
        site::Required,
        views::{ExprView, PatternBoundView},
        visit::NodeRef,
    },
    kind::SyntaxKind,
    tests::common,
};
use kagari_source::diagnostic::DiagnosticKind;

#[test]
fn parses_match_expression_with_simple_patterns() {
    let module = common::parse_ok("fn main() { match color { Red => 1, Green => 2, _ => 3 } }");
    let function = common::first_function(&module);
    let body = function.body().expect("expected function body");

    match body.tail_expr().expect("expected tail expression") {
        ExprView::MatchExpr(match_expr) => {
            match match_expr.scrutinee().expect("expected scrutinee") {
                ExprView::PathExpr(path) => assert_eq!(path.name_text().as_deref(), Some("color")),
                other => panic!("unexpected scrutinee: {other:?}"),
            }

            let arms = match_expr.arms().arms().collect::<Vec<_>>();

            assert_eq!(arms.len(), 3);

            let first_pattern = arms[0].pattern().expect("expected first pattern");
            assert_eq!(
                first_pattern
                    .path()
                    .and_then(|path| path.name_text())
                    .as_deref(),
                Some("Red")
            );
            match arms[0].expr().expect("expected first expr") {
                ExprView::Literal(literal) => assert_eq!(literal.text().as_deref(), Some("1")),
                other => panic!("unexpected first arm expr: {other:?}"),
            }

            let second_pattern = arms[1].pattern().expect("expected second pattern");
            assert_eq!(
                second_pattern
                    .path()
                    .and_then(|path| path.name_text())
                    .as_deref(),
                Some("Green")
            );

            let wildcard = arms[2].pattern().expect("expected wildcard pattern");
            assert!(wildcard.is_wildcard());
        }
        other => panic!("unexpected tail expression: {other:?}"),
    }
}

#[test]
fn constructor_patterns_retain_arguments_and_empty_parentheses_independently() {
    for (suffix, arguments, positional) in [
        ("", None, false),
        ("()", None, true),
        ("::<bool>", Some("<bool>"), false),
        ("::<bool>()", Some("<bool>"), true),
    ] {
        let text = format!("fn f() {{ match x {{ api::Tag{suffix} => api::Tag{suffix} }} }}");
        let parsed = common::parse(&text);
        let diagnostics = parsed.diagnostics();
        if arguments.is_some() {
            let [error] = diagnostics.as_slice() else {
                panic!("{text}: {diagnostics:?}");
            };
            assert_eq!(
                error.kind,
                DiagnosticKind::UnsupportedSyntax {
                    feature: "explicit type arguments in patterns"
                }
            );
            let span = error.span.unwrap();
            assert_eq!(span.start, text.find('<').unwrap());
            assert_eq!(&text[span.start..span.end], "<");
        } else {
            assert!(diagnostics.is_empty(), "{text}: {diagnostics:?}");
        }
        let module = parsed.module();
        let ExprView::MatchExpr(expr) = common::first_function(&module)
            .body()
            .unwrap()
            .tail_expr()
            .unwrap()
        else {
            panic!("expected match");
        };
        let arm = expr.arms().arms().next().unwrap();
        let pattern = arm.pattern().unwrap();
        assert_eq!(pattern.is_tuple_struct(), positional);
        assert_eq!(pattern.elements().count(), 0);
        let path = pattern.path().unwrap();
        assert_eq!(path.name_text().as_deref(), Some("api::Tag"));
        assert_eq!(
            path.generic_args().map(|args| args.source_text()),
            arguments
        );
        let expr_args = match arm.expr().unwrap() {
            ExprView::CallExpr(call) if positional => call.generic_args(),
            ExprView::PathExpr(path) if !positional => path.generic_args(),
            other => panic!("unexpected expression: {other:?}"),
        };
        assert_eq!(expr_args.map(|args| args.source_text()), arguments);
    }
}

#[test]
fn struct_pattern_rest_preserves_fields_and_physical_token() {
    for (pattern_text, names, has_rest) in [
        ("Point {}", vec![], false),
        ("Point { x, y: _ }", vec!["x", "y"], false),
        ("Point { .. }", vec![], true),
        ("Point { .., }", vec![], true),
        ("Point { x, .. }", vec!["x"], true),
        ("Point { x, y: _, .., }", vec!["x", "y"], true),
        ("Point { x, /* rest */ .. /* tail */ , }", vec!["x"], true),
        ("Point { x, /* UTF-8: 😀 */ ..,\r\n }", vec!["x"], true),
    ] {
        let text = format!("fn main() {{ match point {{ {pattern_text} => 1 }} }}");
        let module = common::parse_ok(&text);
        assert_eq!(module.text().to_owned(), text);
        let pattern = NodeRef::ModuleBody(module.body())
            .descendants()
            .find_map(|node| match node {
                NodeRef::Pattern(node) => Some(node),
                _ => None,
            })
            .expect("expected struct pattern");
        assert!(pattern.is_struct());
        assert_eq!(pattern.has_rest(), has_rest, "{pattern_text}");
        assert_eq!(pattern.range_inclusive(), None);
        assert_eq!(pattern.elements().count(), 0);
        let fields = pattern.fields().collect::<Vec<_>>();
        assert_eq!(
            fields
                .iter()
                .map(|field| field.name().unwrap().text().unwrap())
                .collect::<Vec<_>>(),
            names
        );
        if let Some(first) = fields.first() {
            assert!(first.pattern().is_none(), "shorthand must remain shorthand");
        }
        if let Some(second) = fields.get(1) {
            assert!(second.pattern().unwrap().is_wildcard());
        }
        let rests = NodeRef::from(pattern)
            .tokens()
            .filter(|token| token.kind() == SyntaxKind::DotDot)
            .collect::<Vec<_>>();
        assert_eq!(rests.len(), usize::from(has_rest));
        assert_eq!(
            pattern.field_rest_span(),
            rests.first().map(|rest| rest.span())
        );
        if let Some(rest) = rests.first() {
            let start = text.find("..").unwrap();
            assert_eq!(rest.span().start, start);
            assert_eq!(rest.span().end, start + 2);
            assert_eq!(rest.text(), "..");
        }
    }
}

#[test]
fn struct_pattern_rest_is_local_and_distinct_from_ranges() {
    let text = "fn main() { match value { \
        Outer { point: Point { x, .. }, limit: 1..=MAX } => 1, \
        (Point { x, .. }, MIN..MAX) => 2, \
        Some(Point { .. }) => 3, \
        (Point { .. }) => 4, \
        Point { .. } | Point { x, .. } => 5, \
        } }";
    let module = common::parse_ok(text);
    assert_eq!(module.text().to_owned(), text);
    let match_expr = NodeRef::ModuleBody(module.body())
        .descendants()
        .find_map(|node| match node {
            NodeRef::MatchExpr(node) => Some(node),
            _ => None,
        })
        .unwrap();
    let patterns = match_expr
        .arms()
        .arms()
        .map(|arm| arm.pattern().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(patterns.len(), 5);

    let outer = &patterns[0];
    assert!(outer.is_struct());
    assert!(
        !outer.has_rest(),
        "nested rest must not apply to its parent"
    );
    assert_eq!(outer.field_rest_span(), None);
    assert_eq!(outer.range_inclusive(), None);
    let fields = outer.fields().collect::<Vec<_>>();
    let nested = fields[0].pattern().unwrap();
    assert!(nested.has_rest());
    assert_eq!(nested.range_inclusive(), None);
    let inclusive = fields[1].pattern().unwrap();
    assert!(!inclusive.has_rest());
    assert_eq!(inclusive.range_inclusive(), Some(true));
    let [start, end] = inclusive.range_bounds().unwrap();
    assert!(
        matches!(start, Some(PatternBoundView::Literal(value)) if value.magnitude().text().as_deref() == Some("1"))
    );
    assert!(
        matches!(end, Some(PatternBoundView::Path(path)) if path.name_text().as_deref() == Some("MAX"))
    );

    let tuple = &patterns[1];
    assert!(tuple.is_tuple());
    assert!(!tuple.has_rest());
    assert_eq!(tuple.range_inclusive(), None);
    let comma = text.find(", MIN").unwrap();
    let separators: Vec<_> = tuple.positional_commas().collect();
    assert_eq!(separators.len(), 1);
    assert_eq!(separators[0].start, comma);
    assert_eq!(separators[0].end, comma + 1);
    let elements = tuple.elements().collect::<Vec<_>>();
    assert!(elements[0].has_rest());
    let exclusive = &elements[1];
    assert!(!exclusive.has_rest());
    assert_eq!(exclusive.range_inclusive(), Some(false));
    let bounds = exclusive.range_bounds().unwrap().map(|bound| match bound {
        Some(PatternBoundView::Path(path)) => path.name_text().unwrap(),
        _ => panic!("expected named range bound"),
    });
    assert_eq!(bounds, ["MIN", "MAX"]);

    assert!(patterns[2].is_tuple_struct());
    assert!(patterns[3].is_grouped());
    assert!(patterns[4].is_or());
    for wrapper in &patterns[2..] {
        assert!(!wrapper.has_rest());
        assert_eq!(wrapper.range_inclusive(), None);
        assert!(wrapper.elements().all(|element| element.has_rest()));
    }
}

#[test]
fn positional_rest_rejects_a_second_marker_at_its_own_level() {
    for pattern in ["(.., (..), ..)", "V(x, .., .., y)"] {
        let source = format!("fn f() {{ match x {{ {pattern} => 1, _ => 2 }} }}");
        let parsed = common::parse(&source);
        let diagnostics = parsed.diagnostics();
        assert_eq!(diagnostics.len(), 1, "{source}: {diagnostics:?}");
        let span = diagnostics[0].span.unwrap();
        assert_eq!(span.start, source.rfind("..").unwrap());
        assert_eq!(&source[span.start..span.end], "..");
        assert_eq!(
            common::grammar_text(NodeRef::ModuleBody(parsed.module().body())),
            source.split_whitespace().collect::<String>()
        );
    }
}

#[test]
fn invalid_range_starts_preserve_tokens_and_following_arms() {
    for prefix in [
        "_",
        "()",
        "(1)",
        "(1, 2)",
        "(A | B)",
        "Some(v)",
        "Point { v }",
        "Point { .., v }",
    ] {
        for operator in ["..", "..="] {
            let text = format!("fn f() {{ match p {{ {prefix}{operator}3 => 0, _ => 1 }} }}");
            let parsed = common::parse(&text);
            assert!(!parsed.diagnostics().is_empty(), "{text}");
            let module = parsed.module();
            let root = NodeRef::ModuleBody(module.body());
            let actual = common::grammar_text(root);
            let expected = parsed
                .tokens()
                .filter(|token| !token.lexical_kind().is_trivia())
                .map(|token| token.text())
                .collect::<String>();
            assert_eq!(actual, expected, "{text}");
            let range = root
                .descendants()
                .find_map(|node| match node {
                    NodeRef::Pattern(pattern) if matches!(pattern.data(), Pattern::Range(_)) => {
                        Some(pattern)
                    }
                    _ => None,
                })
                .expect("expected recovered range");
            let Pattern::Range(data) = range.data() else {
                unreachable!()
            };
            assert!(matches!(data.start, Required::Missing { .. }));
            assert!(matches!(data.end, Required::Present(_)));
            let rejected = range.with(data.as_ref()).unexpected().collect::<Vec<_>>();
            assert_eq!(rejected.len(), 1);
            assert_eq!(rejected[0].position().field, "start");
            assert_eq!(rejected[0].text(), prefix);
            let match_expr = root
                .descendants()
                .find_map(|node| match node {
                    NodeRef::MatchExpr(expr) => Some(expr),
                    _ => None,
                })
                .unwrap();
            let arms = match_expr.arms().arms().collect::<Vec<_>>();
            assert_eq!(arms.len(), 2, "{text}");
            assert!(matches!(arms[0].expr(), Some(ExprView::Literal(value))
                if value.text().as_deref() == Some("0")));
            assert!(arms[1].pattern().unwrap().is_wildcard());
            assert!(matches!(arms[1].expr(), Some(ExprView::Literal(value))
                if value.text().as_deref() == Some("1")));
        }
    }
}

#[test]
fn struct_pattern_rest_is_shared_by_existing_pattern_contexts() {
    let text = "fn main() { \
        for Point { x, .. } in points {} \
        if val Point { .. } = point {} \
        while val Point { x: _, .., } = point {} \
        match point { Point { .. } => 1 } \
        }";
    let module = common::parse_ok(text);
    assert_eq!(module.text().to_owned(), text);
    let patterns = NodeRef::ModuleBody(module.body())
        .descendants()
        .filter_map(|node| match node {
            NodeRef::Pattern(node) => Some(node),
            _ => None,
        })
        .filter(|pattern| pattern.is_struct())
        .collect::<Vec<_>>();
    assert_eq!(patterns.len(), 4);
    assert!(patterns.iter().all(|pattern| pattern.has_rest()));
    assert!(
        patterns
            .iter()
            .all(|pattern| pattern.range_inclusive().is_none())
    );
}

#[test]
fn malformed_struct_pattern_rest_preserves_following_constructs() {
    for pattern_text in [
        "Point { .., .. }",
        "Point { .., x }",
        "Point { .. x }",
        "Point { .. .. }",
        "Point { x, .., y: Point { .. } }",
        "Point { ..,",
        "Point { .., ..,",
        "Point { .., x,",
    ] {
        let text = format!(
            "fn main() {{ match point {{ {pattern_text} => 1, _ => 2 }}; \
             val after = 3; after }} fn later() {{}}"
        );
        let parsed = common::parse(&text);
        assert!(!parsed.diagnostics().is_empty(), "{pattern_text}");
        let module = parsed.module();
        assert_eq!(module.text().to_owned(), text);
        let function = common::first_function(&module);
        let body = function.body().unwrap();
        assert_eq!(body.statements().count(), 2, "{pattern_text}");
        assert!(matches!(body.tail_expr(), Some(ExprView::PathExpr(path))
            if path.name_text().as_deref() == Some("after")));
        let later = module.items().nth(1).expect("expected following function");
        assert!(later.source_text().to_owned().contains("fn later()"));
        let match_expr = NodeRef::from(body)
            .descendants()
            .find_map(|node| match node {
                NodeRef::MatchExpr(node) => Some(node),
                _ => None,
            })
            .unwrap();
        let arms = match_expr.arms().arms().collect::<Vec<_>>();
        assert_eq!(arms.len(), 2, "{pattern_text}");
        let pattern = arms[0].pattern().unwrap();
        assert!(pattern.has_rest());
        assert_eq!(pattern.range_inclusive(), None);
        assert!(
            matches!(pattern.data(), crate::ast::expr::Pattern::Struct(pattern) if pattern.rest.is_some())
        );
        assert!(matches!(arms[0].expr(), Some(ExprView::Literal(value))
            if value.text().as_deref() == Some("1")));
        assert!(arms[1].pattern().unwrap().is_wildcard());
        assert!(matches!(arms[1].expr(), Some(ExprView::Literal(value))
            if value.text().as_deref() == Some("2")));
    }

    for construct in [
        "for Point { .., .., in points {}",
        "if val Point { .., x, = point {}",
        "while val Point { .., .., = point {}",
    ] {
        let text = format!("fn main() {{ {construct} after }}");
        let parsed = common::parse(&text);
        assert!(!parsed.diagnostics().is_empty(), "{construct}");
        let module = parsed.module();
        assert_eq!(module.text().to_owned(), text);
        let body = common::first_function(&module).body().unwrap();
        assert_eq!(body.statements().count(), 1, "{construct}");
        assert!(matches!(body.tail_expr(), Some(ExprView::PathExpr(path))
            if path.name_text().as_deref() == Some("after")));
    }
}
