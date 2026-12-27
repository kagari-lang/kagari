use crate::{
    analysis::error::AnalysisError,
    db::{ProjectView, SemanticDb},
    semantic::signatures::FunctionImplementation as CheckedImplementation,
    tests::{authored_sources, edit_source, with_foundation_sources},
};
use kagari_base::identity::DefinitionKind;
use kagari_base::identity::ModuleIdentity;
use kagari_core_source::packaged_modules;
use kagari_hir::hir::ids::BodyOwner;
use kagari_hir::hir::{
    item::{Item, function::FunctionImplementation},
    writeability::Writeability,
};
use kagari_source::{
    diagnostic::{DiagnosticKind, Severity},
    identity::FileId,
    source::SourceFile,
    source_database::{SourceDatabase, SourceSnapshot},
};
use kagari_types::{
    language::binding,
    range::RangeKind,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::sync::Arc;

const LIBRARY: &str = include_str!("../../../tests/fixtures/analysis/external/library.kgr");
const CLIENT: &str = include_str!("../../../tests/fixtures/analysis/external/client.kgr");
const INVALID_CLIENT: &str =
    include_str!("../../../tests/fixtures/analysis/external/invalid_client.kgr");
const CONSTRUCTORS: &str =
    include_str!("../../../tests/fixtures/analysis/external/constructors.kgr");

fn analyze(library: &str, text: &str) -> (SemanticDb, ProjectView, FileId, FileId) {
    let mut documents = SourceDatabase::default();
    let sources = authored_sources(
        &mut documents,
        [("api", "", library), ("app", "main", text)],
        &[("app", "api", "api")],
    );
    let lib = sources
        .files()
        .find(|file| file.module_identity().package().as_str() == "api")
        .unwrap()
        .id();
    let root = sources
        .files()
        .find(|file| file.module_identity().package().as_str() == "app")
        .unwrap()
        .id();
    let mut db = SemanticDb::default();
    let snapshot = db
        .snapshot(with_foundation_sources(sources), &Default::default())
        .unwrap();
    (db, snapshot, root, lib)
}

pub(super) fn assert_clean(snapshot: &ProjectView) {
    for file in snapshot.modules() {
        assert!(
            file.analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .iter()
                .all(|diagnostic| diagnostic.severity != Severity::Error),
            "{}: {:?}",
            file.source().name(),
            file.analyze(&Default::default()).unwrap().diagnostics()
        );
    }
}

#[test]
fn external_source_preserves_fields_members_and_complete_script_definitions_without_registration() {
    let (db, snapshot, root, lib) = analyze(LIBRARY, CLIENT);
    let library_source = snapshot.physical_sources().file(lib).unwrap();
    assert_clean(&snapshot);
    let file = snapshot.module(library_source.id()).unwrap();
    let facts = file.analyze(&Default::default()).unwrap().facts();
    let counter = &facts.lowered.module.headers.native_types[0];
    assert_eq!(counter.fields.len(), 3);
    assert_eq!(counter.fields[0].writeability, Writeability::Var);
    assert_eq!(counter.fields[1].writeability, Writeability::Val);
    let child_type = facts
        .typed
        .type_table()
        .signature_facts()
        .field_type(counter.fields[1].id)
        .unwrap();
    assert!(
        matches!((child_type).kind(), TyKind::Struct(_)),
        "{child_type:?}"
    );
    for name in ["defaulted", "embedded", "script_identity"] {
        let function = facts
            .lowered
            .module
            .headers
            .functions
            .iter()
            .find(|function| function.name == name)
            .unwrap();
        assert_eq!(function.implementation, FunctionImplementation::Script);
        assert!(facts.typed.body_is_valid(BodyOwner::Function(function.id)));
        assert_eq!(
            facts
                .typed
                .signatures()
                .function(function.id)
                .unwrap()
                .implementation,
            CheckedImplementation::Script
        );
    }
    let native = facts
        .lowered
        .module
        .headers
        .functions
        .iter()
        .find(|function| function.name == "new")
        .unwrap();
    assert_eq!(
        facts
            .typed
            .signatures()
            .function(native.id)
            .unwrap()
            .implementation,
        CheckedImplementation::Native
    );
    let span = facts
        .lowered
        .module
        .item_site(Item::Function(native.id))
        .full;
    assert!(library_source.text()[span.start..span.end].contains("native fn new"));
    snapshot.check_program(root, &Default::default()).unwrap();

    // Replay the actual documents with the captured import configuration.
    let captured = db.inputs();
    let mut restored = captured.database().unwrap();
    assert_eq!(
        db.environment_fingerprint(&Default::default()).unwrap(),
        restored
            .environment_fingerprint(&Default::default())
            .unwrap()
    );
    let rebuilt = restored
        .snapshot(snapshot.physical_sources().clone(), &Default::default())
        .unwrap();
    assert_clean(&rebuilt);
    assert!(Arc::ptr_eq(
        rebuilt.physical_sources().file(lib).unwrap(),
        library_source
    ));
}

#[test]
fn ordinary_native_syntax_is_checked_without_installed_bindings() {
    let source = Arc::new(SourceFile::new("ordinary.kgr", LIBRARY));
    let mut db = SemanticDb::new("/project").unwrap();
    let snapshot = db
        .snapshot(
            SourceSnapshot::single_file(source.clone()),
            &Default::default(),
        )
        .unwrap();
    let file = snapshot.module(source.id()).unwrap();
    assert!(file.declaration_diagnostics().is_empty());
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        file.analyze(&Default::default()).unwrap().diagnostics()
    );
    let facts = file.analyze(&Default::default()).unwrap().facts();
    assert_eq!(facts.lowered.module.headers.native_types.len(), 1);
    assert_eq!(
        facts
            .typed
            .signatures()
            .functions()
            .iter()
            .filter(|function| function.implementation == CheckedImplementation::Native)
            .count(),
        4
    );
    assert!(
        snapshot
            .check_program(source.id(), &Default::default())
            .is_ok()
    );
}

#[test]
fn external_native_fields_and_calls_enforce_mutability_visibility_bounds_and_arity() {
    let (_, snapshot, root, _) = analyze(LIBRARY, INVALID_CLIENT);
    let file = snapshot.module(root).unwrap();
    let diagnostics = file.analyze(&Default::default()).unwrap().diagnostics();
    assert!(
        diagnostics
            .iter()
            .any(|d| matches!(d.kind, DiagnosticKind::InvalidAssignmentTarget { .. })),
        "{diagnostics:?}"
    );
    assert!(
        diagnostics
            .iter()
            .any(|d| matches!(d.kind, DiagnosticKind::GenericBoundNotSatisfied { .. })),
        "{diagnostics:?}"
    );
    assert!(
        diagnostics.iter().any(|d| matches!(
            d.kind,
            DiagnosticKind::CallArityMismatch {
                expected: 0,
                found: 1,
                ..
            }
        )),
        "{diagnostics:?}"
    );
    for witness in ["secret", "hidden"] {
        let offset = INVALID_CLIENT.rfind(witness).unwrap();
        assert!(
            diagnostics.iter().any(
                |d| matches!(&d.kind, DiagnosticKind::UnknownName { name } if name == witness)
                    && d.span
                        .is_some_and(|span| span.start <= offset && offset < span.end)
            ),
            "{witness}: {diagnostics:?}"
        );
    }
    assert!(snapshot.check_program(root, &Default::default()).is_err());
}

#[test]
fn authored_signatures_recognize_reserved_constructors_by_owner() {
    let client = include_str!("../../../tests/fixtures/analysis/external/constructor_client.kgr");
    let (_, snapshot, _, id) = analyze(CONSTRUCTORS, client);
    assert_clean(&snapshot);
    let signatures = snapshot
        .module(id)
        .unwrap()
        .signatures(&Default::default())
        .unwrap();
    let functions = signatures.functions();
    let text = functions
        .iter()
        .find(|function| function.name == "text")
        .unwrap();
    assert_eq!(text.params[0].ty, Ty::builtin(BuiltinType::String));
    assert_eq!(text.return_type, text.params[0].ty);
    let range = functions
        .iter()
        .find(|function| function.name == "range")
        .unwrap();
    let TyKind::ValueStruct(application) = range.return_type.kind() else {
        panic!("re-exported Core value struct");
    };
    assert_eq!(
        application.declaration,
        binding::range_declaration(RangeKind::Exclusive)
    );
    assert_eq!(application.arguments, [Ty::builtin(BuiltinType::I32)]);
    assert_eq!(range.params[0].ty, range.return_type);
    let (_, nominal, _, _) = analyze(
        include_str!("../../../tests/fixtures/analysis/external/nominal_string.kgr"),
        "",
    );
    assert_clean(&nominal);
    let nominal = nominal
        .modules()
        .find(|file| file.source().module_identity().package().as_str() == "api")
        .unwrap();
    let text = nominal
        .signatures(&Default::default())
        .unwrap()
        .functions()
        .iter()
        .find(|function| function.name == "text")
        .unwrap();
    let TyKind::NativeObject(returned) = text.return_type.kind() else {
        panic!("name alone must not create builtin identity");
    };
    let definitions = nominal.declarations();
    let root = definitions
        .source_root(nominal.source().module_identity())
        .unwrap();
    assert_eq!(
        Some(returned.declaration.clone()),
        definitions
            .member(root, DefinitionKind::NativeType, "String", 0)
            .cloned()
    );
}

#[test]
fn reserved_constructors_require_the_declared_shape() {
    // Change only the declaration in the actual canonical module.
    for (package, module, valid, invalid) in [
        (
            "alloc",
            "string",
            "pub native struct String;",
            &[
                "pub native struct String<T>;",
                "pub native struct String { pub val value: i32 }",
                "native struct String;",
            ][..],
        ),
        (
            "core",
            "ops",
            "pub value struct Range<T> {",
            &[
                "",
                "pub use other::Range;",
                "pub native struct Range<T>;",
                "pub struct Range<T> { pub val start: T, pub val end: T }",
                "value struct Range<T> { pub val start: T, pub val end: T }",
                "pub value struct Range<T: Ord> { pub val start: T, pub val end: T }",
                "pub value struct Range<T> where T: Ord { pub val start: T, pub val end: T }",
                "pub value struct Range<T> { pub val end: T, pub val start: T }",
                "pub value struct Range<T> { pub val start: T, val end: T }",
                "pub value struct Range<T> { pub var start: T, pub val end: T }",
                "pub value struct Range<T> { pub val start: T, pub val end: T, val flag: bool }",
            ][..],
        ),
        (
            "core",
            "ops",
            "pub value struct RangeFull {}",
            &[
                "pub value struct RangeFull<T> {}",
                "pub value struct RangeFull { pub val value: i32 }",
            ][..],
        ),
    ] {
        let mut shapes = SemanticDb::new("/constructor-shapes").unwrap().clone();
        let owner = ModuleIdentity::new(format!("kagari-{package}"), [module]).unwrap();
        let bundled = packaged_modules()
            .iter()
            .find(|input| input.module_identity() == &owner)
            .unwrap();
        let inputs = with_foundation_sources(SourceSnapshot::default());
        for text in invalid {
            let (edited, _) = edit_source(&inputs, bundled, |source| {
                let start = source.find(valid).unwrap();
                let end = if valid.ends_with('{') {
                    start + source[start..].find('}').unwrap() + 1
                } else {
                    start + valid.len()
                };
                source.replace(&source[start..end], text)
            });
            let result = shapes.snapshot(edited, &Default::default());
            assert!(
                matches!(result, Err(AnalysisError::NativeApi(ref error)) if error.0.contains("invalid language constructor declaration shape")),
                "{text}: {result:?}"
            );
        }
    }
}

#[test]
fn range_fields_require_the_owner_parameter_after_alias_expansion() {
    let mut db = SemanticDb::default();
    let cancel = Default::default();
    let inputs = with_foundation_sources(SourceSnapshot::default());
    let owner = binding::range_declaration(RangeKind::Exclusive);
    let ops = inputs.module(owner.module()).unwrap();
    let (aliased, _) = edit_source(&inputs, ops, |text| {
        text.replacen("pub val end: T,", "pub val end: core::cmp::Identity<T>,", 1)
    });
    let cmp = aliased
        .module(&ModuleIdentity::new("kagari-core", ["cmp"]).unwrap())
        .unwrap();
    let (valid, alias) = edit_source(&aliased, cmp, |text| {
        format!("{text}\npub type Identity<U> = U;\n")
    });
    let project = db.snapshot(valid, &cancel).unwrap();
    let signatures = project.signature_facts(&cancel).unwrap();
    let range = signatures.aggregates.structure(&owner).unwrap();
    assert_eq!(
        range.fields[1].ty,
        Ty::parameter(range.generic_params[0].identity.clone())
    );
    assert_clean(&project);

    let reuse = project.source_reuse();
    let (changed, _) = edit_source(project.physical_sources(), &alias, |text| {
        text.replace("Identity<U> = U;", "Identity<U> = i32;")
    });
    let (fixed, _) = edit_source(&inputs, ops, |text| {
        text.replacen("pub val end: T,", "pub val end: i32,", 1)
    });
    for invalid in [changed, aliased, fixed] {
        let rejected = reuse.snapshot(&mut db, invalid, &cancel).unwrap();
        let error = rejected.signature_facts(&cancel).unwrap_err();
        assert!(
            matches!(&error, AnalysisError::NativeApi(error) if error.0 == "invalid language constructor declaration shape for core::ops::Range"),
            "{error}"
        );
        assert!(rejected.signature_reuse().is_none());
    }
}

#[test]
fn former_reference_owner_admits_ordinary_natives_from_authored_source() {
    let mut sources = SourceDatabase::default();
    let captured = authored_sources(
        &mut sources,
        [
            (
                "kagari-core",
                "host",
                include_str!("../../../tests/fixtures/analysis/external/reference_named_types.kgr"),
            ),
            (
                "app",
                "main",
                include_str!(
                    "../../../tests/fixtures/analysis/external/reference_named_client.kgr"
                ),
            ),
        ],
        &[],
    );
    let root = captured
        .files()
        .find(|file| file.module_identity().package().as_str() == "app")
        .unwrap()
        .id();
    let snapshot = SemanticDb::default()
        .snapshot(with_foundation_sources(captured), &Default::default())
        .unwrap();
    let file = snapshot.module(root).unwrap();
    let diagnostics = file.analyze(&Default::default()).unwrap().diagnostics();
    let errors = diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect::<Vec<_>>();
    assert!(
        matches!(errors.as_slice(), [diagnostic] if matches!(
            &diagnostic.kind,
            DiagnosticKind::UnknownType { function_name, .. } if function_name == "invalid"
        )),
        "{diagnostics:?}"
    );
    let store = file
        .signatures(&Default::default())
        .unwrap()
        .functions()
        .iter()
        .find(|function| function.name == "store")
        .unwrap();
    let TyKind::NativeObject(outer) = store.params[0].ty.kind() else {
        panic!(
            "expected an ordinary native object: {:?}",
            store.params[0].ty
        );
    };
    let TyKind::NativeObject(inner) = store.return_type.kind() else {
        panic!(
            "expected an ordinary native object: {:?}",
            store.return_type
        );
    };
    assert_ne!(outer.declaration, inner.declaration);
    assert!(outer.arguments.is_empty() && inner.arguments.is_empty());
}

#[test]
fn missing_source_dependencies_are_not_admitted() {
    let (_, snapshot, _, id) = analyze(
        include_str!("../../../tests/fixtures/analysis/external/missing_dependency.kgr"),
        "",
    );
    let diagnostics = snapshot
        .module(id)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .diagnostics();
    assert!(
        diagnostics
            .iter()
            .any(|d| matches!(d.kind, DiagnosticKind::UnknownTrait { .. })),
        "{diagnostics:?}"
    );
    assert!(
        diagnostics
            .iter()
            .any(|d| matches!(d.kind, DiagnosticKind::UnknownType { .. })),
        "{diagnostics:?}"
    );
    assert!(snapshot.check_program(id, &Default::default()).is_err());
}
