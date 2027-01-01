use kagari_source::diagnostic::DiagnosticKind;

use crate::{
    ast::{
        views::{ExprView, TypeView},
        visit::NodeRef,
    },
    tests::common,
};

#[test]
fn collection_path_owns_arguments_and_leaves_postfix_to_the_result() {
    let module = common::parse_ok(include_str!(
        "../../../tests/fixtures/parser/collection_paths.kgr"
    ));
    let Some(ExprView::IndexExpr(index)) =
        common::first_function(&module).body().unwrap().tail_expr()
    else {
        panic!("index")
    };
    let Some(ExprView::CollectionExpr(map)) = index.receiver() else {
        panic!("map")
    };
    let path = map.path().unwrap();
    assert_eq!(path.name_text().as_deref(), Some("pkg::Map"));
    assert_eq!(path.generic_args().unwrap().source_text(), "<K, Vec<V>>");
    assert!(map.is_entries());
    let mut entries = map.entries();
    let entry = entries.next().unwrap();
    assert!(matches!(entry.key(), Some(ExprView::CallExpr(_))));
    assert_eq!(entry.colon().unwrap().source_text(), ":");
    let Some(ExprView::CollectionExpr(repeat)) = entry.value() else {
        panic!("repeat")
    };
    assert!(repeat.is_repeat());
    assert!(matches!(repeat.repeat_value(), Some(ExprView::PathExpr(_))));
    assert!(matches!(repeat.repeat_count(), Some(ExprView::CallExpr(_))));
    let Some(ExprView::CollectionExpr(empty)) = entries.next().unwrap().value() else {
        panic!("empty")
    };
    assert_eq!(empty.path().unwrap().name_text().as_deref(), Some("Self"));
    assert_eq!(empty.elements().count(), 0);
    assert_eq!(
        common::grammar_text(NodeRef::IndexExpr(index)),
        "pkg::Map<K,Vec<V>>::[key():Vec::[value;count()],other:Self::[]][key()]"
    );
}

#[test]
fn malformed_collection_operands_keep_their_positions_and_following_siblings() {
    for (items, token, kind) in [
        ("x, y: f(1, 2), z", ": f", DiagnosticKind::UnexpectedToken),
        ("k: v, x, z: w", ", z", DiagnosticKind::UnexpectedToken),
        ("k: , z: w", ", z", DiagnosticKind::ExpectedExpression),
        (": v, z: w", ": v", DiagnosticKind::ExpectedExpression),
        ("; n", ";", DiagnosticKind::ExpectedExpression),
        ("x; n, f(1, 2)", ", f", DiagnosticKind::UnexpectedToken),
        ("x; n,", ",", DiagnosticKind::UnexpectedToken),
        ("x;", "]", DiagnosticKind::ExpectedExpression),
    ] {
        let text = format!("fn f() {{ C::[{items}] }}");
        let parsed = common::parse(&text);
        let [error] = &parsed.diagnostics()[..] else {
            panic!("{text}: {:?}", parsed.diagnostics())
        };
        assert_eq!(error.kind, kind, "{text}");
        assert_eq!(
            error.span.unwrap().start,
            text.find(token).unwrap(),
            "{text}"
        );
        let module = parsed.module();
        let Some(ExprView::CollectionExpr(collection)) =
            common::first_function(&module).body().unwrap().tail_expr()
        else {
            panic!("lost literal: {text}")
        };
        assert_eq!(collection.source_text(), format!("C::[{items}]"));
        if collection.is_repeat() {
            assert_eq!(collection.repeat_value().is_none(), items.starts_with(';'));
            assert_eq!(collection.repeat_count().is_none(), items.ends_with(';'));
        } else if collection.is_entries() {
            let mut entries = collection.entries();
            let first = entries.next().unwrap();
            assert_eq!(first.key().is_none(), items.starts_with(':'));
            assert_eq!(first.value().is_none(), items.contains(": ,"));
            assert_eq!(entries.last().unwrap().source_text(), "z: w");
        } else {
            assert_eq!(collection.elements().count(), 3);
        }
    }
}

#[test]
fn collection_brackets_do_not_apply_to_values_or_call_type_arguments() {
    let text = "fn f() { make()::[1] }";
    let parsed = common::parse(text);
    let offset = parsed.diagnostics()[0].span.unwrap().start;
    assert!(text[offset..].starts_with("::[") || text[offset..].starts_with('['));

    let valid = include_str!("../../../tests/fixtures/parser/collection_paths.kgr");
    let mut invalid = valid.replace("Map<", "Map::<");
    let parsed = common::parse(&invalid);
    let [error] = &parsed.diagnostics()[..] else {
        panic!("{:?}", parsed.diagnostics());
    };
    assert_eq!(error.kind.code(), "E0065");
    let span = error.span.unwrap();
    assert_eq!(&invalid[span.start..span.end], "::");
    invalid.replace_range(span.start..span.end, "");
    assert_eq!(invalid, valid);
}

#[test]
fn parses_array_literal_expression() {
    let module = common::parse_ok("fn main() { [1, 2, value] }");
    let function = common::first_function(&module);
    let body = function.body().expect("expected function body");

    match body.tail_expr().expect("expected tail expression") {
        ExprView::ArrayExpr(array) => {
            let elements = array.elements().collect::<Vec<_>>();
            assert_eq!(elements.len(), 3);
            assert!(matches!(elements[0], ExprView::Literal(_)));
            assert!(matches!(elements[1], ExprView::Literal(_)));
            assert!(matches!(elements[2], ExprView::PathExpr(_)));
        }
        other => panic!("unexpected tail expression: {other:?}"),
    }
}

#[test]
fn parses_tuple_literal_expression() {
    let module = common::parse_ok("fn main() { (1, value, true) }");
    let function = common::first_function(&module);
    let body = function.body().expect("expected function body");

    match body.tail_expr().expect("expected tail expression") {
        ExprView::TupleExpr(tuple) => {
            let elements = tuple.elements().collect::<Vec<_>>();
            assert_eq!(elements.len(), 3);
            assert!(matches!(elements[0], ExprView::Literal(_)));
            assert!(matches!(elements[1], ExprView::PathExpr(_)));
            assert!(matches!(elements[2], ExprView::Literal(_)));
        }
        other => panic!("unexpected tail expression: {other:?}"),
    }
}

#[test]
fn parses_array_and_tuple_types() {
    let module = common::parse_ok("fn main(values: [i32]) -> (i32, string) { (1, \"ok\") }");
    let function = common::first_function(&module);

    let param = function
        .param_list()
        .params()
        .next()
        .expect("expected parameter");
    let param_type = param.ty().expect("expected parameter type");
    let TypeView::Array(array_type) = param_type.view() else {
        panic!("array type")
    };
    assert_eq!(
        array_type
            .element_type()
            .and_then(common::type_name)
            .as_deref(),
        Some("i32")
    );

    let return_type = function.return_type().expect("expected return type");
    let TypeView::Tuple(tuple_type) = return_type.view() else {
        panic!("tuple type")
    };
    let elements = tuple_type.element_types().collect::<Vec<_>>();
    assert_eq!(elements.len(), 2);
    assert_eq!(common::type_name(elements[0]).as_deref(), Some("i32"));
    assert_eq!(common::type_name(elements[1]).as_deref(), Some("string"));
}

#[test]
fn distinguishes_grouped_and_singleton_tuple_types() {
    let module = common::parse_ok("fn main(grouped: (i32), singleton: (i32,)) -> () { }");
    let function = common::first_function(&module);
    let params = function.param_list().params().collect::<Vec<_>>();
    let grouped = params[0].ty().unwrap();
    let TypeView::Grouped(grouped) = grouped.view() else {
        panic!("grouped type")
    };
    assert_eq!(
        grouped.ty().and_then(common::type_name).as_deref(),
        Some("i32")
    );
    let TypeView::Tuple(singleton) = params[1].ty().unwrap().view() else {
        panic!("singleton tuple")
    };
    assert_eq!(singleton.element_types().count(), 1);
    let TypeView::Tuple(unit) = function.return_type().unwrap().view() else {
        panic!("unit tuple")
    };
    assert_eq!(unit.element_types().count(), 0);
}
