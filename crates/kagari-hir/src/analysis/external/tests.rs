use crate::{
    analysis::{AnalysisDatabase, AnalysisSnapshot, error::AnalysisError},
    compile_input::program::{AdmissionError, CheckedCompilation},
    hir::{item::function::FunctionImplementation, writeability::Writeability},
    semantic::signatures::FunctionImplementation as CheckedImplementation,
    tests::{authored_sources, edit_source, with_foundation_sources},
    types::TypeId,
};
use kagari_common::identity::DefinitionKind;
use kagari_common::identity::ModuleIdentity;
use kagari_core_source::packaged_modules;
use kagari_source::{
    diagnostic::{DiagnosticKind, Severity},
    identity::FileId,
    source::SourceFile,
    source_database::{SourceDatabase, SourceSnapshot},
};
use kagari_types::{range::RangeKind, scalar::BuiltinType};
use std::sync::Arc;

const LIBRARY: &str = include_str!("../../../tests/fixtures/analysis/external/library.kgr");
const CLIENT: &str = include_str!("../../../tests/fixtures/analysis/external/client.kgr");
const INVALID_CLIENT: &str =
    include_str!("../../../tests/fixtures/analysis/external/invalid_client.kgr");
const CONSTRUCTORS: &str =
    include_str!("../../../tests/fixtures/analysis/external/constructors.kgr");

fn analyze(library: &str, text: &str) -> (AnalysisDatabase, AnalysisSnapshot, FileId, FileId) {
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
    let mut db = AnalysisDatabase::default();
    let snapshot = db
        .snapshot(with_foundation_sources(sources), &Default::default())
        .unwrap();
    (db, snapshot, root, lib)
}

pub(super) fn assert_clean(snapshot: &AnalysisSnapshot) {
    for file in snapshot.files() {
        assert!(
            file.result()
                .diagnostics()
                .iter()
                .all(|diagnostic| diagnostic.severity != Severity::Error),
            "{}: {:?}",
            file.source().name(),
            file.result().diagnostics()
        );
    }
}

#[test]
fn external_source_preserves_fields_members_and_complete_script_definitions_without_registration() {
    let (db, snapshot, root, lib) = analyze(LIBRARY, CLIENT);
    let library_source = snapshot.physical_sources().file(lib).unwrap();
    assert_clean(&snapshot);
    let file = snapshot.file(library_source.id()).unwrap();
    let facts = file.result().facts();
    let counter = &facts.lowered.module.native_types[0];
    assert_eq!(counter.fields.len(), 3);
    assert_eq!(counter.fields[0].writeability, Writeability::Var);
    assert_eq!(counter.fields[1].writeability, Writeability::Val);
    let child_type = facts
        .typed
        .type_table()
        .field_type(counter.fields[1].id)
        .unwrap();
    assert!(matches!(child_type, TypeId::Struct(_)), "{child_type:?}");
    for name in ["defaulted", "embedded", "script_identity"] {
        let function = facts
            .lowered
            .module
            .functions
            .iter()
            .find(|function| function.name == name)
            .unwrap();
        assert!(matches!(
            function.implementation,
            FunctionImplementation::Script(_)
        ));
        assert!(facts.typed.valid_bodies.contains(&function.id));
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
        CheckedImplementation::Native(Default::default())
    );
    let span = facts.lowered.module.functions[native.id.index()]
        .origin
        .diagnostic_span();
    assert!(library_source.text()[span.start..span.end].contains("native fn new"));
    let program = snapshot.check_program(root, &Default::default()).unwrap();
    assert!(matches!(
        CheckedCompilation::from_program(&program, &Default::default()),
        Err(AdmissionError::InvalidModule(
            "Native interface fields have no executable adapters"
        ))
    ));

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
    let mut db = AnalysisDatabase::new("/project").unwrap();
    let snapshot = db
        .snapshot(
            SourceSnapshot::single_file(source.clone()),
            &Default::default(),
        )
        .unwrap();
    let file = snapshot.file(source.id()).unwrap();
    assert!(file.parsed.physical_diagnostics().is_empty());
    assert!(
        file.result().diagnostics().is_empty(),
        "{:?}",
        file.result().diagnostics()
    );
    let facts = file.result().facts();
    assert_eq!(facts.lowered.module.native_types.len(), 1);
    assert_eq!(
        facts
            .typed
            .signatures()
            .functions()
            .iter()
            .filter(|function| matches!(
                function.implementation,
                crate::semantic::signatures::FunctionImplementation::Native(_)
            ))
            .count(),
        5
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
    let file = snapshot.file(root).unwrap();
    let diagnostics = file.result().diagnostics();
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
    let signatures = snapshot.file(id).unwrap().signatures().facts();
    let functions = signatures.functions();
    let text = functions
        .iter()
        .find(|function| function.name == "text")
        .unwrap();
    assert_eq!(text.params[0].ty, TypeId::Builtin(BuiltinType::String));
    assert_eq!(text.return_type, text.params[0].ty);
    let range = functions
        .iter()
        .find(|function| function.name == "range")
        .unwrap();
    assert_eq!(
        range.return_type,
        TypeId::Range(
            Box::new(TypeId::Builtin(BuiltinType::I32)),
            RangeKind::Exclusive
        )
    );
    assert_eq!(range.params[0].ty, range.return_type);
    let (_, nominal, _, _) = analyze(
        include_str!("../../../tests/fixtures/analysis/external/nominal_string.kgr"),
        "",
    );
    assert_clean(&nominal);
    let nominal = nominal
        .files()
        .find(|file| file.source().module_identity().package().as_str() == "api")
        .unwrap();
    let text = nominal
        .signatures()
        .facts()
        .functions()
        .iter()
        .find(|function| function.name == "text")
        .unwrap();
    let TypeId::NativeObject(returned) = &text.return_type else {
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
            "pub native type String;",
            &[
                "pub native type String<T>;",
                "pub native type String { pub val value: i32 }",
                "native type String;",
            ][..],
        ),
        (
            "core",
            "ops",
            "pub native type Range<T>;",
            &[
                "pub native type Range;",
                "pub native type Range<T> { pub val value: i32 }",
                "pub native type Range<T: RangeBounds<T>>;",
            ][..],
        ),
        (
            "core",
            "ops",
            "pub native type RangeFull;",
            &[
                "pub native type RangeFull<T>;",
                "pub native type RangeFull { pub val value: i32 }",
            ][..],
        ),
    ] {
        let mut shapes = AnalysisDatabase::new("/constructor-shapes")
            .unwrap()
            .clone();
        let owner = ModuleIdentity::new(format!("kagari-{package}"), [module]).unwrap();
        let bundled = packaged_modules()
            .iter()
            .find(|input| input.module_identity() == &owner)
            .unwrap();
        let inputs = with_foundation_sources(SourceSnapshot::default());
        for text in invalid {
            let (edited, _) = edit_source(&inputs, bundled, |source| {
                assert!(source.contains(valid));
                source.replace(valid, text)
            });
            let result = shapes.declarations(edited, &Default::default());
            assert!(
                matches!(result, Err(AnalysisError::NativeApi(ref error)) if error.0.contains("invalid language constructor declaration shape")),
                "{text}: {result:?}"
            );
        }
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
    let snapshot = AnalysisDatabase::default()
        .snapshot(with_foundation_sources(captured), &Default::default())
        .unwrap();
    let file = snapshot.file(root).unwrap();
    let diagnostics = file.result().diagnostics();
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
        .signatures()
        .facts()
        .functions()
        .iter()
        .find(|function| function.name == "store")
        .unwrap();
    let TypeId::NativeObject(outer) = &store.params[0].ty else {
        panic!(
            "expected an ordinary native object: {:?}",
            store.params[0].ty
        );
    };
    let TypeId::NativeObject(inner) = &store.return_type else {
        panic!(
            "expected an ordinary native object: {:?}",
            store.return_type
        );
    };
    assert_ne!(outer.declaration, inner.declaration);
    assert_eq!(
        outer.arguments,
        [
            TypeId::Builtin(BuiltinType::Bool),
            store.return_type.clone()
        ]
    );
    assert_eq!(inner.arguments, [TypeId::Builtin(BuiltinType::I32)]);
}

#[test]
fn missing_source_dependencies_are_not_admitted() {
    let (_, snapshot, _, id) = analyze(
        include_str!("../../../tests/fixtures/analysis/external/missing_dependency.kgr"),
        "",
    );
    let diagnostics = snapshot.file(id).unwrap().result().diagnostics();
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
