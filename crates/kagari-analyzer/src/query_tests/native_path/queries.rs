use super::{
    ITEM, LEFT, OTHER_ITEM, assert_field_at, inputs, insert_client, insert_left, insert_right,
    item_id, left_method,
};
use crate::file::FileQueries;
use crate::{
    AnalyzerQueries,
    query_tests::{fixture_module, set_fixture},
};
use kagari_base::span::Span;
use kagari_hir::hir::expr::ExprKind;
use kagari_sema::{
    db::SemanticDb, declarations::DeclarationId, semantic::signatures::FunctionImplementation,
};
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

#[test]
fn host_methods_keep_checked_receiver_targets_and_offline_documentation() {
    const PROVIDER: &str = include_str!("../../../tests/fixtures/host-method.kgr");
    let method = left_method("add");
    for argument in ["2", "true", "", "2, 3"] {
        let text = format!("use left as api; fn main() -> i32 {{ api::make().add({argument}) }}");
        let mut sources = SourceDatabase::default();
        let root = insert_client(&mut sources, "method.kgr", &text);
        let provider = insert_left(&mut sources, PROVIDER);
        let mut db = SemanticDb::default();
        let snapshot = db.snapshot(inputs(&sources), &Default::default()).unwrap();
        let file = snapshot.module(root).unwrap();
        assert_eq!(
            file.analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .is_empty(),
            argument == "2",
            "{:?}",
            file.analyze(&Default::default()).unwrap().diagnostics()
        );
        let offset = text.find("add(").unwrap();
        let target = FileQueries::new(file, &Default::default())
            .unwrap()
            .source_function_at(offset)
            .unwrap();
        assert_eq!(
            target.signature.implementation,
            FunctionImplementation::Native
        );
        assert_eq!(target.declaration, &method);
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
            FileQueries::new(file, &Default::default())
                .unwrap()
                .source_function_at(text.find(".add(").unwrap()),
            None
        );
        assert_eq!(
            FileQueries::new(file, &Default::default())
                .unwrap()
                .source_function_at(text.find("make()").unwrap())
                .unwrap()
                .signature
                .name,
            "make"
        );
        if argument.is_empty() {
            assert!(
                file.analyze(&Default::default())
                    .unwrap()
                    .diagnostics()
                    .iter()
                    .any(|d| matches!(
                        d.kind,
                        DiagnosticKind::CallArityMismatch {
                            expected: 1,
                            found: 0,
                            ..
                        }
                    ))
            );
        }
        assert_eq!(
            snapshot
                .queries()
                .documentation_at(root, offset, &Default::default())
                .unwrap()
                .unwrap()
                .documentation,
            "Add to the host counter"
        );
        let signature = FileQueries::new(file, &Default::default())
            .unwrap()
            .call_signature_at(offset)
            .unwrap();
        assert_eq!(
            signature.declaration,
            DeclarationId::Definition(method.clone())
        );
        assert_eq!(
            signature.parameters,
            [("amount".into(), Ty::builtin(BuiltinType::I32))]
        );
        assert_eq!(signature.result, Ty::builtin(BuiltinType::I32));
        assert_eq!(target.signature.params[0].ty, Ty::host(item_id("left")));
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
    let mut db = SemanticDb::default();

    let old = db.snapshot(inputs(&sources), &Default::default()).unwrap();
    let file = old.module(root).unwrap();
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        file.analyze(&Default::default()).unwrap().diagnostics()
    );
    old.check_program(root, &Default::default()).unwrap();
    let id = item_id("left");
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
                    &Default::default(),
                )
                .unwrap()
                .unwrap_or_else(|| panic!("missing declaration for {spelling}"))
                .id,
            DeclarationId::Definition(id.clone()),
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
    let current = new.module(root).unwrap();
    let make = text.find("left::make()").unwrap();
    assert!(
        current
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .any(|diagnostic| {
                matches!(
                    diagnostic.kind,
                    DiagnosticKind::AssignmentTypeMismatch { .. }
                ) && diagnostic.span == Some(Span::new(make, make + "left::make()".len()))
            }),
        "{:?}",
        current.analyze(&Default::default()).unwrap().diagnostics()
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
    let core = text.find("core::future::Future").unwrap();
    let future = core + "core::future::".len();
    for snapshot in [&old, &new] {
        let file = snapshot.module(root).unwrap();
        let signature = snapshot.module(root).unwrap();
        let item = item_id("left");
        assert_eq!(
            FileQueries::new(file, &Default::default())
                .unwrap()
                .type_at(offset),
            Some(Ty::host(item.clone()))
        );
        let Some(TyKind::NativeObject(storage)) = (FileQueries::new(file, &Default::default())
            .unwrap()
            .type_at(future))
        .map(Ty::into_kind) else {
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
                FileQueries::new(file, &Default::default())
                    .unwrap()
                    .definition_at(position)
                    .map(|d| &d.id),
                expected.as_ref()
            );
            assert_eq!(
                FileQueries::new(signature, &Default::default())
                    .unwrap()
                    .definition_at(position)
                    .map(|d| &d.id),
                expected.as_ref()
            );
        }
    }
    for (snapshot, documentation) in [(&old, ""), (&new, "updated")] {
        let docs = snapshot
            .queries()
            .documentation_at(root, offset, &Default::default())
            .unwrap()
            .unwrap();
        assert_eq!(docs.documentation, documentation);
        assert_eq!(docs.written_signature, "pub host struct Item;");
    }
    assert_eq!(
        old.queries()
            .documentation_at(root, future, &Default::default())
            .unwrap()
            .unwrap()
            .written_signature,
        "pub native struct Future<T>;"
    );
    let actual = file
        .analyze(&Default::default())
        .unwrap()
        .facts()
        .aggregates
        .native_type(&id)
        .unwrap();
    assert!(actual.is_host);
    assert_eq!(actual.declaration.id, DeclarationId::Definition(id.clone()));
    assert_eq!(actual.declaration.name, "Item");
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .type_at(text.find("value))").unwrap()),
        Some(Ty::host(id.clone()))
    );
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .type_at(make),
        Some(Ty::host(id))
    );
    assert_eq!(
        FileQueries::new(current, &Default::default())
            .unwrap()
            .type_at(make),
        Some(Ty::host(item_id("right")))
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
        let mut db = SemanticDb::default();
        let snapshot = db.snapshot(inputs(&sources), &Default::default()).unwrap();
        let file = snapshot.module(root).unwrap();
        assert!(
            file.analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .iter()
                .any(|d| matches!(
                    d.kind,
                    DiagnosticKind::CallArityMismatch { expected: 1, .. }
                ))
        );
        // The available first argument must still be checked when arity is wrong.
        if call.contains("true") {
            assert!(
                file.analyze(&Default::default())
                    .unwrap()
                    .diagnostics()
                    .iter()
                    .any(|d| matches!(
                        &d.kind,
                        DiagnosticKind::ArgumentTypeMismatch { parameter_name, .. }
                            if parameter_name == "amount"
                    )),
                "{:?}",
                file.analyze(&Default::default()).unwrap().diagnostics()
            );
        }
        let facts = file.analyze(&Default::default()).unwrap().facts();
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
        assert_eq!(call_type, Some(Ty::host(item_id("left"))));
        assert_field_at(
            file,
            text.find("score").unwrap(),
            "left",
            "score",
            false,
            Ty::builtin(BuiltinType::I32),
        );
        assert_eq!(
            FileQueries::new(file, &Default::default())
                .unwrap()
                .field_at(text.find(call).unwrap()),
            None
        );
        assert_eq!(
            FileQueries::new(file, &Default::default())
                .unwrap()
                .field_at(text.find(".score").unwrap()),
            None
        );

        assert_eq!(
            FileQueries::new(file, &Default::default())
                .unwrap()
                .type_at(text.rfind('7').unwrap()),
            Some(Ty::builtin(BuiltinType::I32))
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
        let mut db = SemanticDb::default();
        let snapshot = db.snapshot(inputs(&sources), &Default::default()).unwrap();
        let file = snapshot.module(root).unwrap();
        assert_eq!(
            file.analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .is_empty(),
            valid,
            "{source}: {:?}",
            file.analyze(&Default::default()).unwrap().diagnostics()
        );
        if let Some(offset) = text.find("value.") {
            assert_eq!(
                FileQueries::new(file, &Default::default())
                    .unwrap()
                    .member_receiver_type(offset + "value.".len()),
                Some(Ty::host(item_id("left")))
            );
        }
        if let Some(offset) = text.find("Item<i32>") {
            assert_eq!(
                FileQueries::new(file, &Default::default())
                    .unwrap()
                    .definition_at(offset)
                    .unwrap()
                    .id,
                DeclarationId::Definition(item_id("left"))
            );
        }
        assert_eq!(
            FileQueries::new(file, &Default::default())
                .unwrap()
                .type_at(text.rfind('7').unwrap()),
            Some(Ty::builtin(BuiltinType::I32))
        );
        assert_eq!(
            snapshot.check_program(root, &Default::default()).is_ok(),
            valid
        );
    }
}
