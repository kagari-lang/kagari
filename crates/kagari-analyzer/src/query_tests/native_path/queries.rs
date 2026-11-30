use super::{
    ITEM, LEFT, OTHER_ITEM, assert_field_at, inputs, insert_client, insert_left, insert_right,
    item_id, left_method,
};
use crate::{
    AnalyzerQueries,
    query_tests::{fixture_module, set_fixture},
};
use kagari_common::span::Span;
use kagari_hir::{
    analysis::AnalysisDatabase, declarations::DeclarationId, hir::expr::ExprKind,
    semantic::signatures::FunctionImplementation, types::TypeId,
};
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::scalar::BuiltinType;

#[test]
fn host_methods_keep_checked_receiver_targets_and_offline_documentation() {
    const PROVIDER: &str = include_str!("../../../tests/fixtures/host-method.kgr");
    let method = left_method("add");
    for argument in ["2", "true", "", "2, 3"] {
        let text = format!("use left as api; fn main() -> i32 {{ api::make().add({argument}) }}");
        let mut sources = SourceDatabase::default();
        let root = insert_client(&mut sources, "method.kgr", &text);
        let provider = insert_left(&mut sources, PROVIDER);
        let mut db = AnalysisDatabase::default();
        let snapshot = db.snapshot(inputs(&sources), &Default::default()).unwrap();
        let file = snapshot.file(root).unwrap();
        assert_eq!(
            file.result().diagnostics().is_empty(),
            argument == "2",
            "{:?}",
            file.result().diagnostics()
        );
        let offset = text.find("add(").unwrap();
        let target = file.queries().source_function_at(offset).unwrap();
        assert_eq!(
            target.signature.implementation,
            FunctionImplementation::Native(Default::default())
        );
        let identity = file.definitions().lookup(&method).unwrap();
        assert_eq!(target.declaration, identity);
        assert_eq!(target.signature.params.len(), 2);
        let start = PROVIDER.find("fn add(").unwrap() + "fn ".len();
        assert_eq!(
            target.site.source_location(),
            snapshot
                .source(provider)
                .unwrap()
                .span(Span::new(start, start + "add".len()))
        );
        assert_eq!(
            file.queries()
                .source_function_at(text.find(".add(").unwrap()),
            None
        );
        assert_eq!(
            file.queries()
                .source_function_at(text.find("make()").unwrap())
                .unwrap()
                .signature
                .name,
            "make"
        );
        if argument.is_empty() {
            assert!(file.result().diagnostics().iter().any(|d| matches!(
                d.kind,
                DiagnosticKind::CallArityMismatch {
                    expected: 1,
                    found: 0,
                    ..
                }
            )));
        }
        assert_eq!(
            snapshot
                .queries()
                .documentation_at(root, offset)
                .unwrap()
                .documentation,
            "Add to the host counter"
        );
        let signature = file.queries().call_signature_at(offset).unwrap();
        assert_eq!(signature.declaration, DeclarationId::Definition(identity));
        assert_eq!(
            signature.parameters,
            [("amount".into(), TypeId::Builtin(BuiltinType::I32))]
        );
        assert_eq!(signature.result, TypeId::Builtin(BuiltinType::I32));
        assert_eq!(
            target.signature.params[0].ty,
            TypeId::Host(item_id(file, "left"))
        );
        assert_eq!(
            snapshot.check_program(root, &Default::default()).is_ok(),
            argument == "2"
        );
    }
}

#[test]
fn host_types_resolve_through_facades_and_keep_revision_owned_query_facts() {
    let mut sources = SourceDatabase::default();
    set_fixture(
        &mut sources,
        "facade.kgr",
        fixture_module("pkg", &["facade"]),
        include_str!("../../../tests/fixtures/host-facade.kgr"),
    );
    let text = include_str!("../../../tests/fixtures/host-facade-types.kgr");
    let root = insert_client(&mut sources, "root.kgr", text);
    let provider = insert_left(&mut sources, ITEM);
    insert_right(&mut sources, OTHER_ITEM);
    let mut db = AnalysisDatabase::default();

    let old = db.snapshot(inputs(&sources), &Default::default()).unwrap();
    let file = old.file(root).unwrap();
    assert!(
        file.result().diagnostics().is_empty(),
        "{:?}",
        file.result().diagnostics()
    );
    old.check_program(root, &Default::default()).unwrap();
    let id = item_id(file, "left");
    for spelling in ["Object as Item", "facade::Object", "api::Item", "Item ="] {
        assert_eq!(
            old.queries()
                .definition_at(
                    root,
                    text.find(spelling).unwrap()
                        + match spelling {
                            "facade::Object" => "facade::".len(),
                            "api::Item" => "api::".len(),
                            _ => 0,
                        },
                )
                .unwrap_or_else(|| panic!("missing declaration for {spelling}"))
                .id,
            DeclarationId::Definition(id),
            "{spelling}"
        );
    }
    sources
        .set(
            LEFT,
            include_str!("../../../tests/fixtures/host-item-updated.kgr").into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let new = db.snapshot(inputs(&sources), &Default::default()).unwrap();
    let current = new.file(root).unwrap();
    let make = text.find("left::make()").unwrap();
    assert!(
        current.result().diagnostics().iter().any(|diagnostic| {
            matches!(
                diagnostic.kind,
                DiagnosticKind::AssignmentTypeMismatch { .. }
            ) && diagnostic.span == Some(Span::new(make, make + "left::make()".len()))
        }),
        "{:?}",
        current.result().diagnostics()
    );
    let offset = text.find("facade::Object").unwrap() + "facade::".len();
    let qualifier = text.find("facade::Object").unwrap();
    assert_eq!(
        old.source(root).unwrap().revision(),
        new.source(root).unwrap().revision()
    );
    assert_ne!(
        old.source(provider).unwrap().revision(),
        new.source(provider).unwrap().revision()
    );
    for snapshot in [&old, &new] {
        let file = snapshot.file(root).unwrap();
        let signature = snapshot.signature_snapshot().file(root).unwrap();
        let item = item_id(file, "left");
        assert_eq!(file.queries().type_at(offset), Some(TypeId::Host(item)));
        let core = text.find("core::future::Future").unwrap();
        let future = core + "core::future::".len();
        let Some(TypeId::NativeObject(storage)) = file.queries().type_at(future) else {
            panic!("expected ordinary Native Future storage");
        };
        for (position, expected) in [
            (core, None),
            (core + "core::".len(), None),
            (future, Some(DeclarationId::Definition(storage.declaration))),
            (future + "Future".len(), None),
            (qualifier, None),
            (qualifier + "facade".len(), None),
            (offset, Some(DeclarationId::Definition(item))),
            (offset + "Object".len(), None),
        ] {
            assert_eq!(
                file.queries().definition_at(position).map(|d| &d.id),
                expected.as_ref()
            );
            assert_eq!(
                signature.queries().definition_at(position).map(|d| &d.id),
                expected.as_ref()
            );
        }
    }
    assert!(
        old.queries()
            .documentation_at(root, offset)
            .unwrap()
            .documentation
            .is_empty()
    );
    assert_eq!(
        new.queries()
            .documentation_at(root, offset)
            .unwrap()
            .documentation,
        "updated"
    );
    let actual = file.result().facts().aggregates.native_type(&id).unwrap();
    assert!(actual.is_host);
    assert_eq!(actual.declaration.id, DeclarationId::Definition(id));
    assert_eq!(actual.declaration.name, "Item");
    assert_eq!(
        file.queries().type_at(text.find("value))").unwrap()),
        Some(TypeId::Host(id))
    );
    assert_eq!(file.queries().type_at(make), Some(TypeId::Host(id)));
    assert_eq!(
        current.queries().type_at(make),
        Some(TypeId::Host(item_id(current, "right")))
    );
}

#[test]
fn erroneous_host_calls_retain_return_types_and_member_facts() {
    for call in [
        "left::make()",
        "left::make(true, 2)",
        "value.next()",
        "value.next(true, 2)",
    ] {
        let text =
            format!("fn bad(value: left::Item) -> i32 {{ {call}.score }} fn good() -> i32 {{ 7 }}");
        let mut sources = SourceDatabase::default();
        let root = insert_client(&mut sources, "recovery.kgr", &text);
        insert_left(
            &mut sources,
            include_str!("../../../tests/fixtures/host-call-recovery.kgr"),
        );
        let mut db = AnalysisDatabase::default();
        let snapshot = db.snapshot(inputs(&sources), &Default::default()).unwrap();
        let file = snapshot.file(root).unwrap();
        assert!(file.result().diagnostics().iter().any(|d| matches!(
            d.kind,
            DiagnosticKind::CallArityMismatch { expected: 1, .. }
        )));
        // The available first argument must still be checked when arity is wrong.
        if call.contains("true") {
            assert!(
                file.result().diagnostics().iter().any(|d| matches!(
                    &d.kind,
                    DiagnosticKind::ArgumentTypeMismatch { parameter_name, .. }
                        if parameter_name == "amount"
                )),
                "{:?}",
                file.result().diagnostics()
            );
        }
        let authoring_facts = file.to_unverified(&Default::default()).unwrap();
        let facts = authoring_facts.records().facts();
        let call_type = facts
            .lowered
            .module
            .nodes
            .expressions()
            .find_map(|(id, expr)| {
                matches!(expr.kind, ExprKind::Call { .. })
                    .then(|| facts.typed.type_table().expr_type(id))
                    .flatten()
            });
        assert_eq!(call_type, Some(TypeId::Host(item_id(file, "left"))));
        assert_field_at(
            file,
            text.find("score").unwrap(),
            "left",
            "score",
            false,
            TypeId::Builtin(BuiltinType::I32),
        );
        assert_eq!(file.queries().field_at(text.find(call).unwrap()), None);
        assert_eq!(file.queries().field_at(text.find(".score").unwrap()), None);

        assert_eq!(
            file.queries().type_at(text.rfind('7').unwrap()),
            Some(TypeId::Builtin(BuiltinType::I32))
        );
        assert!(snapshot.check_program(root, &Default::default()).is_err());
    }
}

#[test]
fn host_type_rules_preserve_value_namespaces_and_neighbor_functions() {
    for (source, valid) in [
        (
            "use right::Item; fn bad(value: Item) -> i32 { left::take(value) }",
            false,
        ),
        (
            "use left::Item; fn bad(a: Item, b: Item) -> bool { a == b }",
            false,
        ),
        ("use left::Item; fn bad() { val value = Item {}; }", false),
        ("use left::Item; fn bad(value: Item<i32>) {}", false),
        ("fn left() {} fn accept(value: left::Item) {}", true),
        ("use missing as left; fn bad(value: left::Item) {}", false),
        ("fn bad(value: left::Item) { value. }", false),
    ] {
        let mut sources = SourceDatabase::default();
        let text = format!("{source} fn good() -> i32 {{ 7 }}");
        let root = insert_client(&mut sources, "root.kgr", &text);
        insert_left(&mut sources, ITEM);
        insert_right(&mut sources, OTHER_ITEM);
        let mut db = AnalysisDatabase::default();
        let snapshot = db.snapshot(inputs(&sources), &Default::default()).unwrap();
        let file = snapshot.file(root).unwrap();
        assert_eq!(
            file.result().diagnostics().is_empty(),
            valid,
            "{source}: {:?}",
            file.result().diagnostics()
        );
        if let Some(offset) = text.find("value.") {
            assert_eq!(
                file.queries().member_receiver_type(offset + "value.".len()),
                Some(TypeId::Host(item_id(file, "left")))
            );
        }
        if let Some(offset) = text.find("Item<i32>") {
            assert_eq!(
                file.queries().definition_at(offset).unwrap().id,
                DeclarationId::Definition(item_id(file, "left"))
            );
        }
        assert_eq!(
            file.queries().type_at(text.rfind('7').unwrap()),
            Some(TypeId::Builtin(BuiltinType::I32))
        );
        assert_eq!(
            snapshot.check_program(root, &Default::default()).is_ok(),
            valid
        );
    }
}
