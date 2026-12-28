use crate::{
    ast::{
        borrow::AstNode,
        item::VisibilityKind,
        site::Required,
        views::{ItemView, TypeView},
        visit::{ElementRef, NodeRef},
    },
    kind::SyntaxKind,
    tests::common,
};
use kagari_source::diagnostic::DiagnosticKind;

#[test]
fn parses_module_type_aliases_with_lossless_metadata() {
    let text = "/// Items in order.\r\n#[tag] pub type Items<T: Read + Write> = Vec<T> where T: Clone,;\r\nmod nested { type Count = i32; pub(super) type Shared = super::Items<i32>; pub(crate) type Pair = (i32, bool); }";
    let module = common::parse_ok(text);
    assert_eq!(module.text().to_owned(), text);
    let items = module.items().collect::<Vec<_>>();
    let ItemView::TypeAlias(alias) = &items[0] else {
        panic!("expected alias")
    };
    assert_eq!(NodeRef::from(*alias).kind(), SyntaxKind::TypeAliasDef);
    assert_eq!(alias.name_text().as_deref(), Some("Items"));
    assert_eq!(alias.visibility(), VisibilityKind::Public);
    assert_eq!(items[0].documentation(), "Items in order.");
    assert_eq!(
        items[0].attributes().next().unwrap().name_text().as_deref(),
        Some("tag")
    );
    let params = alias.generic_params().unwrap().params().collect::<Vec<_>>();
    assert_eq!(params.len(), 1);
    assert_eq!(params[0].name_text().as_deref(), Some("T"));
    assert_eq!(
        params[0].bounds().unwrap().source_text().to_owned().trim(),
        "Read + Write"
    );
    assert_eq!(
        alias.ty().unwrap().source_text().to_owned().trim(),
        "Vec<T>"
    );
    assert_eq!(alias.where_clause().unwrap().predicates().count(), 1);

    let ItemView::ModuleDef(nested) = &items[1] else {
        panic!("expected module")
    };
    let nested = nested.body().unwrap();
    let nested_items = nested.items().collect::<Vec<_>>();
    for (item, visibility) in nested_items.iter().zip([
        VisibilityKind::Private,
        VisibilityKind::PublicSuper,
        VisibilityKind::PublicCrate,
    ]) {
        let ItemView::TypeAlias(alias) = item else {
            panic!("expected nested alias")
        };
        assert_eq!(alias.visibility(), visibility);
        assert!(alias.ty().is_some());
    }
    assert_eq!(nested_items.len(), 3);
}

#[test]
fn type_aliases_reuse_where_and_target_type_syntax() {
    for text in [
        "type Items<T> where T: Read, = Vec<T>;",
        "type Projection<T> = <T as Read>::Output where T: Read;",
        "type Callback = fn([i32], (bool, i32)) -> Option<Vec<i32>>;",
    ] {
        let module = common::parse_ok(text);
        assert_eq!(module.text().to_owned(), text);
        let ItemView::TypeAlias(alias) = module.items().next().unwrap() else {
            panic!("expected alias")
        };
        assert!(alias.ty().is_some());
    }
}

#[test]
fn type_alias_recovery_retains_following_items() {
    for (text, diagnostic) in [
        (
            "type Missing; fn next() {}",
            DiagnosticKind::ExpectedAssignmentOperator,
        ),
        (
            "type Missing = ; fn next() {}",
            DiagnosticKind::ExpectedType,
        ),
        (
            "type Missing = i32 fn next() {}",
            DiagnosticKind::ExpectedStatementTerminator,
        ),
        (
            "type Wrong: Read = i32; fn next() {}",
            DiagnosticKind::UnexpectedToken,
        ),
    ] {
        let parsed = common::parse(text);
        assert!(
            parsed
                .diagnostics()
                .iter()
                .any(|error| error.kind == diagnostic),
            "{text}: {:?}",
            parsed.diagnostics()
        );
        assert_eq!(parsed.module().text().to_owned(), text);
        let module = parsed.module();
        let items = module.items().collect::<Vec<_>>();
        assert_eq!(items.len(), 2, "{text}");
        assert!(matches!(items[0], ItemView::TypeAlias(_)));
        assert!(matches!(items[1], ItemView::FnDef(_)));
    }
}

#[test]
fn type_aliases_do_not_replace_associated_types() {
    let module = common::parse_ok(
        "type Count = i32; trait Read { type Output; } impl Read for Counter { type Output = Count; }",
    );
    let items = module.items().collect::<Vec<_>>();
    assert!(matches!(items[0], ItemView::TypeAlias(_)));
    let ItemView::TraitDef(trait_def) = &items[1] else {
        panic!("expected trait")
    };
    let ItemView::ImplBlock(impl_def) = &items[2] else {
        panic!("expected impl")
    };
    let declaration = trait_def.associated_types().next().unwrap();
    let definition = impl_def.associated_types().next().unwrap();
    assert_eq!(
        NodeRef::from(declaration).kind(),
        SyntaxKind::AssociatedType
    );
    assert!(declaration.ty().is_none());
    assert_eq!(NodeRef::from(definition).kind(), SyntaxKind::AssociatedType);
    assert_eq!(
        common::type_name(definition.ty().unwrap()).as_deref(),
        Some("Count")
    );
}

#[test]
fn unit_struct_owns_the_semicolon_after_where_and_trivia() {
    let text =
        "pub value struct Tag<T> where fn() -> T: Read /* marker */ ; // end\r\nstruct Empty {}";
    let module = common::parse_ok(text);
    let items = module.items().collect::<Vec<_>>();
    let [ItemView::StructDef(tag), ItemView::StructDef(empty)] = items.as_slice() else {
        panic!("expected two Script structs");
    };
    assert!(tag.is_unit());
    assert!(tag.field_list().is_none());
    assert!(tag.value_modifier_span().is_some());
    assert_eq!(tag.where_clause().unwrap().predicates().count(), 1);
    assert_eq!(tag.body_span().end, text.find(';').unwrap() + 1);
    assert_eq!(
        common::grammar_text(NodeRef::from(*tag)),
        "pubvaluestructTag<T>wherefn()->T:Read;"
    );
    assert!(!empty.is_unit());
    assert_eq!(empty.field_list().unwrap().fields().count(), 0);
}

#[test]
fn missing_struct_body_preserves_the_next_item_and_its_prefix() {
    for next in ["", "#[tag] pub value struct Next;"] {
        let text = format!("struct Missing /* ; */\n{next}");
        let parsed = common::parse(&text);
        let [error] = parsed.diagnostics().as_slice() else {
            panic!("{text}: {:?}", parsed.diagnostics());
        };
        assert_eq!(error.kind, DiagnosticKind::ExpectedStructBodyStart);
        let module = parsed.module();
        let missing = common::first_struct(&module);
        assert!(!missing.is_unit());
        assert!(missing.field_list().is_none());
        let Required::Missing { at } = missing.data().form else {
            panic!("expected a missing body");
        };
        assert_eq!(at as usize, text.len() - next.len());
        assert_eq!(module.items().count(), if next.is_empty() { 1 } else { 2 });
        if !next.is_empty() {
            let Some(ItemView::StructDef(item)) = module.items().nth(1) else {
                panic!("lost following struct");
            };
            assert!(item.is_unit());
            assert_eq!(
                common::grammar_text(NodeRef::from(item)),
                "#[tag]pubvaluestructNext;"
            );
        }
    }
}

#[test]
fn struct_recovery_respects_enclosing_braces_and_item_boundaries() {
    for (prefix, diagnostic, field_count) in [
        (
            "mod m { struct Broken }",
            DiagnosticKind::ExpectedStructBodyStart,
            None,
        ),
        (
            "struct Broken<T> where T: Read,",
            DiagnosticKind::ExpectedStructBodyStart,
            None,
        ),
        ("struct Broken {", DiagnosticKind::ExpectedBlockEnd, Some(0)),
        (
            "struct Broken { val x: i32,",
            DiagnosticKind::ExpectedBlockEnd,
            Some(1),
        ),
        (
            "struct Broken pub val x: i32 }",
            DiagnosticKind::ExpectedStructBodyStart,
            Some(1),
        ),
    ] {
        let text = format!("{prefix}\nfn next() {{}}");
        let parsed = common::parse(&text);
        let [error] = parsed.diagnostics().as_slice() else {
            panic!("{text}: {:?}", parsed.diagnostics());
        };
        assert_eq!(error.kind, diagnostic);
        let module = parsed.module();
        let items = module.items().collect::<Vec<_>>();
        let [_, ItemView::FnDef(next)] = items.as_slice() else {
            panic!("lost following function: {text}");
        };
        assert_eq!(next.name_text().as_deref(), Some("next"));
        let record = NodeRef::ModuleBody(module.body())
            .descendants()
            .find_map(|node| match node {
                NodeRef::StructDef(record) => Some(record),
                _ => None,
            })
            .expect("recovered struct");
        assert!(!record.is_unit());
        assert_eq!(
            record.field_list().map(|list| list.fields().count()),
            field_count
        );
        if let Some(list) = record.field_list() {
            assert_eq!(
                list.data().open.as_ref().is_none(),
                diagnostic == DiagnosticKind::ExpectedStructBodyStart
            );
            assert_eq!(
                list.data().close.as_ref().is_none(),
                diagnostic == DiagnosticKind::ExpectedBlockEnd
            );
            if let Some(field) = list.fields().next() {
                assert_eq!(field.name_text().as_deref(), Some("x"));
            }
        }
    }
}

#[test]
fn incomplete_struct_types_and_bounds_leave_the_next_item_intact() {
    for (prefix, expected) in [
        ("struct Broken { val", DiagnosticKind::ExpectedFieldName),
        ("struct Broken { val x:", DiagnosticKind::ExpectedType),
        ("struct Broken { val x: Vec<", DiagnosticKind::ExpectedType),
        ("struct Broken<T: Read +", DiagnosticKind::ExpectedPath),
        (
            "struct Broken<T> where T: Read +",
            DiagnosticKind::ExpectedPath,
        ),
    ] {
        for next in ["host struct Next;", "value struct Next;", "fn next() {}"] {
            let text = format!("{prefix}\n{next}");
            let parsed = common::parse(&text);
            let module = parsed.module();
            let items = module.items().collect::<Vec<_>>();
            let [ItemView::StructDef(broken), following] = items.as_slice() else {
                panic!("lost following item: {text}");
            };
            assert_eq!(broken.source_text(), prefix, "{text}");
            assert!(!broken.is_unit());
            let error = &parsed.diagnostics()[0];
            assert_eq!(error.kind, expected, "{text}");
            assert_eq!(error.span.unwrap().start, prefix.len() + 1);
            if let Some(fields) = broken.field_list() {
                let field = fields.fields().next().unwrap();
                if expected == DiagnosticKind::ExpectedFieldName {
                    assert!(field.name().is_none());
                } else {
                    assert_eq!(field.name_text().as_deref(), Some("x"));
                }
                if prefix.ends_with('<') {
                    let TypeView::Applied(ty) = field.ty().unwrap().view() else {
                        panic!("lost the outer type: {text}");
                    };
                    assert_eq!(ty.source_text(), "Vec<");
                    assert_eq!(ty.arguments().args().count(), 0);
                    assert!(matches!(
                        ty.arguments().data().close,
                        Required::Missing { .. }
                    ));
                } else {
                    assert!(field.ty().is_none());
                }
            } else {
                let bounds = if let Some(clause) = broken.where_clause() {
                    clause.predicates().next().unwrap().bounds().unwrap()
                } else {
                    let params = broken.generic_params().unwrap();
                    params.params().next().unwrap().bounds().unwrap()
                };
                assert_eq!(bounds.bounds().count(), 1);
                assert!(matches!(
                    bounds.data().rest[0].trait_ref,
                    Required::Missing { .. }
                ));
            }
            let recovered = match (next, following) {
                ("host struct Next;", ItemView::NativeTypeDef(item)) if item.is_host() => {
                    item.source_text()
                }
                ("value struct Next;", ItemView::StructDef(item))
                    if item.value_modifier_span().is_some() && item.is_unit() =>
                {
                    item.source_text()
                }
                ("fn next() {}", ItemView::FnDef(item)) if item.body().is_some() => {
                    item.source_text()
                }
                _ => panic!("wrong following declaration: {text}"),
            };
            assert_eq!(recovered, next);
        }
    }
}

#[test]
fn empty_struct_header_clauses_require_an_element_before_the_delimiter() {
    for (text, delimiter, kind) in [
        ("struct Token where;", ';', DiagnosticKind::ExpectedType),
        (
            "struct Token<>;",
            '>',
            DiagnosticKind::ExpectedGenericParameterName,
        ),
    ] {
        let parsed = common::parse(text);
        let [error] = parsed.diagnostics().as_slice() else {
            panic!("{text}: {:?}", parsed.diagnostics());
        };
        assert_eq!(error.kind, kind);
        let at = text.find(delimiter).unwrap();
        assert_eq!(error.span.unwrap().start, at);
        let module = parsed.module();
        let item = common::first_struct(&module);
        let clause = item
            .generic_params()
            .map(NodeRef::from)
            .unwrap_or_else(|| NodeRef::from(item.where_clause().unwrap()));
        assert!(clause.elements().iter().any(
            |slot| matches!(slot, ElementRef::Missing { at: anchor } if *anchor as usize == at)
        ));
        assert_eq!(item.source_text(), text);
    }
}

#[test]
fn contextual_names_and_function_types_are_not_item_boundaries() {
    let module = common::parse_ok(
        "struct S<host, value> where host: value + host, { val value: host, val host: value, val f: fn(host) -> value }",
    );
    let item = common::first_struct(&module);
    let predicate = item.where_clause().unwrap().predicates().next().unwrap();
    assert!(
        predicate
            .bounds()
            .unwrap()
            .bounds()
            .map(|bound| bound.source_text())
            .eq(["value", "host"])
    );
    assert!(
        item.field_list()
            .unwrap()
            .fields()
            .map(|field| field.ty().unwrap().source_text())
            .eq(["host", "value", "fn(host) -> value"])
    );
}

#[test]
fn parses_struct_definition_with_fields() {
    let module = common::parse_ok(
        "#[tag] pub(crate) value /* gap */ struct Player { val value: i32, pub var name: string }",
    );

    let struct_def = common::first_struct(&module);

    assert_eq!(struct_def.visibility(), VisibilityKind::PublicCrate);
    let modifier = struct_def.value_modifier_span().unwrap();
    assert_eq!(modifier.start, module.text().find("value").unwrap());
    assert_eq!(&module.text()[modifier.start..modifier.end], "value");
    assert_eq!(
        common::grammar_text(NodeRef::from(struct_def)),
        "#[tag]pub(crate)valuestructPlayer{valvalue:i32,pubvarname:string}"
    );
    assert_eq!(struct_def.name_text().as_deref(), Some("Player"));

    let field_list = struct_def.field_list().expect("expected field list");
    let fields: Vec<_> = field_list.fields().collect();

    assert_eq!(fields.len(), 2);
    assert!(fields[0].is_val());
    assert_eq!(fields[0].name_text().as_deref(), Some("value"));
    assert_eq!(
        fields[0].ty().and_then(common::type_name).as_deref(),
        Some("i32")
    );
    assert!(fields[1].is_var());
    assert_eq!(fields[1].name_text().as_deref(), Some("name"));
    assert_eq!(
        fields[1].ty().and_then(common::type_name).as_deref(),
        Some("string")
    );
}

#[test]
fn parses_enum_definition_with_variants() {
    let module = common::parse_ok("enum Color { Red, Green, Blue }");

    let enum_def = common::first_enum(&module);

    assert_eq!(enum_def.name_text().as_deref(), Some("Color"));

    let variant_list = enum_def.variant_list().expect("expected variant list");
    let variants: Vec<_> = variant_list.variants().collect();

    assert_eq!(variants.len(), 3);
    assert_eq!(variants[0].name_text().as_deref(), Some("Red"));
    assert_eq!(variants[1].name_text().as_deref(), Some("Green"));
    assert_eq!(variants[2].name_text().as_deref(), Some("Blue"));
}

#[test]
fn parses_public_const_item() {
    let module = common::parse_ok("pub const VERSION: i32 = 1;");
    let const_def = common::first_const(&module);

    assert!(const_def.visibility() == VisibilityKind::Public);
    assert_eq!(const_def.name_text().as_deref(), Some("VERSION"));
    assert_eq!(
        const_def.ty().and_then(common::type_name).as_deref(),
        Some("i32")
    );
    assert!(const_def.initializer().is_some());
}
