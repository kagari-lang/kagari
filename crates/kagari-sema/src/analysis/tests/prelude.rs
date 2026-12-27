use crate::db::SemanticDb;
use crate::tests::{authored_sources, with_standard_sources};
use crate::{declarations::DeclarationId, typeck::table::CallTarget};
use kagari_base::identity::{DefinitionKind, ModuleIdentity};
use kagari_hir::hir::expr::ExprKind;
use kagari_source::{
    diagnostic::DiagnosticKind,
    source::SourceFile,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

#[test]
fn selected_ordinary_calls_follow_edited_source_and_signatures() {
    let text = "fn first() -> i32 { 1 } fn answer(x: i32) -> String { \"ok\" } fn keep() -> String { answer(7) }";
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("cache.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let headers = db
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let DeclarationId::Definition(owner) = &headers
        .module(file)
        .unwrap()
        .declarations()
        .iter()
        .find(|d| d.name == "keep")
        .unwrap()
        .id
    else {
        panic!("function");
    };
    let old_project = db
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let old = old_project
        .module_by_identity((owner).module())
        .expect("selected module")
        .body(owner, &Default::default())
        .unwrap()
        .unwrap();
    assert!(old.diagnostics().is_empty());
    let old_call = old
        .lowered()
        .module
        .nodes
        .expressions()
        .find(|(id, _)| old.type_table().call_resolution(*id).is_some())
        .unwrap()
        .0;
    let edited = text.replace("{ 1 }", "{ val n = 2; n }");
    sources
        .set("cache.kgr", edited.clone(), SourceLayer::Overlay)
        .unwrap();
    let current_project = db
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let current = current_project
        .module_by_identity((owner).module())
        .expect("selected module")
        .body(owner, &Default::default())
        .unwrap()
        .unwrap();
    assert!(current.type_table().call_resolution(old_call).is_none());
    let owner_path = owner.clone();
    let mut fresh_database = SemanticDb::default();
    let fresh_headers = fresh_database
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let fresh_owner = fresh_headers
        .module(file)
        .unwrap()
        .declarations()
        .canonical_source_name(&owner_path)
        .unwrap();
    let fresh_project = fresh_database
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let fresh = fresh_project
        .module_by_identity((fresh_owner).module())
        .expect("selected module")
        .body(fresh_owner, &Default::default())
        .unwrap()
        .unwrap();
    current.type_table().assert_same_source_facts(
        fresh.type_table(),
        current.lowered().module.nodes.arena(),
        fresh.lowered().module.nodes.arena(),
    );
    sources
        .set(
            "cache.kgr",
            edited.replace("-> String { \"ok\" }", "-> i32 { x }"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let changed_project = db
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let changed = changed_project
        .module_by_identity((owner).module())
        .expect("selected module")
        .body(owner, &Default::default())
        .unwrap()
        .unwrap();
    assert!(matches!(changed.diagnostics(), [diagnostic] if matches!(
        diagnostic.kind, DiagnosticKind::ReturnTypeMismatch { .. }
    )));
    let answer = old
        .lowered()
        .module
        .headers
        .functions
        .iter()
        .find(|function| function.name == "answer")
        .unwrap();
    let old_resolution = old.type_table().call_resolution(old_call).unwrap();
    assert_eq!(old_resolution.target, CallTarget::Function(answer.id));
    assert_eq!(
        old_resolution.signature.as_ref().unwrap().return_type,
        Ty::builtin(BuiltinType::String)
    );
    assert!(old.diagnostics().is_empty());
}

#[test]
fn range_projection_helpers_are_private_to_the_core_ops_owner() {
    let mut sources = SourceDatabase::default();
    sources
        .bind_module("ops.kgr", ModuleIdentity::new("client", ["ops"]).unwrap())
        .unwrap();
    let name = "range_bound";
    let file = sources
        .set(
            "ops.kgr",
            format!("use core::ops::{name} as private_start; fn {name}() -> i32 {{ 42 }} fn lower() -> i32 {{ {name}() }}"),
            SourceLayer::Base,
        )
        .unwrap();
    let mut db = SemanticDb::default();

    let snapshot = db
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let diagnostics = snapshot
        .module(file)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .diagnostics();
    assert!(
        matches!(diagnostics, [diagnostic] if matches!(&diagnostic.kind,
            DiagnosticKind::ImportNotPublic { path } if path == "core::ops::range_bound")),
        "{diagnostics:?}"
    );
}

#[test]
fn imported_native_function_with_a_former_helper_name_keeps_its_declaration() {
    let mut docs = SourceDatabase::default();
    let sources = authored_sources(
        &mut docs,
        [
            (
                "demo",
                "",
                include_str!("../../../tests/fixtures/native/former_helper.kgr"),
            ),
            (
                "app",
                "main",
                include_str!("../../../tests/fixtures/native/former_helper_client.kgr"),
            ),
        ],
        &[("app", "demo", "demo")],
    );
    let file = sources
        .files()
        .find(|file| file.module_identity().package().as_str() == "app")
        .unwrap()
        .id();
    let owner = sources
        .files()
        .find(|file| file.module_identity().package().as_str() == "demo")
        .unwrap()
        .module_identity()
        .clone();
    let snapshot = SemanticDb::default()
        .snapshot(sources, &Default::default())
        .unwrap();
    let file = snapshot.module(file).unwrap();
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        file.analyze(&Default::default()).unwrap().diagnostics()
    );
    let facts = file.analyze(&Default::default()).unwrap().facts();
    let definitions = file.declarations();
    let expected = definitions
        .member(
            definitions.source_root(&owner).unwrap(),
            DefinitionKind::Function,
            "get_field",
            0,
        )
        .unwrap();
    for (id, expr) in facts.lowered.module.nodes.expressions() {
        match expr.kind {
            ExprKind::Name { .. } => assert_eq!(
                facts
                    .imported_functions
                    .get(&facts.names.expr_resolution(id).unwrap())
                    .unwrap()
                    .declaration,
                expected.clone()
            ),
            ExprKind::Call { .. } => assert_eq!(
                facts.typed.type_table.call_resolution(id).unwrap().target,
                CallTarget::SourceFunction(expected.clone())
            ),
            _ => {}
        }
    }
}

#[test]
fn loop_body_constrains_the_iterable_item_before_integer_defaulting() {
    for (body, expected) in [
        ("for i in 1..=64 { a[i] += 1; }", BuiltinType::U64),
        ("val r = 0..3; for i in r { take(i); }", BuiltinType::I16),
        ("for i in 0..3 { val x = i; }", BuiltinType::I32),
    ] {
        let source = format!("fn take(n: i16) {{}} fn f(a: [i32]) {{ {body} }}");
        let result =
            crate::tests::analyze_with_standard(&SourceFile::new("loop.kgr", source)).unwrap();
        assert!(
            result.diagnostics().is_empty(),
            "{body}: {:?}",
            result.diagnostics()
        );
        let facts = result.facts();
        let table = facts.typed.type_table();
        let items: Vec<_> = facts
            .lowered
            .module
            .nodes
            .expressions()
            .filter_map(|(id, _)| table.iteration(id).map(|iteration| iteration.item.clone()))
            .collect();
        assert_eq!(items, [Ty::builtin(expected)], "{body}");
    }
}

#[test]
fn positions_require_u64_for_reads_and_both_assignment_forms() {
    for container in ["[i32]", "Vec<i32>"] {
        let source = format!(
            "fn check(a: {container}, i: i32, j: u64) {{
                a[0] = a[j];
                a[j] += a[2147483648];
                a[i];
                a[i] = 1;
                a[i] += 2;
            }}"
        );
        let result =
            crate::tests::analyze_with_standard(&SourceFile::new("positions.kgr", source)).unwrap();
        let errors = result.diagnostics();
        assert_eq!(errors.len(), 3, "{container}: {errors:?}");
        for error in errors {
            let message = error.kind.to_string();
            assert!(
                message.contains("expected")
                    && message.contains("`u64`")
                    && message.contains("found `i32`"),
                "{message}"
            );
        }
    }
}

#[test]
fn readonly_map_and_list_index_reads_do_not_grant_replacement() {
    for (container, key) in [("Map<i32, i32>", "i32"), ("List<i32>", "u64")] {
        let source = format!(
            "use std::collections::*; fn check(a: {container}, k: {key}) {{
                val value: i32 = a[k]; a[k] = value; a[k] += 1;
            }}"
        );
        let result =
            crate::tests::analyze_with_standard(&SourceFile::new("index.kgr", source)).unwrap();
        let errors = result.diagnostics();
        assert_eq!(errors.len(), 2, "{container}: {errors:?}");
        for error in errors {
            assert!(
                matches!(&error.kind, DiagnosticKind::InvalidAssignmentTarget { reason }
                if reason == "indexed assignment requires an applicable write operation"),
                "{error:?}"
            );
        }
    }
}

#[test]
fn indexed_replacement_requires_the_selected_key_and_output() {
    let text = include_str!("../../../tests/fixtures/typeck/index-replacement.kgr");
    let analysis =
        crate::tests::analyze_with_standard(&SourceFile::new("index.kgr", text)).unwrap();
    let errors = analysis.diagnostics();
    assert_eq!(errors.len(), 2, "{errors:?}");
    for error in errors {
        let span = error.span.unwrap();
        let site = &text[span.start..span.end];
        match &error.kind {
            DiagnosticKind::InvalidAssignmentTarget { reason } => {
                assert_eq!(site, "bag[0]");
                assert_eq!(
                    reason,
                    "indexed assignment requires an applicable write operation"
                );
            }
            DiagnosticKind::InvalidTraitImpl {
                trait_name, reason, ..
            } => {
                assert!(site.starts_with("impl IndexSet<i32, i32>"));
                assert_eq!(trait_name, "IndexSet");
                assert!(reason.contains("required supertrait `Index<i32, Output = i32>`"));
            }
            _ => panic!("{error:?}"),
        }
    }
}

#[test]
fn partial_index_errors_do_not_hide_known_noninteger_index_types() {
    for (body, invalid) in [("values[(1, missing)];", true), ("values[missing];", false)] {
        let analysis = crate::tests::analyze_with_standard(&SourceFile::new(
            "partial-index.kgr",
            format!("fn bad(values: Vec<i32>) {{ {body} }} fn good() -> i32 {{ 42 }}"),
        ))
        .expect("installed declaration analysis");
        assert_eq!(
            analysis.diagnostics().len(),
            1 + usize::from(invalid),
            "{body}: {:?}",
            analysis.diagnostics()
        );
        assert_eq!(
            analysis
                .diagnostics()
                .iter()
                .any(|d| matches!(d.kind, DiagnosticKind::InvalidIndexTarget { .. })),
            invalid,
            "{body}"
        );
        assert!(analysis.into_codegen().is_err());
    }
}

#[test]
fn selected_standard_variants_and_propagation_match_fresh_facts_after_an_edit() {
    let text = "fn first()->i32 { 1 } fn keep(x: Option<i32>)->Option<i32> { val y = Some(x?); match y { Some(n) => Some(n), None => None, } }";
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("cache.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let headers = db
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let DeclarationId::Definition(owner) = &headers
        .module(file)
        .unwrap()
        .declarations()
        .iter()
        .find(|d| d.name == "keep")
        .unwrap()
        .id
    else {
        panic!("function");
    };
    let old_project = db
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let old = old_project
        .module_by_identity((owner).module())
        .expect("selected module")
        .body(owner, &Default::default())
        .unwrap()
        .unwrap();
    assert!(old.diagnostics().is_empty(), "{:?}", old.diagnostics());
    sources
        .set(
            "cache.kgr",
            text.replace("{ 1 }", "{ val n = 2; n }"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let current_project = db
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let current = current_project
        .module_by_identity((owner).module())
        .expect("selected module")
        .body(owner, &Default::default())
        .unwrap()
        .unwrap();
    let owner_path = owner.clone();
    let mut fresh_database = SemanticDb::default();
    let fresh_headers = fresh_database
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let fresh_owner = fresh_headers
        .module(file)
        .unwrap()
        .declarations()
        .canonical_source_name(&owner_path)
        .unwrap();
    let fresh_project = fresh_database
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let fresh = fresh_project
        .module_by_identity((fresh_owner).module())
        .expect("selected module")
        .body(fresh_owner, &Default::default())
        .unwrap()
        .unwrap();
    current.type_table().assert_same_source_facts(
        fresh.type_table(),
        current.lowered().module.nodes.arena(),
        fresh.lowered().module.nodes.arena(),
    );
}
