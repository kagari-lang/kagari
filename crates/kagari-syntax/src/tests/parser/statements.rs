use crate::{
    ast::{
        borrow::AstNode,
        views::{ExprView, ItemView, StmtView},
        visit::NodeRef,
    },
    parser::{ParseOptions, parse},
    tests::common,
};
use kagari_source::diagnostic::{DiagnosticKind, Severity};

#[test]
fn compound_assignments_preserve_lossless_computed_targets() {
    for op in ["=", "+=", "-=", "*=", "/="] {
        let source = format!("fn main() {{ (root())[index()].field {op} // rhs\n value(); }}");
        let parsed = parse(
            &common::source(&source),
            ParseOptions::default(),
            &Default::default(),
        )
        .expect("fresh cancellation token");
        assert!(
            parsed.diagnostics().is_empty(),
            "{:?}",
            parsed.diagnostics()
        );
        let syntax = parsed.module();
        assert_eq!(syntax.text().to_owned(), source);
        let body = common::first_function(&syntax).body().unwrap();
        let Some(StmtView::AssignStmt(statement)) = body.statements().next() else {
            panic!("expected assignment")
        };
        assert!(matches!(statement.target(), Some(ExprView::FieldExpr(_))));
        assert!(statement.operator().is_some());
    }
}

#[test]
fn parses_let_return_and_tail_expr_in_block() {
    let module =
        common::parse_ok("fn main() -> i32 { var value: i32 = 1; value = 2; return; value }");

    let function = common::first_function(&module);

    let body = function.body().expect("expected function body");
    let statements: Vec<_> = body.statements().collect();

    assert_eq!(statements.len(), 3);

    match &statements[0] {
        StmtView::BindingStmt(stmt) => {
            assert!(stmt.is_var());
            assert_eq!(
                stmt.pattern()
                    .and_then(|pattern| pattern.path())
                    .and_then(|path| path.name_text())
                    .as_deref(),
                Some("value")
            );
            assert_eq!(
                stmt.ty().and_then(common::type_name).as_deref(),
                Some("i32")
            );
            match stmt.initializer().expect("expected initializer") {
                ExprView::Literal(literal) => assert_eq!(literal.text().as_deref(), Some("1")),
                other => panic!("unexpected binding initializer: {other:?}"),
            }
        }
        other => panic!("unexpected first statement: {other:?}"),
    }

    match &statements[1] {
        StmtView::AssignStmt(stmt) => {
            match stmt.target().expect("expected assignment target") {
                ExprView::PathExpr(path) => {
                    assert_eq!(path.name_text().as_deref(), Some("value"));
                }
                other => panic!("unexpected assignment target: {other:?}"),
            }
            match stmt.value().expect("expected assigned value") {
                ExprView::Literal(literal) => assert_eq!(literal.text().as_deref(), Some("2")),
                other => panic!("unexpected assigned value: {other:?}"),
            }
        }
        other => panic!("unexpected second statement: {other:?}"),
    }

    match &statements[2] {
        StmtView::ExprStmt(stmt) => {
            assert!(
                matches!(stmt.expr(), Some(ExprView::ReturnExpr(jump)) if jump.expr().is_none())
            )
        }
        other => panic!("unexpected third statement: {other:?}"),
    }

    match body.tail_expr().expect("expected tail expression") {
        ExprView::PathExpr(path) => assert_eq!(path.name_text().as_deref(), Some("value")),
        other => panic!("unexpected tail expr: {other:?}"),
    }
}

#[test]
fn statement_terminators_follow_the_completed_expression_kind() {
    for (expression, needs_terminator) in [
        ("{1}", false),
        ("match x { _ => return 2 }", false),
        ("match x { _ => 1 } + 2", true),
        ("for n in ns { continue }", false),
        ("if flag {1} else {2}", false),
        ("{1} + 2", true),
        ("if flag {1} else {2} + 3", true),
        ("{value}.field", true),
        ("(if flag {first} else {second})()", true),
    ] {
        let text = format!("fn main() {{ {expression} val after = 3; }}");
        let parsed = parse(
            &common::source(&text),
            ParseOptions::default(),
            &Default::default(),
        )
        .unwrap();
        let diagnostics = parsed.diagnostics();
        assert_eq!(
            diagnostics.len(),
            usize::from(needs_terminator),
            "{expression}: {diagnostics:?}"
        );
        if needs_terminator {
            assert!(matches!(
                diagnostics[0].kind,
                DiagnosticKind::ExpectedStatementTerminator
            ));
        }
        let module = parsed.module();
        let body = common::first_function(&module).body().unwrap();
        assert_eq!(body.statements().count(), 2, "{expression}");
        common::parse_ok(&format!("fn main() {{ {expression}; val after = 3; }}"));
        common::parse_ok(&format!("fn main() {{ {expression} }}"));
    }
}

#[test]
fn invalid_attached_field_keyword_does_not_consume_the_next_line() {
    for keyword in ["if", "for", "match", "val", "var"] {
        let text = format!("fn f() {{ value.{keyword} // keep\r\n    next(); }}");
        let parsed = parse(
            &common::source(&text),
            ParseOptions::default(),
            &Default::default(),
        )
        .unwrap();
        let module = parsed.module();
        let body = common::first_function(&module).body().unwrap();
        let diagnostics = parsed.diagnostics();
        assert_eq!(diagnostics.len(), 2, "{keyword}: {diagnostics:?}");
        assert_eq!(diagnostics[0].kind, DiagnosticKind::ExpectedFieldName);
        assert_eq!(
            diagnostics[1].kind,
            DiagnosticKind::ExpectedStatementTerminator
        );
        let mut statements = body.statements();
        let Some(StmtView::ExprStmt(first)) = statements.next() else {
            panic!("{keyword}")
        };
        assert!(
            matches!(first.expr(), Some(ExprView::FieldExpr(field)) if field.name_text().is_none())
        );
        let Some(StmtView::ExprStmt(next)) = statements.next() else {
            panic!("{keyword}")
        };
        assert!(matches!(next.expr(), Some(ExprView::CallExpr(_))));
        assert_eq!(
            &text[next.body_span().start..next.body_span().end],
            "next();"
        );
        assert!(statements.next().is_none());
    }
    common::parse_ok("fn f() { value.\n    next(); }");
}

#[test]
fn bare_block_separates_a_grouped_tail_only_at_statement_start() {
    for block in [
        "if ok { return true; }",
        "while ok {}",
        "loop { break; }",
        "match x { _ => () }",
        "for n in ns {}",
        "{}",
    ] {
        let module = common::parse_ok(&format!("fn f() {{ {block}(a, b) }}"));
        let body = common::first_function(&module).body().unwrap();
        assert_eq!(body.statements().count(), 1, "{block}");
        assert!(matches!(body.tail_expr(), Some(ExprView::TupleExpr(_))));
    }
    let module =
        common::parse_ok("fn f() { val x = if ok { f } else { g }(a); if ok {}\n(a & b) != 0 }");
    let body = common::first_function(&module).body().unwrap();
    let Some(StmtView::BindingStmt(binding)) = body.statements().next() else {
        panic!()
    };
    assert!(matches!(binding.initializer(), Some(ExprView::CallExpr(_))));
    assert_eq!(body.statements().count(), 2);
    assert!(matches!(body.tail_expr(), Some(ExprView::BinaryExpr(_))));
}

#[test]
fn parses_val_binding_without_initializer() {
    let module = common::parse_ok("fn main() { val answer: i32; }");
    let function = common::first_function(&module);
    let body = function.body().expect("expected function body");
    let statements: Vec<_> = body.statements().collect();

    match &statements[0] {
        StmtView::BindingStmt(stmt) => {
            assert!(stmt.is_val());
            assert_eq!(
                stmt.pattern()
                    .and_then(|pattern| pattern.path())
                    .and_then(|path| path.name_text())
                    .as_deref(),
                Some("answer")
            );
            assert_eq!(
                stmt.ty().and_then(common::type_name).as_deref(),
                Some("i32")
            );
            assert!(stmt.initializer().is_none());
        }
        other => panic!("unexpected first statement: {other:?}"),
    }
}

#[test]
fn parses_field_and_index_assignment_targets() {
    let module = common::parse_ok(
        r#"
fn main() {
    point.inner.x = 1;
    values[0] = 2;
}
"#,
    );
    let function = common::first_function(&module);
    let body = function.body().expect("expected function body");
    let statements: Vec<_> = body.statements().collect();

    match &statements[0] {
        StmtView::AssignStmt(stmt) => match stmt.target().expect("expected target") {
            ExprView::FieldExpr(field) => {
                assert_eq!(field.name_text().as_deref(), Some("x"));
            }
            other => panic!("unexpected field assignment target: {other:?}"),
        },
        other => panic!("unexpected first statement: {other:?}"),
    }

    match &statements[1] {
        StmtView::AssignStmt(stmt) => match stmt.target().expect("expected target") {
            ExprView::IndexExpr(index) => match index.receiver().expect("expected receiver") {
                ExprView::PathExpr(path) => assert_eq!(path.name_text().as_deref(), Some("values")),
                other => panic!("unexpected index receiver: {other:?}"),
            },
            other => panic!("unexpected index assignment target: {other:?}"),
        },
        other => panic!("unexpected second statement: {other:?}"),
    }
}

#[test]
fn binding_patterns_preserve_direct_children_and_whole_initializer() {
    const REJECTED_PATTERN: &str = "Option::<i32>::Some(item)";
    for (keyword, pattern_text, annotation, initializer_text) in [
        ("val", "name", None, "incoming"),
        ("val", "_", None, "work()"),
        ("var", "(left, right)", Some("(i32, i32)"), "make_pair()"),
        ("val", "Point { x, y: _ }", Some("Point"), "point"),
        ("var", "Point { x, .. }", None, "point"),
        ("val", "Point { .., }", Some("Point"), "point"),
        ("val", "(id, Point { x: coordinate, .. })", None, "payload"),
        ("val", "1", None, "incoming"),
        ("val", "1..=MAX", None, "incoming"),
        ("val", "Some(item)", None, "incoming"),
        ("val", "Option::Some(item)", None, "Option::<i32>::Some(1)"),
        ("val", REJECTED_PATTERN, None, "incoming"),
    ] {
        let annotation_text = annotation.map(|ty| format!(": {ty}")).unwrap_or_default();
        let text = format!(
            "// UTF-8: 😀\r\nfn main() {{ {keyword} {pattern_text}{annotation_text} = {initializer_text}; }}"
        );
        let module = if pattern_text == REJECTED_PATTERN {
            let parsed = common::parse(&text);
            let diagnostics = parsed.diagnostics();
            let [error] = diagnostics.as_slice() else {
                panic!("{text}: {diagnostics:?}");
            };
            assert_eq!(error.severity, Severity::Error);
            assert_eq!(
                error.kind,
                DiagnosticKind::UnsupportedSyntax {
                    feature: "explicit type arguments in patterns"
                }
            );
            let span = error.span.unwrap();
            assert_eq!(span.start, text.find('<').unwrap());
            assert_eq!(&text[span.start..span.end], "<");
            parsed.module()
        } else {
            common::parse_ok(&text)
        };
        assert_eq!(module.text().to_owned(), text);
        let body = common::first_function(&module).body().unwrap();
        let Some(StmtView::BindingStmt(binding)) = body.statements().next() else {
            panic!("expected declaration");
        };
        assert_eq!(binding.is_var(), keyword == "var");
        assert_eq!(binding.is_val(), keyword == "val");
        let pattern = binding.pattern().expect("expected direct pattern");
        assert_eq!(pattern.source_text().to_owned().trim_end(), pattern_text);
        assert_eq!(pattern.is_wildcard(), pattern_text == "_");
        assert!(!pattern.is_or());
        let start = text.find(pattern_text).unwrap();
        assert_eq!(pattern.body_span().start, start);
        let last_token = NodeRef::from(pattern)
            .tokens()
            .filter(|token| !token.kind().is_trivia())
            .last()
            .unwrap();
        assert_eq!(last_token.span().end, start + pattern_text.len());
        let children = NodeRef::from(binding).children().collect::<Vec<_>>();
        assert_eq!(children[0].body_span(), pattern.body_span());
        assert_eq!(children.len(), if annotation.is_some() { 3 } else { 2 });
        assert_eq!(
            binding
                .ty()
                .map(|ty| ty.source_text().to_owned().trim().to_owned()),
            annotation.map(str::to_owned)
        );
        if let Some(ty) = binding.ty() {
            assert_eq!(children[1].body_span(), ty.body_span());
        }
        let initializer = binding.initializer().expect("expected whole initializer");
        assert_eq!(
            initializer.source_text().to_owned().trim(),
            initializer_text
        );
        assert_eq!(
            children.last().unwrap().body_span(),
            initializer.body_span()
        );
        assert_eq!(
            NodeRef::from(binding)
                .children()
                .filter_map(NodeRef::expression)
                .count(),
            1
        );
    }
}

#[test]
fn binding_patterns_preserve_nested_struct_and_tuple_shapes() {
    let module = common::parse_ok(
        "fn main() { var (id, Point { x: coordinate, .. }): (i32, Point) = payload; }",
    );
    let body = common::first_function(&module).body().unwrap();
    let Some(StmtView::BindingStmt(binding)) = body.statements().next() else {
        panic!("expected declaration");
    };
    let pattern = binding.pattern().unwrap();
    assert!(pattern.is_tuple());
    let elements = pattern.elements().collect::<Vec<_>>();
    assert_eq!(elements.len(), 2);
    assert_eq!(
        elements[0].path().unwrap().name_text().as_deref(),
        Some("id")
    );
    let point = &elements[1];
    assert!(point.is_struct());
    assert!(point.has_rest());
    assert_eq!(point.path().unwrap().name_text().as_deref(), Some("Point"));
    let fields = point.fields().collect::<Vec<_>>();
    assert_eq!(fields.len(), 1);
    assert_eq!(fields[0].name().unwrap().text().as_deref(), Some("x"));
    assert_eq!(
        fields[0]
            .pattern()
            .unwrap()
            .path()
            .unwrap()
            .name_text()
            .as_deref(),
        Some("coordinate")
    );
    let crate::ast::views::TypeView::Tuple(tuple) = binding.ty().unwrap().view() else {
        panic!("tuple type")
    };
    let types = tuple.element_types().collect::<Vec<_>>();
    assert_eq!(types.len(), 2);
    assert_eq!(common::type_name(types[0]).as_deref(), Some("i32"));
    assert_eq!(common::type_name(types[1]).as_deref(), Some("Point"));
    assert!(
        matches!(binding.initializer(), Some(ExprView::PathExpr(path))
        if path.name_text().as_deref() == Some("payload"))
    );
}

#[test]
fn binding_patterns_allow_nested_but_not_top_level_alternatives() {
    for pattern_text in [
        "(left | right)",
        "(left | right, _)",
        "Some(left | right)",
        "Point { x: left | right, .. }",
    ] {
        let text = format!("fn main() {{ val {pattern_text} = incoming; }}");
        let module = common::parse_ok(&text);
        assert_eq!(module.text().to_owned(), text);
        let body = common::first_function(&module).body().unwrap();
        let Some(StmtView::BindingStmt(binding)) = body.statements().next() else {
            panic!("expected declaration");
        };
        let pattern = binding.pattern().unwrap();
        assert!(!pattern.is_or());
        assert_eq!(
            NodeRef::from(pattern)
                .descendants()
                .filter_map(|node| match node {
                    NodeRef::Pattern(node) => Some(node),
                    _ => None,
                })
                .filter(|pattern| pattern.is_or())
                .count(),
            1
        );
        if pattern_text == "(left | right)" {
            assert!(pattern.is_grouped());
            assert!(pattern.elements().next().unwrap().is_or());
        }
    }

    for pattern_text in ["left | right", "left | right | other", "| left"] {
        let text =
            format!("fn main() {{ val {pattern_text}: Pair = incoming; val next = 2; next }}");
        let parsed = common::parse(&text);
        assert!(!parsed.diagnostics().is_empty(), "{pattern_text}");
        let module = parsed.module();
        assert_eq!(module.text().to_owned(), text);
        let body = common::first_function(&module).body().unwrap();
        let statements = body.statements().collect::<Vec<_>>();
        assert_eq!(statements.len(), 2);
        let StmtView::BindingStmt(binding) = &statements[0] else {
            panic!("expected declaration");
        };
        assert_eq!(binding.pattern().is_some(), !pattern_text.starts_with("|"));
        assert!(binding.pattern().is_none_or(|pattern| !pattern.is_or()));
        assert_eq!(
            common::type_name(binding.ty().unwrap()).as_deref(),
            Some("Pair")
        );
        assert!(binding.unexpected().next().is_some());
        assert!(
            matches!(binding.initializer(), Some(ExprView::PathExpr(path))
            if path.name_text().as_deref() == Some("incoming"))
        );
        assert!(matches!(body.tail_expr(), Some(ExprView::PathExpr(path))
            if path.name_text().as_deref() == Some("next")));
    }
}

#[test]
fn binding_patterns_without_initializers_remain_recoverable_syntax() {
    for pattern_text in ["name", "_", "(left, right)", "Point { x, .. }"] {
        let text = format!("fn main() {{ val {pattern_text}; val next = 2; next }}");
        let module = common::parse_ok(&text);
        assert_eq!(module.text().to_owned(), text);
        let body = common::first_function(&module).body().unwrap();
        let Some(StmtView::BindingStmt(binding)) = body.statements().next() else {
            panic!("expected declaration");
        };
        assert_eq!(
            binding.pattern().unwrap().source_text().to_owned().trim(),
            pattern_text
        );
        assert!(binding.initializer().is_none());
        assert!(binding.ty().is_none());
        assert_eq!(NodeRef::from(binding).children().count(), 1);
        assert_eq!(body.statements().count(), 2);
    }
}

#[test]
fn malformed_binding_patterns_preserve_following_declarations() {
    for (declaration, initializer_text) in [
        ("val = incoming;", Some("incoming")),
        ("val (left, = incoming;", Some("incoming")),
        ("val Point { x, .., = incoming;", Some("incoming")),
        ("val Point { .., .. } = incoming;", Some("incoming")),
        ("val Point { .., x } = incoming;", Some("incoming")),
        ("val (left, right): = incoming;", Some("incoming")),
        ("val (left, right) = ;", None),
        ("val Some(left) = incoming else ;", Some("incoming")),
        (
            "val Some(left) = incoming else { return; }",
            Some("incoming"),
        ),
        ("val ;", None),
        ("val (left, right) = incoming", Some("incoming")),
    ] {
        let text = format!("fn main() {{ {declaration} val next = 2; next }} fn later() {{}}");
        let parsed = common::parse(&text);
        assert!(!parsed.diagnostics().is_empty(), "{declaration}");
        let module = parsed.module();
        assert_eq!(module.text().to_owned(), text);
        let body = common::first_function(&module).body().unwrap();
        let statements = body.statements().collect::<Vec<_>>();
        assert_eq!(statements.len(), 2, "{declaration}");
        let StmtView::BindingStmt(binding) = &statements[0] else {
            panic!("expected recovered declaration");
        };
        assert_eq!(
            binding.pattern().is_some(),
            !matches!(declaration, "val = incoming;" | "val ;")
        );
        assert_eq!(
            binding
                .initializer()
                .map(|expr| expr.source_text().to_owned().trim().to_owned()),
            initializer_text.map(str::to_owned),
            "{declaration}"
        );
        let StmtView::BindingStmt(next) = &statements[1] else {
            panic!("expected following declaration");
        };
        assert_eq!(
            next.pattern()
                .unwrap()
                .path()
                .unwrap()
                .name_text()
                .as_deref(),
            Some("next")
        );
        assert!(matches!(body.tail_expr(), Some(ExprView::PathExpr(path))
            if path.name_text().as_deref() == Some("next")));
        assert!(
            matches!(module.items().nth(1), Some(ItemView::FnDef(function))
            if function.name_text().as_deref() == Some("later"))
        );
    }
}
