use crate::ast::views::ItemView;

use crate::{
    ast::{item::VisibilityKind, views::ExprView},
    tests::common,
};
use kagari_source::diagnostic::{DiagnosticKind, Severity};

#[test]
fn parses_unit_type_and_unit_value() {
    let module = common::parse_ok("fn noop() -> () { () }");
    let function = common::first_function(&module);

    let return_type = function.return_type().expect("expected unit return type");
    let crate::ast::views::TypeView::Tuple(tuple) = return_type.view() else {
        panic!("tuple type")
    };
    assert_eq!(tuple.element_types().count(), 0);

    let body = function.body().expect("expected function body");
    match body.tail_expr().expect("expected unit tail expression") {
        ExprView::TupleExpr(tuple) => assert_eq!(tuple.elements().count(), 0),
        other => panic!("unexpected unit expression: {other:?}"),
    }
}

#[test]
fn parses_spec_valid_trait_interface_type_paths() {
    let module = common::parse_ok(
        r#"
fn apply(effect: effects::SkillEffect) -> crate::Result {
    effect
}
"#,
    );
    let function = common::first_function(&module);
    let params = function.param_list().params().collect::<Vec<_>>();

    assert_eq!(
        params[0].ty().and_then(common::type_name).as_deref(),
        Some("effects::SkillEffect")
    );
    assert_eq!(
        function
            .return_type()
            .and_then(common::type_name)
            .as_deref(),
        Some("crate::Result")
    );
}

#[test]
fn parses_generic_items_traits_impls_and_enum_payloads() {
    let module = common::parse_ok(include_str!(
        "../../../tests/fixtures/parser/conformance/generic_items_traits_impls_and_enum_payloads.kgr"
    ));

    let items = module.items().collect::<Vec<_>>();
    assert_eq!(items.len(), 5);

    match &items[0] {
        ItemView::StructDef(struct_def) => {
            assert!(struct_def.visibility() == VisibilityKind::Public);
            assert_eq!(struct_def.name_text().as_deref(), Some("PlayerInfo"));
            assert_eq!(
                struct_def
                    .generic_params()
                    .expect("expected generic params")
                    .params()
                    .count(),
                1
            );
        }
        other => panic!("unexpected first item: {other:?}"),
    }

    match &items[1] {
        ItemView::EnumDef(enum_def) => {
            let variants = enum_def
                .variant_list()
                .expect("expected variants")
                .variants()
                .collect::<Vec<_>>();
            assert_eq!(variants.len(), 2);
            assert!(variants[0].payload_types().is_none());
            assert_eq!(
                variants[1]
                    .payload_types()
                    .expect("expected tuple payload")
                    .types()
                    .count(),
                1
            );
        }
        other => panic!("unexpected second item: {other:?}"),
    }

    match &items[2] {
        ItemView::TraitDef(trait_def) => {
            assert_eq!(trait_def.name_text().as_deref(), Some("Display"));
            let methods = trait_def.methods().collect::<Vec<_>>();
            assert_eq!(methods.len(), 1);
            assert_eq!(methods[0].name_text().as_deref(), Some("to_string"));
            assert_eq!(methods[0].param_list().params().count(), 1);
            assert!(methods[0].body().is_none());
        }
        other => panic!("unexpected third item: {other:?}"),
    }

    match &items[3] {
        ItemView::ImplBlock(impl_block) => {
            assert_eq!(
                impl_block
                    .generic_params()
                    .expect("expected impl generics")
                    .params()
                    .count(),
                1
            );
            assert_eq!(
                impl_block
                    .where_clause()
                    .expect("expected where clause")
                    .predicates()
                    .count(),
                1
            );
            let methods = impl_block.methods().collect::<Vec<_>>();
            assert_eq!(methods.len(), 1);
            assert!(methods[0].visibility() == VisibilityKind::Public);
            assert!(methods[0].body().is_some());
        }
        other => panic!("unexpected fourth item: {other:?}"),
    }

    match &items[4] {
        ItemView::FnDef(function) => {
            assert_eq!(function.name_text().as_deref(), Some("identity"));
            assert!(function.generic_params().is_some());
            assert!(function.where_clause().is_some());
        }
        other => panic!("unexpected fifth item: {other:?}"),
    }
}

#[test]
fn invalid_syntax_diagnostics_reject_non_spec_forms() {
    let parse = common::parse("fn main() { let mut value = 1; }");
    assert_eq!(
        parse
            .diagnostics()
            .first()
            .map(|diagnostic| diagnostic.severity),
        Some(Severity::Error),
        "expected the first diagnostic for non-spec binding form to be an error, got {:?}",
        parse.diagnostics()
    );

    let parse = common::parse("struct Player { hp: i32 }");
    assert_eq!(parse.diagnostics().len(), 1);
    assert_eq!(parse.diagnostics()[0].severity, Severity::Error);
    assert_eq!(
        parse.diagnostics()[0].kind,
        DiagnosticKind::ExpectedFieldBinding
    );
    assert_eq!(
        parse.diagnostics()[0].to_string(),
        "Error: expected `val` or `var` before field name at 16..18"
    );
    let parsed = common::parse("value struct Record { value: i32 } struct Next {}");
    assert_eq!(parsed.diagnostics().len(), 1);
    assert_eq!(
        parsed.diagnostics()[0].kind,
        DiagnosticKind::ExpectedFieldBinding
    );
    let module = parsed.module();
    let items = module.items().collect::<Vec<_>>();
    let [ItemView::StructDef(record), ItemView::StructDef(next)] = items.as_slice() else {
        panic!("missing field modifier must not consume the next item")
    };
    let field = record.field_list().unwrap().fields().next().unwrap();
    assert_eq!(field.name_text().as_deref(), Some("value"));
    assert_eq!(field.binding_span(), None);
    assert!(record.value_modifier_span().is_some());
    assert!(next.value_modifier_span().is_none());
}
