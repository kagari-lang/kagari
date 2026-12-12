use crate::db::SemanticDb;
use crate::tests::analyze_with_standard;
use crate::{
    AnalysisResult, AnalyzedModule, analysis::eligibility::BodyEligibility,
    declarations::DeclarationId, resolver::resolved::ResolvedName,
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity};
use kagari_hir::hir::{
    expr::ExprKind,
    ids::{BodyOwner, HirOwner},
    item::Item,
};
use kagari_source::{
    diagnostic::DiagnosticKind,
    identity::FileId,
    source::SourceFile,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::ty::{Ty, TyKind};

fn analyze(text: &str) -> AnalysisResult<AnalyzedModule> {
    analyze_with_standard(&SourceFile::new("static.kgr", text)).unwrap()
}

fn insert(sources: &mut SourceDatabase, name: &str, text: &str) -> FileId {
    let path = format!("mem://{name}");
    sources
        .bind_module(&path, ModuleIdentity::new("pkg", name.split("::")).unwrap())
        .unwrap();
    sources.set(&path, text.into(), SourceLayer::Base).unwrap()
}

#[test]
fn runtime_static_initializers_have_distinct_owners_and_ordinary_inference() {
    let text = include_str!("../../../tests/fixtures/analysis/statics/runtime_initializers.kgr");
    let result = analyze(text);
    assert!(
        result.diagnostics().is_empty(),
        "{:?}",
        result.diagnostics()
    );
    let facts = result.facts();
    let module = &facts.lowered.module;
    assert_eq!(module.headers.statics.len(), 4);
    assert_eq!(facts.typed.const_values.len(), 1);
    for item in &module.headers.statics {
        let owner = BodyOwner::Static(item.id);
        let initializer = module.static_initializer(item.id);
        assert_eq!(initializer.owner(), HirOwner::Body(owner));
        assert_eq!(item.ty.unwrap().owner(), HirOwner::Declaration);
        assert!(
            facts
                .typed
                .type_table
                .expr_type(initializer)
                .unwrap()
                .is_concrete()
        );
        assert_eq!(
            facts.typed.signatures.statics()[&item.id],
            facts.signatures.facts().statics()[&item.id]
        );
        assert!(module.headers.items.contains(&Item::Static(item.id)));
        let declaration = facts
            .declarations
            .target(ResolvedName::Static(item.id))
            .unwrap();
        let DeclarationId::Definition(id) = &declaration.id else {
            panic!("static definition")
        };
        assert_eq!(id.kind(), Some(DefinitionKind::Static));
    }
    let captures: Vec<_> = module
        .nodes
        .expressions()
        .filter_map(|(id, expression)| {
            let ExprKind::Closure { body, params, .. } = expression.kind else {
                return None;
            };
            assert_eq!(body.owner(), id.owner());
            for param in params.iter() {
                assert_eq!(param.local.owner(), id.owner());
            }
            Some(facts.names.closure_captures(id))
        })
        .collect();
    assert_eq!(captures.len(), 2);
    assert!(captures[0].is_empty());
    assert!(matches!(captures[1].as_slice(), [ResolvedName::Local(_)]));
}

#[test]
fn local_statics_follow_named_owners_without_capturing_frames() {
    let result = analyze(include_str!(
        "../../../tests/fixtures/analysis/statics/local_owners.kgr"
    ));
    assert!(
        result.diagnostics().is_empty(),
        "{:?}",
        result.diagnostics()
    );
    let facts = result.facts();
    let module = &facts.lowered.module;
    assert_eq!(module.headers.statics.len(), 3);
    for item in &module.headers.statics {
        let owner = item.owner.expect("function-local static");
        assert!(!module.headers.items.contains(&Item::Static(item.id)));
        let declaration = facts
            .declarations
            .definition(ResolvedName::Static(item.id))
            .unwrap();
        assert_eq!(
            declaration.parent(),
            facts.declarations.definition(ResolvedName::Function(owner))
        );
        assert_eq!(item.ty.unwrap().owner(), HirOwner::Declaration);
        let root = module.static_initializer(item.id);
        assert_eq!(root.owner(), HirOwner::Body(BodyOwner::Static(item.id)));
    }
    let initial = module.headers.statics[0].id;
    let local = module.headers.statics[1].id;
    assert_eq!(
        facts
            .names
            .expr_resolution(module.static_initializer(local)),
        Some(ResolvedName::Static(initial))
    );
    let closure = module
        .nodes
        .expressions()
        .find(|(_, expression)| matches!(expression.kind, ExprKind::Closure { .. }))
        .unwrap()
        .0;
    assert!(facts.names.closure_captures(closure).is_empty());
    assert!(result.into_codegen().is_ok());
}

#[test]
fn static_cycles_and_runtime_traps_are_checked_without_const_evaluation() {
    let result = analyze(include_str!(
        "../../../tests/fixtures/analysis/statics/cycles_and_runtime_traps.kgr"
    ));
    assert!(
        result.diagnostics().is_empty(),
        "{:?}",
        result.diagnostics()
    );
    assert!(result.facts().typed.const_values.is_empty());
    let forbidden = analyze("static val state: i32 = 1; const BAD: i32 = state;");
    assert!(
        forbidden
            .diagnostics()
            .iter()
            .any(|d| matches!(d.kind, DiagnosticKind::InvalidConstInitializer { .. }))
    );
}

#[test]
fn static_annotations_initializers_and_rebinding_are_fully_checked() {
    for (text, expected) in [
        (
            "static val x: i32 = true;",
            "KG_TYPE_ASSIGNMENT_TYPE_MISMATCH",
        ),
        ("static var x: Missing = 1;", "KG_TYPE_UNKNOWN_ANNOTATION"),
        ("static val x: _ = 1;", "KG_TYPE_UNKNOWN_ANNOTATION"),
        (
            "struct Box<T> { val x: T } static val x: Box = Box { x: 1 };",
            "KG_TYPE_UNKNOWN_ANNOTATION",
        ),
        (
            "static val x: i32 = 1; fn bad() { x = 2; }",
            "KG_TYPE_INVALID_ASSIGNMENT_TARGET",
        ),
        (
            "static var x: i32 = 1; fn bad() { x = true; }",
            "KG_TYPE_ASSIGNMENT_TYPE_MISMATCH",
        ),
        ("static val x: i32 = missing();", "KG_RESOLVE_UNKNOWN_NAME"),
        (
            "fn f(x: i32) { static val s: i32 = x; }",
            "KG_RESOLVE_UNKNOWN_NAME",
        ),
        (
            "fn f<T>() { static val s: T = 1; }",
            "KG_TYPE_UNKNOWN_ANNOTATION",
        ),
        (
            "fn f() -> i32 { { static var x: i32 = 1; } x }",
            "KG_RESOLVE_UNKNOWN_NAME",
        ),
        (
            "fn f() { static val s: i32 = 1; { static var s: i32 = 2; } }",
            "KG_RESOLVE_DUPLICATE_DECLARATION",
        ),
    ] {
        let result = analyze(text);
        assert!(result.clone().into_codegen().is_err(), "accepted {text}");
        assert!(
            result
                .diagnostics()
                .iter()
                .any(|d| d.kind.code() == expected),
            "{text}: {:?}",
            result.diagnostics()
        );
    }
    for text in [
        "static val x = 1;",
        "static val x: i32;",
        "static val x: i32 = ;",
    ] {
        assert!(analyze(text).into_codegen().is_err(), "accepted {text}");
    }
}

#[test]
fn static_storage_contract_applies_contextual_interface_coercion() {
    let declarations = "trait Read { fn read(self) -> i32; }
        struct Number { val value: i32 }
        impl Read for Number { fn read(self) -> i32 { self.value } }";
    // Check the existing block-tail path before the direct initializer boundary.
    for initializer in ["{ Number { value: 7 } }", "Number { value: 7 }"] {
        let result = analyze(&format!(
            "{declarations} static val reader: Read = {initializer};
             fn read() -> i32 {{ reader.read() }}"
        ));
        assert!(
            result.diagnostics().is_empty(),
            "{initializer}: {:?}",
            result.diagnostics()
        );
        let facts = result.facts();
        let item = &facts.lowered.module.headers.statics[0];
        let initializer = facts.lowered.module.static_initializer(item.id);
        let site = match facts.lowered.module.expr(initializer).kind {
            ExprKind::Block(block) => facts.lowered.module.block(block).tail_expr().unwrap(),
            _ => initializer,
        };
        let coercion = facts
            .typed
            .type_table
            .interface_coercion(site)
            .expect("initializer must retain the checked interface conversion");
        assert!(matches!((coercion.concrete_type).kind(), TyKind::Struct(_)));
        assert_eq!(
            Ty::interface(coercion.interface_type.clone()),
            facts.typed.signatures.statics()[&item.id]
        );
        assert!(result.into_codegen().is_ok());
    }
}

#[test]
fn imported_static_mutability_visibility_and_duplicates_use_value_namespace() {
    let mut sources = SourceDatabase::default();
    insert(
        &mut sources,
        "state",
        "pub static val fixed: i32 = 1; static var hidden: i32 = 2;",
    );
    let immutable = insert(
        &mut sources,
        "immutable",
        "use pkg::state::fixed as alias; fn bad() { alias += 1; }",
    );
    let private = insert(
        &mut sources,
        "private",
        "fn bad() -> i32 { pkg::state::hidden }",
    );
    let duplicate = insert(
        &mut sources,
        "duplicate",
        "static val x: i32 = 1; fn x() {} ",
    );
    let snapshot = SemanticDb::default()
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    assert!(
        snapshot
            .module(immutable)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .any(|d| matches!(d.kind, DiagnosticKind::InvalidAssignmentTarget { .. }))
    );
    assert!(
        snapshot
            .module(private)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .clone()
            .into_codegen()
            .is_err()
    );
    assert!(
        snapshot
            .module(duplicate)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .any(|d| matches!(d.kind, DiagnosticKind::DuplicateDeclaration { .. }))
    );
}

#[test]
fn selected_body_queries_check_all_static_initializers_without_checking_neighbors() {
    let mut sources = SourceDatabase::default();
    let text =
        include_str!("../../../tests/fixtures/analysis/statics/selected_body_initializers.kgr");
    let file = insert(&mut sources, "selected", text);
    let mut db = SemanticDb::default();
    let declarations = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let good = declarations
        .module(file)
        .unwrap()
        .declarations()
        .iter()
        .find(|d| d.name == "good")
        .unwrap();
    let DeclarationId::Definition(ref owner) = good.id else {
        panic!("function")
    };
    let body_project = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let body = body_project
        .module_by_identity((owner).module())
        .expect("selected module")
        .body(owner, &Default::default())
        .unwrap()
        .unwrap();
    assert!(
        body.diagnostics()
            .iter()
            .any(|d| matches!(d.kind, DiagnosticKind::AssignmentTypeMismatch { .. }))
    );
    assert!(body.diagnostics().iter().any(|d| matches!(&d.kind, DiagnosticKind::ReturnTypeMismatch { function_name, .. } if function_name == "helper")));
    assert!(body.diagnostics().iter().any(|d| {
        matches!(d.kind, DiagnosticKind::GenericBoundNotSatisfied { .. })
            && d.span
                .is_some_and(|span| &text[span.start..span.end] == "Erased<f32>")
    }));
    assert!(
        !body
            .diagnostics()
            .iter()
            .any(|d| matches!(d.kind, DiagnosticKind::UnknownName { .. }))
    );
    let module = &body.lowered().module;
    for item in &module.headers.statics {
        assert!(
            body.type_table()
                .expr_type(module.static_initializer(item.id))
                .is_some()
        );
    }
}

#[test]
fn imported_static_contract_edits_invalidate_cached_body_facts() {
    let mut sources = SourceDatabase::default();
    insert(&mut sources, "state", "pub static var value: i32 = 1;");
    let root = insert(
        &mut sources,
        "root",
        "use pkg::state::value; fn run() -> i32 { value = 2; value }",
    );
    let mut db = SemanticDb::default();
    let first = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    assert!(
        first
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    sources
        .set(
            "mem://state",
            "pub static val value: i32 = 1;".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let second = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    assert!(
        second
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .any(|d| matches!(d.kind, DiagnosticKind::InvalidAssignmentTarget { .. }))
    );
    sources
        .set(
            "mem://state",
            "pub static var value: bool = true;".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let third = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    assert!(
        third
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .any(|d| matches!(
                d.kind,
                DiagnosticKind::AssignmentTypeMismatch { .. }
                    | DiagnosticKind::ReturnTypeMismatch { .. }
            ))
    );
}

#[test]
fn static_initializer_binding_usage_retains_positive_evidence() {
    let mut sources = SourceDatabase::default();
    let file = insert(
        &mut sources,
        "usage",
        "static val good: i32 = { val used = 2; used }; static val bad: i32 = true;",
    );
    let mut db = SemanticDb::default();
    db.set_max_semantic_diagnostics(0);
    let snapshot = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let file = snapshot.module(file).unwrap();
    let statics = &file
        .analyze(&Default::default())
        .unwrap()
        .facts()
        .lowered
        .module
        .headers
        .statics;
    assert_eq!(
        file.static_initializer_eligibility(statics[0].id, &Default::default())
            .unwrap(),
        BodyEligibility::Complete
    );
    assert_eq!(
        file.static_initializer_eligibility(statics[1].id, &Default::default())
            .unwrap(),
        BodyEligibility::Unavailable
    );
}
