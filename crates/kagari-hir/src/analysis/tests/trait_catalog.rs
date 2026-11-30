use crate::analysis::*;
use crate::{
    aggregates::traits::MethodDefault,
    analysis::body::FunctionAnalysis,
    declarations::DeclarationId,
    semantic::signatures::FunctionImplementation,
    tests::{authored_sources, with_foundation_sources, with_standard_sources},
    typeck::table::CallTarget,
    types::TypeId,
};
use kagari_common::identity::{ModuleIdentity, PackageId};
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::scalar::BuiltinType;

fn insert(sources: &mut SourceDatabase, name: &str, text: &str) -> FileId {
    sources
        .bind_module(
            name,
            ModuleIdentity {
                package: PackageId("pkg".into()),
                path: vec![name.into()],
            },
        )
        .unwrap();
    sources.set(name, text.into(), SourceLayer::Base).unwrap()
}

fn analyze(db: &mut AnalysisDatabase, sources: &SourceDatabase) -> AnalysisSnapshot {
    db.snapshot(
        with_standard_sources(sources.snapshot()),
        &Default::default(),
    )
    .unwrap()
}

#[test]
fn source_trait_defaults_keep_their_owners_and_body_check_boundaries() {
    let mut docs = SourceDatabase::default();
    let provider = include_str!("../../../tests/fixtures/native/defaults.kgr");
    let invalid = include_str!("../../../tests/fixtures/native/defaults_invalid.kgr");
    let consumer = include_str!("../../../tests/fixtures/native/defaults_client.kgr");
    let capture = |docs: &mut SourceDatabase, provider| {
        with_foundation_sources(authored_sources(
            docs,
            [("demo", "bindings", provider), ("pkg", "root", consumer)],
            &[("pkg", "demo", "demo")],
        ))
    };
    let sources = capture(&mut docs, provider);
    let root = sources
        .files()
        .find(|file| file.module_identity().package.0 == "pkg")
        .unwrap()
        .id();
    let provider = sources
        .files()
        .find(|file| file.module_identity().package.0 == "demo")
        .unwrap()
        .id();
    let cancel = CancellationToken::default();
    let mut db = AnalysisDatabase::default();
    let snapshot = db.snapshot(sources, &cancel).unwrap();
    let file = snapshot.file(root).unwrap();
    assert!(
        file.result().diagnostics().is_empty(),
        "{:?}",
        file.result().diagnostics()
    );
    let authoring_catalog = file.to_unverified(&Default::default()).unwrap();
    let definitions = authoring_catalog.definitions();
    let catalog = &authoring_catalog.records().facts().aggregates;
    let implementation = catalog
        .implementations()
        .find(|item| {
            definitions.resolve(item.id).unwrap().module()
                == file.result().facts().lowered.source.module_identity()
        })
        .unwrap();
    assert!(implementation.methods.is_empty());
    assert_eq!(
        catalog
            .implementation_methods(definitions, implementation)
            .len(),
        3
    );
    assert!(
        file.result()
            .facts()
            .typed
            .signatures
            .functions()
            .is_empty()
    );
    let contract = catalog
        .trait_(&implementation.trait_type.declaration)
        .unwrap();
    assert_eq!(contract.methods.len(), 3);
    for method in &contract.methods {
        let position = method.declaration.source_location().unwrap();
        assert_eq!(position.file, provider);
        if method.name == "native_read" {
            assert!(matches!(method.default, Some(MethodDefault::Native(_))));
        } else {
            assert!(matches!(method.default, Some(MethodDefault::Script)));
        }
    }
    let native = snapshot.file(provider).unwrap();
    let native_facts = native.result().facts();
    let native_read = native_facts
        .lowered
        .module
        .functions
        .iter()
        .find(|f| f.name == "native_read")
        .unwrap();
    assert!(native_read.implementation.script_body().is_none());
    let defaults = || {
        native
            .result()
            .facts()
            .typed
            .signatures
            .functions()
            .iter()
            .filter(|function| matches!(function.implementation, FunctionImplementation::Script))
    };
    assert!(defaults().all(|function| {
        native
            .result()
            .facts()
            .typed
            .type_table
            .call_resolution(
                native
                    .result()
                    .facts()
                    .lowered
                    .module
                    .block(
                        native.result().facts().lowered.module.functions[function.id.index()]
                            .implementation
                            .script_body()
                            .unwrap(),
                    )
                    .tail_expr
                    .unwrap(),
            )
            .is_some()
    }));

    // The extra bound is legal on the helper, but the first default cannot prove it for Self.
    let sources = capture(&mut docs, invalid);
    let signatures = db.signatures(sources.clone(), &cancel).unwrap();
    let native_file = provider;
    let signature_file = signatures.file(native_file).unwrap();
    assert!(
        signature_file.diagnostics().is_empty(),
        "{:?}",
        signature_file.diagnostics()
    );
    let methods = signature_file.signatures().facts().functions();
    assert_eq!(
        methods
            .iter()
            .filter(|method| matches!(method.name.as_str(), "read" | "fixed")
                && matches!(method.implementation, FunctionImplementation::Script))
            .count(),
        2
    );
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert!(matches!(
        db.snapshot(sources.clone(), &cancel),
        Err(AnalysisError::Cancelled)
    ));
    let failed = db.snapshot(sources, &Default::default()).unwrap();
    let failed = failed.file(native_file).unwrap();
    assert!(
        failed
            .result()
            .diagnostics()
            .iter()
            .any(|diagnostic| matches!(
                &diagnostic.kind,
                DiagnosticKind::GenericBoundNotSatisfied { trait_name, .. } if trait_name == "Hash"
            )),
        "{:?}",
        failed.result().diagnostics()
    );
    for (name, valid) in [("read", false), ("fixed", true)] {
        let function = failed
            .result()
            .facts()
            .typed
            .signatures
            .functions()
            .iter()
            .find(|function| function.name == name)
            .unwrap();
        assert_eq!(
            failed
                .result()
                .facts()
                .typed
                .valid_bodies
                .contains(&function.id),
            valid,
            "{name}"
        );
    }
    assert!(defaults().all(|function| {
        native
            .result()
            .facts()
            .typed
            .type_table
            .call_resolution(
                native
                    .result()
                    .facts()
                    .lowered
                    .module
                    .block(
                        native.result().facts().lowered.module.functions[function.id.index()]
                            .implementation
                            .script_body()
                            .unwrap(),
                    )
                    .tail_expr
                    .unwrap(),
            )
            .is_some()
    }));
}

#[test]
fn adding_a_script_default_satisfies_old_impls_without_changing_method_identity() {
    let mut sources = SourceDatabase::default();
    let text = "trait Action { fn act(self) -> i32; } struct Point {} impl Action for Point {}";
    let root = insert(&mut sources, "root", text);
    let mut db = AnalysisDatabase::default();
    let old = analyze(&mut db, &sources);
    sources
        .set(
            "root",
            text.replace("-> i32;", "-> i32 { 1 }"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let new = analyze(&mut db, &sources);
    let before = old.file(root).unwrap();
    let after = new.file(root).unwrap();
    assert!(!before.result().diagnostics().is_empty());
    assert!(
        after.result().diagnostics().is_empty(),
        "{:?}",
        after.result().diagnostics()
    );
    let authoring_before = before.to_unverified(&Default::default()).unwrap();
    let before = &authoring_before.records().facts().aggregates;
    let authoring_after = after.to_unverified(&Default::default()).unwrap();
    let after = &authoring_after.records().facts().aggregates;
    let a = before
        .traits()
        .find(|item| item.declaration.name == "Action")
        .unwrap();
    let b = after
        .traits()
        .find(|item| item.declaration.name == "Action")
        .unwrap();
    assert_eq!(a.methods[0].id, b.methods[0].id);
    assert_eq!(a.methods[0].default, None);
    assert_eq!(b.methods[0].default, Some(MethodDefault::Script));
}

#[test]
fn method_catalog_preserves_checked_bounds_beside_an_invalid_constraint() {
    let mut sources = SourceDatabase::default();
    let root = insert(
        &mut sources,
        "root",
        "use core::cmp::Eq; use core::hash::Hash; trait Reader<T: Eq + Hash> { fn read<U>(self, value: U) -> U where U: Missing + Eq + Hash; }",
    );
    let snapshot = analyze(&mut AnalysisDatabase::default(), &sources);
    let file = snapshot.file(root).unwrap();
    assert_eq!(file.result().diagnostics().len(), 1);
    assert_eq!(
        file.result().diagnostics()[0].kind.code(),
        "KG_TYPE_UNKNOWN_TRAIT"
    );
    let authoring_facts = file.to_unverified(&Default::default()).unwrap();
    let facts = authoring_facts.records().facts();
    let method = &facts
        .aggregates
        .traits()
        .find(|t| t.declaration.name == "Reader")
        .unwrap()
        .methods[0];
    let signature = facts
        .typed
        .signatures
        .functions()
        .iter()
        .find(|f| f.name == "read")
        .unwrap();
    assert_eq!(method.bounds, signature.bounds);
    assert_eq!(method.bounds.len(), 2);
    for parameter in &method.generic_params {
        assert!(matches!(
            method.bounds[&crate::types::TypeId::Generic(parameter.clone())].as_slice(),
            [_, _]
        ));
    }
    assert_ne!(
        method.generic_params[0].owner,
        method.generic_params[1].owner
    );
    assert!(file.result().clone().into_codegen().is_err());
}

#[test]
fn duplicate_trait_and_impl_methods_are_diagnosed_before_codegen() {
    for text in [
        "trait View { fn get(self) -> i32; fn get(self) -> bool; } fn call(x: View) { x.get(); }",
        "struct Point {} impl Point { fn get(self) -> i32 { 1 } fn get(self) -> i32 { 2 } }",
    ] {
        let mut sources = SourceDatabase::default();
        let file = insert(&mut sources, "root", text);
        let snapshot = analyze(&mut AnalysisDatabase::default(), &sources);
        let file = snapshot.file(file).unwrap();
        assert!(
            file.result()
                .diagnostics()
                .iter()
                .any(|d| d.kind.code() == "KG_RESOLVE_DUPLICATE_METHOD")
        );
        assert!(file.result().clone().into_codegen().is_err());
    }
}

#[test]
fn imported_method_contract_edits_invalidate_consumers_and_preserve_old_snapshots() {
    let mut sources = SourceDatabase::default();
    let library = "pub trait View { fn read(self) -> i32; } fn helper() -> i32 { 1 }";
    insert(&mut sources, "lib", library);
    let text = "use pkg::lib::View; fn read(x: View) -> i32 { x.read() }";
    let root = insert(&mut sources, "root", text);
    let mut db = AnalysisDatabase::default();
    let declarations = db
        .declarations(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let DeclarationId::Definition(owner) = declarations
        .file(root)
        .unwrap()
        .declarations()
        .iter()
        .find(|d| d.name == "read")
        .unwrap()
        .id
    else {
        panic!("function");
    };
    let body = db
        .body(
            with_standard_sources(sources.snapshot()),
            &owner,
            &Default::default(),
        )
        .unwrap()
        .unwrap();
    let call = |body: &FunctionAnalysis, return_type| {
        let module = &body.lowered().module;
        let function = &module.functions[body.function().index()];
        let tail = module
            .block(function.implementation.script_body().unwrap())
            .tail_expr
            .unwrap();
        let call = body.type_table().call_resolution(tail).unwrap();
        assert!(matches!(call.target, CallTarget::TraitMethod { .. }));
        assert_eq!(
            call.signature.unwrap().return_type,
            TypeId::Builtin(return_type)
        );
        call.target
    };
    assert!(body.diagnostics().is_empty());
    let target = call(&body, BuiltinType::I32);
    sources
        .set(
            "lib",
            library.replace("{ 1 }", "{ val x = 2; x }"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let refreshed = db
        .body(
            with_standard_sources(sources.snapshot()),
            &owner,
            &Default::default(),
        )
        .unwrap()
        .unwrap();
    assert!(refreshed.diagnostics().is_empty());
    assert_eq!(call(&refreshed, BuiltinType::I32), target);
    sources
        .set(
            "lib",
            library.replace("fn read(self) -> i32", "fn read(self) -> String"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let invalidated = db
        .body(
            with_standard_sources(sources.snapshot()),
            &owner,
            &Default::default(),
        )
        .unwrap()
        .unwrap();
    assert_eq!(call(&invalidated, BuiltinType::String), target);
    assert_eq!(call(&body, BuiltinType::I32), target);
    assert!(
        invalidated
            .diagnostics()
            .iter()
            .any(|d| d.kind.code() == "KG_TYPE_RETURN_TYPE_MISMATCH")
    );
    let mut fresh_db = AnalysisDatabase::default();
    let fresh_declarations = fresh_db
        .declarations(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let query = invalidated.definitions().resolve(owner).unwrap().to_path();
    let fresh_owner = fresh_declarations
        .file(root)
        .unwrap()
        .declarations()
        .definitions()
        .lookup(&query)
        .unwrap();
    let fresh = fresh_db
        .body(
            with_standard_sources(sources.snapshot()),
            &fresh_owner,
            &Default::default(),
        )
        .unwrap()
        .unwrap();
    invalidated.type_table().assert_same_source_facts(
        invalidated.definitions(),
        fresh.type_table(),
        fresh.definitions(),
        invalidated.lowered().module.nodes.arena(),
        fresh.lowered().module.nodes.arena(),
    );
}
