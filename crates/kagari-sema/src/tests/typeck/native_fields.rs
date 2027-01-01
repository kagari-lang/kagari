use super::*;
use crate::{
    db::{ProjectView, SemanticDb},
    resolver::resolved::ResolvedName,
    tests::analyze_with_standard,
};
use kagari_hir::hir::ids::{BodyOwner, FieldOwner};
use kagari_source::{identity::FileId, source_database::SourceSnapshot};
use kagari_types::ty::{Ty, TyKind};
use std::sync::Arc;

fn analyze(text: &str) -> (ProjectView, FileId) {
    let source = Arc::new(SourceFile::new("/exports/native_fields.kgr", text));
    let id = source.id();
    let mut database = SemanticDb::new("/project").unwrap();
    let snapshot = database
        .snapshot(SourceSnapshot::single_file(source), &Default::default())
        .unwrap();
    (snapshot, id)
}

#[test]
fn unused_generic_storage_declarations_are_rejected_at_their_binders() {
    let text = "native struct Storage<T>; host struct Handle<T>;";
    let (snapshot, id) = analyze(text);
    let file = snapshot.module(id).unwrap();
    let [native, error] = file.analyze(&Default::default()).unwrap().diagnostics() else {
        panic!(
            "{:?}",
            file.analyze(&Default::default()).unwrap().diagnostics()
        );
    };
    assert!(
        matches!(&native.kind, DiagnosticKind::InvalidNativeSignature { function, .. } if function == "Storage")
    );
    assert_eq!(native.span.unwrap().start, text.find('T').unwrap());
    assert!(matches!(&error.kind, DiagnosticKind::GenericHostType { name } if name == "Handle"));
    assert_eq!(error.kind.code(), "E0401");
    assert_eq!(
        error.kind.to_string(),
        "host struct `Handle` cannot declare generic parameters"
    );
    let binder = error.span.unwrap();
    assert_eq!(binder.start, text.rfind('T').unwrap());
    assert_eq!(&text[binder.start..binder.end], "T");
    assert!(snapshot.check_program(id, &Default::default()).is_err());
}

#[test]
fn host_storage_accepts_direct_and_tuple_wrapped_proxies() {
    let text = include_str!("../../../tests/fixtures/typeck/host_storage_direct.kgr");
    let (snapshot, id) = analyze(text);
    let file = snapshot.module(id).unwrap();
    let analysis = file.analyze(&Default::default()).unwrap();
    assert!(
        analysis.diagnostics().is_empty(),
        "{:?}",
        analysis.diagnostics()
    );
    snapshot.check_program(id, &Default::default()).unwrap();
}

#[test]
fn host_storage_preserves_exact_field_and_array_element_types() {
    let text = include_str!("../../../tests/fixtures/typeck/host_storage_mismatch.kgr");
    let (snapshot, id) = analyze(text);
    let file = snapshot.module(id).unwrap();
    let analysis = file.analyze(&Default::default()).unwrap();
    let [array, field] = analysis.diagnostics() else {
        panic!("{:?}", analysis.diagnostics());
    };
    assert!(
        matches!(
            &array.kind,
            DiagnosticKind::ArrayElementTypeMismatch { expected, found }
                if expected == "Player" && found == "Team"
        ),
        "{array:?}"
    );
    assert!(
        matches!(
            &field.kind,
            DiagnosticKind::AssignmentTypeMismatch { expected, found }
                if expected == "Player" && found == "Team"
        ),
        "{field:?}"
    );
    assert!(snapshot.check_program(id, &Default::default()).is_err());
}

#[test]
fn host_storage_reports_an_unresolved_tuple_member() {
    let (snapshot, id) =
        analyze("host struct Player; struct Record { val field: (Player, Missing) }");
    let file = snapshot.module(id).unwrap();
    let analysis = file.analyze(&Default::default()).unwrap();
    let [diagnostic] = analysis.diagnostics() else {
        panic!("{:?}", analysis.diagnostics());
    };
    assert!(matches!(
        diagnostic.kind,
        DiagnosticKind::UnknownTypeAnnotation { .. }
    ));
}

#[test]
fn host_storage_allows_opaque_types_temporaries_and_generic_stores() {
    let source = SourceFile::new(
        "host_storage_valid.kgr",
        include_str!("../../../tests/fixtures/typeck/host_storage_valid.kgr"),
    );
    analyze_with_standard(&source)
        .unwrap()
        .into_checked()
        .unwrap();
}

#[test]
fn compound_assignment_rejects_only_the_selected_host_field() {
    let text = include_str!("../../../tests/fixtures/typeck/host_field_assignment.kgr");
    let (snapshot, id) = analyze(text);
    let file = snapshot.module(id).unwrap();
    let analysis = file.analyze(&Default::default()).unwrap();
    let diagnostics = analysis.diagnostics();
    assert_eq!(diagnostics.len(), 2, "{diagnostics:?}");
    for (diagnostic, target) in diagnostics
        .iter()
        .zip(["counter.tick", "world.counter.tick"])
    {
        assert_eq!(
            diagnostic.kind,
            DiagnosticKind::CompoundAssignmentToHostField
        );
        let span = diagnostic.span.unwrap();
        let start = text.rfind(&format!("    {target} ")).unwrap() + 4;
        assert_eq!((span.start, span.end), (start, start + target.len()));
    }
    let kind = &diagnostics[0].kind;
    assert_eq!(kind.code(), "E0405");
    let message = kind.to_string();
    assert!(message.contains("`world.tick = world.tick + 1`"));
    assert!(message.contains("two independent accesses"));
    assert!(message.contains("Use a Host method for an atomic update"));

    let facts = analysis.facts();
    for (name, valid) in [("allowed", true), ("rejected", false)] {
        let function = facts
            .lowered
            .module
            .headers
            .functions
            .iter()
            .find(|function| function.name == name)
            .unwrap();
        assert_eq!(
            facts.typed.body_is_valid(BodyOwner::Function(function.id)),
            valid
        );
    }
    assert!(snapshot.check_program(id, &Default::default()).is_err());
}

#[test]
fn native_fields_share_ownership_types_and_assignment_rules_without_storage_authority() {
    let text = include_str!("../../../tests/fixtures/typeck/native_fields.kgr");
    let (snapshot, id) = analyze(text);
    let file = snapshot.module(id).unwrap();
    let facts = file.analyze(&Default::default()).unwrap().facts();
    let lowered = &facts.lowered;
    assert!(
        lowered
            .module
            .headers
            .native_types
            .iter()
            .all(|item| !item.is_host)
    );
    let cell = &lowered.module.headers.native_types[0];
    let field = &cell.fields[0];
    assert_eq!(field.id.owner(), FieldOwner::NativeType(cell.id));
    assert_eq!(field.id.slot(), 0);
    assert!(std::ptr::eq(lowered.module.field(field.id), field));
    let script = &lowered.module.headers.structs[0].fields[0];
    assert_eq!(script.id.slot(), field.id.slot());
    assert_ne!(script.id, field.id);
    assert!(std::ptr::eq(lowered.module.field(script.id), script));
    let (foreign, foreign_id) = analyze(text);
    let foreign = &foreign
        .module(foreign_id)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .facts()
        .lowered;
    assert!(std::panic::catch_unwind(|| foreign.module.field(field.id)).is_err());
    let span = lowered.module.field_site(field.id).name_or_full();
    assert_eq!(&text[span.start..span.end], "value");

    let diagnostics = file.analyze(&Default::default()).unwrap().diagnostics();
    assert_eq!(diagnostics.len(), 3, "{diagnostics:?}");
    assert!(diagnostics.iter().any(|d| matches!(
        &d.kind, DiagnosticKind::InvalidAssignmentTarget { reason } if reason.contains("read-only") || reason.contains("`val`")
    )));
    assert!(
        diagnostics
            .iter()
            .any(|d| matches!(d.kind, DiagnosticKind::AssignmentTypeMismatch { .. }))
    );
    assert!(diagnostics.iter().any(|d| matches!(
        &d.kind, DiagnosticKind::UnknownName { name } if name == "absent"
    )));
    let tail = |name: &str| {
        let function = lowered
            .module
            .headers
            .functions
            .iter()
            .find(|f| f.name == name)
            .unwrap();
        assert!(facts.typed.body_is_valid(BodyOwner::Function(function.id)));
        lowered
            .module
            .block(lowered.module.function_body(function.id).unwrap())
            .tail_expr()
            .unwrap()
    };
    assert_eq!(
        facts.typed.type_table().expr_type(tail("update")),
        Some(Ty::builtin(BuiltinType::I32))
    );
    assert!(matches!(
        (facts.typed.type_table().expr_type(tail("child")))
            .as_ref()
            .map(|ty| ty.kind()),
        Some(TyKind::NativeObject(_))
    ));
    assert!(
        facts
            .typed
            .type_table()
            .expr_field(tail("update"))
            .is_some()
    );

    let signatures = file.signatures(&Default::default()).unwrap();
    assert!(
        signatures.diagnostics().is_empty(),
        "{:?}",
        signatures.diagnostics()
    );
    let declarations = &facts.declarations;
    let catalog = facts.aggregates.scope(&Default::default()).unwrap();
    let owner = declarations
        .definition(ResolvedName::NativeType(cell.id))
        .unwrap();
    let signature = catalog.native_type(owner).unwrap();
    assert!(!signature.is_host);
    assert_eq!(signature.fields.len(), 3);
    let checked_field = &signature.fields[0];
    assert_eq!(catalog.field(&checked_field.id), Some(checked_field));
    assert_eq!(
        checked_field.declaration.source_location().unwrap().range,
        span
    );
    assert_eq!(
        catalog
            .native_types()
            .map(|ty| ty.fields.len())
            .sum::<usize>(),
        4
    );

    let types = signatures.signature_facts();
    assert_eq!(
        types.field_type(field.id),
        Some(Ty::builtin(BuiltinType::I32))
    );
    assert_eq!(
        types.field_type(cell.fields[2].id),
        Some(Ty::builtin(BuiltinType::I32))
    );
}
