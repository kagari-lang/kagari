use super::*;
use crate::tests::standard::standard_modules;
use crate::{
    analysis::{AnalysisSnapshot, eligibility::BodyEligibility},
    declarations::DeclarationId,
    hir::item::function::FunctionImplementation,
    imports::solver::ImportSolveError,
    resolver::resolved::ResolvedName,
    tests::test_analysis,
};
use kagari_common::identity::{ModuleIdentity, PackageId};
use kagari_source::{
    diagnostic::{DiagnosticKind, Severity},
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase, SourceLayer},
};
use kagari_types::{declaration::names::NameNamespace, scalar::BuiltinType, ty::Ty};

fn query(db: &mut AnalysisDatabase, sources: &SourceDatabase) -> DeclarationSnapshot {
    db.declarations(sources.snapshot(), &Default::default())
        .unwrap()
}

#[test]
fn authored_projection_accepts_the_bundled_core_binding_but_rejects_a_replacement() {
    let cancel = CancellationToken::default();
    let app = PackageId("app".into());
    let bundled = PackageId("kagari-core".into());
    let other = PackageId("other".into());
    let unavailable = PackageId("unavailable".into());
    let input = |selected: &PackageId| {
        let modules = [
            (&app, "main", "use core::option::Option;"),
            (&other, "api", ""),
        ]
        .map(|(package, name, text)| CapturedSource {
            key: format!("mem://{}/{name}", package.0),
            display_name: name.into(),
            module: ModuleIdentity {
                package: package.clone(),
                path: vec![name.into()],
            },
            text: text.into(),
        });
        let packages = PackageEnvironment::from_projection(
            [
                (
                    app.clone(),
                    PackageScope {
                        dependency_aliases: [
                            ("core".into(), selected.clone()),
                            ("unavailable".into(), unavailable.clone()),
                        ]
                        .into(),
                        ..PackageScope::default()
                    },
                ),
                (bundled.clone(), PackageScope::default()),
                (other.clone(), PackageScope::default()),
                (unavailable.clone(), PackageScope::default()),
            ]
            .into(),
        )
        .unwrap();
        SourceDatabase::default()
            .replace_captured(modules.into(), packages, &cancel)
            .unwrap()
    };
    let mut db = AnalysisDatabase::default();
    let snapshot = db.declarations(input(&bundled), &cancel).unwrap();
    let client = snapshot
        .files()
        .find(|file| file.source().module_identity().package == app)
        .unwrap();
    assert!(
        client.diagnostics().is_empty(),
        "{:?}",
        client.diagnostics()
    );
    assert!(snapshot.import_environment().modules.is_empty());
    assert!(db.native_files.get().is_none());
    assert!(matches!(
        db.declarations(input(&other), &cancel),
        Err(AnalysisError::Imports(ImportSolveError::Packages(message)))
            if message.contains("conflicting package binding core of app")
    ));
}

#[test]
fn registrations_retain_metadata_but_not_hir_across_requests() {
    let mut sources = SourceDatabase::default();
    sources
        .set("main.kgr", "fn main() {}".into(), SourceLayer::Base)
        .unwrap();
    let mut db = test_analysis();
    let first = query(&mut db, &sources);
    let file = first
        .files()
        .find(|file| {
            file.source().module_identity()
                == &kagari_stdlib::namespaces::module("std", "collections")
        })
        .unwrap();
    let id = file.source().id();
    let owner = file.source().module_identity().clone();
    assert!(file.syntax().is_none());
    let list = file
        .declarations()
        .iter()
        .find(|item| item.name == "List")
        .unwrap();
    assert!(list.source_location().is_none());
    let arena = file.declared.lowered.module.nodes.arena();
    let method_count = file
        .declared
        .lowered
        .module
        .traits
        .iter()
        .map(|item| item.methods.len())
        .sum::<usize>();
    assert!(method_count > 0);
    let old_type = file.declared.lowered.module.functions[0].params[0].ty;
    let old_parameter = file.declared.lowered.module.functions[0].params[0].id;
    let old_lowering = Arc::downgrade(&file.declared.lowered);
    sources
        .set(
            "main.kgr",
            "fn main() { val changed = 1; }".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let second = query(&mut db, &sources);
    let file = second.file(id).unwrap();
    assert!(file.syntax().is_none());
    assert_eq!(
        file.declarations()
            .iter()
            .find(|item| item.name == "List")
            .unwrap()
            .id,
        list.id
    );
    let lowered = &file.declared.lowered;
    assert_ne!(lowered.module.nodes.arena(), arena);
    assert_eq!(
        lowered
            .module
            .traits
            .iter()
            .map(|item| item.methods.len())
            .sum::<usize>(),
        method_count
    );
    for method in &lowered.module.traits[0].methods {
        assert_eq!(
            lowered.module.functions[method.function.index()].name,
            method.name
        );
    }
    assert_ne!(lowered.module.functions[0].params[0].ty, old_type);
    assert!(std::panic::catch_unwind(|| lowered.module.parameter(old_parameter)).is_err());
    for function in &lowered.module.functions {
        for (index, parameter) in function.params.iter().enumerate() {
            assert_eq!(parameter.id.index(), index);
            assert!(std::ptr::eq(
                lowered.module.parameter(parameter.id),
                parameter
            ));
        }
    }

    let core = &second
        .files()
        .find(|file| {
            file.source().module_identity() == &kagari_stdlib::namespaces::module("core", "iter")
        })
        .unwrap()
        .declared
        .lowered;
    let iterator = core
        .module
        .traits
        .iter()
        .find(|item| item.name == "Iterator")
        .unwrap();
    let map = iterator
        .methods
        .iter()
        .find(|item| item.name == "map")
        .unwrap();
    assert!(map.has_default);
    assert!(
        core.module.functions[map.function.index()]
            .implementation
            .script_body()
            .is_some()
    );
    assert!(!lowered.module.impls.is_empty());
    for method in lowered.module.impls.iter().flat_map(|item| &item.methods) {
        assert!(matches!(
            lowered.module.functions[method.function.index()].implementation,
            FunctionImplementation::Native(_)
        ));
    }

    drop(first);
    assert!(old_lowering.upgrade().is_none());
    db.set_native_modules(vec![]);
    drop(db);
    assert!(
        second
            .native_modules()
            .iter()
            .any(|module| module.records().identity == owner)
    );
}

#[test]
fn cancelled_or_invalid_native_inputs_are_not_retained() {
    let sources = SourceDatabase::default();
    let mut db = test_analysis();
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert!(matches!(
        db.declarations(sources.snapshot(), &cancelled),
        Err(AnalysisError::Cancelled)
    ));
    let providers = standard_modules();
    let last = providers.last().unwrap();
    let mut invalid = last.records().clone();
    // The extra key has a valid scoped ID, but does not identify a Native callable.
    invalid.concrete_results.insert(
        last.definitions().lookup_root(&invalid.identity).unwrap(),
        Ty::Builtin(BuiltinType::I32),
    );
    let mut batch = providers.clone();
    *batch.last_mut().unwrap() = Arc::new(
        DefinitionMetadata::checked(last.definitions().clone(), invalid, &Default::default())
            .unwrap(),
    );
    db.set_native_modules(batch);
    for _ in 0..2 {
        assert!(
            matches!(db.declarations(sources.snapshot(), &Default::default()), Err(AnalysisError::NativeApi(error)) if error.0 == "invalid or unsupported native declaration")
        );
    }
    db.set_native_modules(providers.clone());
    let complete = query(&mut db, &sources);
    for provider in &providers {
        assert!(complete.files().any(|file| file.syntax().is_none()
            && file.source().module_identity() == &provider.records().identity));
    }
    assert_eq!(
        complete.files().count(),
        providers.len() + db.inputs().core_modules().len()
    );
}

#[test]
fn declaration_query_stops_before_body_resolution_signatures_and_const_evaluation() {
    let mut sources = SourceDatabase::default();
    let text = "struct Point { var x: i32 } trait Show { fn show(self) -> i32; } fn bad<T: Absent>(value: Missing) -> Missing { unknown } const BAD: i32 = 1 / 0; fn good(value: i32) -> i32 { val local = value; local }";
    let id = sources
        .set("headers.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = test_analysis();
    let declarations = query(&mut db, &sources);
    let file = declarations.file(id).unwrap();
    assert!(file.diagnostics().is_empty(), "{:?}", file.diagnostics());
    for name in ["Point", "x", "Show", "show", "bad", "T", "BAD", "good"] {
        assert!(
            file.declarations().iter().any(|d| d.name == name),
            "missing {name}"
        );
    }
    assert!(
        file.declarations()
            .iter()
            .all(|d| !matches!(d.id, DeclarationId::Binding(_)))
    );
    assert!(
        file.names()
            .items
            .lookup("good", NameNamespace::Value)
            .is_some_and(|r| matches!(r.target(), Some(ResolvedName::Function(_))))
    );
    let complete = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let full = complete.file(id).unwrap();
    assert!(!full.result().diagnostics().is_empty());
    assert!(!full.signatures().diagnostics().is_empty());
    for declaration in file.declarations().iter() {
        assert_eq!(complete.declaration(&declaration.id), Some(declaration));
    }
}

#[test]
fn declaration_attribute_errors_are_shared_header_diagnostics() {
    for (text, selected, attribute, kind) in [
        (
            include_str!(
                "../../../tests/fixtures/ui/local_functions/local_unsupported_reflect.kgr"
            ),
            "outer",
            "#[reflect]",
            DiagnosticKind::UnsupportedAttribute {
                name: "reflect".into(),
            },
        ),
        (
            include_str!("../../../tests/fixtures/analysis/unknown_declaration_attribute.kgr"),
            "healthy",
            "#[unknown(reason = \"test\")]",
            DiagnosticKind::UnknownAttribute {
                name: "unknown".into(),
            },
        ),
    ] {
        let mut sources = SourceDatabase::default();
        let id = sources
            .set("attributes.kgr", text.into(), SourceLayer::Base)
            .unwrap();
        let mut db = test_analysis();
        let declarations = query(&mut db, &sources);
        let file = declarations.file(id).unwrap();
        let header = file.diagnostics();
        let [error] = header else {
            panic!("expected one declaration error for {attribute}, got {header:?}");
        };
        assert_eq!(error.severity, Severity::Error);
        assert_eq!(error.kind, kind);
        let span = error.span.expect("authored attribute range");
        assert_eq!(&text[span.start..span.end], attribute);

        let signatures = db
            .signatures(sources.snapshot(), &Default::default())
            .unwrap();
        assert_eq!(signatures.file(id).unwrap().diagnostics(), header);
        let declaration = file
            .declarations()
            .iter()
            .find(|d| d.name == selected)
            .unwrap();
        let DeclarationId::Definition(owner) = &declaration.id else {
            panic!("function definition")
        };
        let body = db
            .body(sources.snapshot(), owner, &Default::default())
            .unwrap()
            .unwrap();
        assert_eq!(
            body.signature_snapshot().file(id).unwrap().diagnostics(),
            header
        );
        assert!(body.diagnostics().is_empty(), "{:?}", body.diagnostics());
        assert_eq!(body.eligibility(), BodyEligibility::Unavailable);

        let full = db
            .snapshot(sources.snapshot(), &Default::default())
            .unwrap();
        let analysis = full.file(id).unwrap();
        assert_eq!(analysis.result().diagnostics(), header);
        assert!(!analysis.declarations_eligible());
        let function = analysis
            .result()
            .facts()
            .lowered
            .module
            .functions
            .iter()
            .find(|f| f.name == selected)
            .unwrap();
        assert_eq!(
            analysis.body_eligibility(function.id),
            BodyEligibility::Unavailable
        );
    }
}

#[test]
fn declarations_follow_import_visibility_edits_and_keep_old_locations() {
    let mut sources = SourceDatabase::default();
    let mut insert = |name: &str, text: &str| {
        let path = format!("mem://{name}");
        sources
            .bind_module(
                &path,
                ModuleIdentity {
                    package: PackageId("pkg".into()),
                    path: vec![name.into()],
                },
            )
            .unwrap();
        sources.set(&path, text.into(), SourceLayer::Base).unwrap()
    };
    let dependency = insert("dep", "pub struct Data { val value: i32 }");
    let root = insert("root", "use pkg::dep::Data; fn pass(x: Data) -> Data { x }");
    let mut db = test_analysis();
    let first = query(&mut db, &sources);
    assert!(first.file(root).unwrap().diagnostics().is_empty());
    let old = first
        .file(dependency)
        .unwrap()
        .declarations()
        .iter()
        .find(|d| d.name == "Data")
        .unwrap()
        .clone();
    sources
        .set(
            "mem://dep",
            "// 中文😀\r\nstruct Data { val value: i32 }".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let second = query(&mut db, &sources);
    assert_eq!(
        first.file(root).unwrap().source().revision(),
        second.file(root).unwrap().source().revision()
    );
    assert!(
        second
            .file(root)
            .unwrap()
            .diagnostics()
            .iter()
            .any(|d| matches!(d.kind, DiagnosticKind::ImportNotPublic { .. }))
    );
    assert_eq!(first.declaration(&old.id), Some(&old));
    assert_ne!(
        second
            .declaration(&old.id)
            .unwrap()
            .source_location()
            .unwrap(),
        old.source_location().unwrap()
    );
    let fresh = query(&mut test_analysis(), &sources);
    assert_eq!(
        second.file(root).unwrap().diagnostics(),
        fresh.file(root).unwrap().diagnostics()
    );
    sources.close_overlay("mem://dep").unwrap();
    let restored = query(&mut db, &sources);
    assert!(restored.file(root).unwrap().diagnostics().is_empty());
}

#[test]
fn declaration_queries_keep_recovery_across_out_of_order_requests() {
    let mut sources = SourceDatabase::default();
    let id = sources
        .set(
            "recovery.kgr",
            "fn old() -> i32 { 1 }".into(),
            SourceLayer::Base,
        )
        .unwrap();
    let mut db = test_analysis();
    let old_source = sources.snapshot();
    let old = query(&mut db, &sources);
    sources
        .set(
            "recovery.kgr",
            "fn good() -> i32 { 42 } fn bad() { val x = ; }".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let latest = query(&mut db, &sources);
    assert!(
        latest
            .file(id)
            .unwrap()
            .names()
            .items
            .lookup("good", NameNamespace::Value)
            .is_some_and(|r| matches!(r.target(), Some(ResolvedName::Function(_))))
    );
    assert!(!latest.file(id).unwrap().diagnostics().is_empty());
    assert!(old.file(id).unwrap().diagnostics().is_empty());
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert!(matches!(
        db.declarations(old_source.clone(), &cancel),
        Err(AnalysisError::Cancelled)
    ));
    let stale = db.declarations(old_source, &Default::default()).unwrap();
    assert!(
        stale
            .file(id)
            .unwrap()
            .names()
            .items
            .lookup("old", NameNamespace::Value)
            .is_some_and(|r| matches!(r.target(), Some(ResolvedName::Function(_))))
    );
    let again = query(&mut db, &sources);
    assert_eq!(
        latest.file(id).unwrap().diagnostics(),
        again.file(id).unwrap().diagnostics()
    );
    assert_eq!(
        stale.file(id).unwrap().source().text(),
        old.file(id).unwrap().source().text()
    );
    assert_eq!(
        latest.file(id).unwrap().source().text(),
        again.file(id).unwrap().source().text()
    );
    assert_eq!(latest.revision(), sources.snapshot().revision());
}

#[test]
fn changing_parser_budget_only_affects_new_requests() {
    let mut sources = SourceDatabase::default();
    let id = sources
        .set(
            "budget.kgr",
            "fn good() -> i32 { 42 } @ @ fn later() -> i32 { 7 }".into(),
            SourceLayer::Base,
        )
        .unwrap();
    let mut db = test_analysis();
    let old = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let has_later = |snapshot: &AnalysisSnapshot| {
        snapshot
            .file(id)
            .unwrap()
            .result()
            .facts()
            .declarations
            .iter()
            .any(|d| d.name == "later")
    };
    assert!(has_later(&old));
    let mut fork = db.clone();
    fork.set_parse_limits(kagari_syntax::parser::ParseLimits {
        max_diagnostics: 0,
        ..Default::default()
    });
    let limited = fork
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    assert!(!has_later(&limited));
    assert!(has_later(&old));
    assert!(limited.check_program(id, &Default::default()).is_err());
    assert!(
        limited
            .file(id)
            .unwrap()
            .result()
            .diagnostics()
            .iter()
            .any(|d| matches!(
                d.kind,
                DiagnosticKind::CompileLimitExceeded {
                    resource: "parser diagnostics",
                    limit: 0
                }
            ))
    );
    let unchanged = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    assert!(has_later(&unchanged));
    fork.set_parse_limits(Default::default());
    let restored = fork
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    assert!(has_later(&restored));
    assert!(!has_later(&limited));
    assert!(
        restored
            .file(id)
            .unwrap()
            .result()
            .diagnostics()
            .iter()
            .all(|d| !matches!(d.kind, DiagnosticKind::CompileLimitExceeded { .. }))
    );
}

#[test]
fn default_analysis_has_no_implicit_native_catalog() {
    let mut sources = SourceDatabase::default();
    sources
        .set(
            "main.kgr",
            "fn value(x: Option<i32>) -> Option<i32> { x }".into(),
            SourceLayer::Base,
        )
        .unwrap();
    let mut database = AnalysisDatabase::default();
    let root = sources.snapshot().files().next().unwrap().id();
    let declarations = query(&mut database, &sources);
    let source_files = 1 + database.inputs().core_modules().len();
    assert_eq!(declarations.files().count(), source_files);
    assert!(declarations.native_modules().is_empty());
    let analyzed = database
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    assert!(
        !analyzed
            .file(root)
            .unwrap()
            .result()
            .diagnostics()
            .is_empty()
    );
    database.set_native_modules(standard_modules());
    let installed = database
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    assert!(
        installed
            .file(root)
            .unwrap()
            .result()
            .diagnostics()
            .is_empty()
    );
    assert_eq!(declarations.files().count(), source_files);
}
