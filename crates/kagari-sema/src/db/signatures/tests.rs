use super::*;
use crate::db::ProjectView;
use crate::db::SemanticDb;
use crate::{
    declarations::DeclarationId,
    tests::{authored_sources, with_foundation_sources, with_standard_sources},
    typeck::scalar::ScalarValue,
};
use kagari_base::{identity::ModuleIdentity, span::Span};
use kagari_hir::hir::{ids::BodyOwner, item::Item};
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{
    scalar::{BuiltinType, IntegerType},
    ty::{Ty, TyKind},
};
use std::time::Instant;

mod derive;
mod overlap_derive;
mod predicates;

// DR07 removes one source gate per valid list. Keep every other diagnostic.
fn after_gates(diagnostics: &[Diagnostic], count: usize) -> &[Diagnostic] {
    let (gates, rest) = diagnostics.split_at(count);
    for gate in gates {
        assert!(
            matches!(&gate.kind, DiagnosticKind::UnknownAttribute { name } if name == "derive"),
            "{diagnostics:?}"
        );
    }
    rest
}

fn query(db: &mut SemanticDb, sources: &SourceDatabase) -> ProjectView {
    db.snapshot(
        with_foundation_sources(sources.snapshot()),
        &Default::default(),
    )
    .unwrap()
}

#[test]
fn provider_projection_rejects_nested_recovery_in_a_signature_snapshot() {
    use crate::compile_input::{program::SourceInputError, provider::project_provider_modules};

    let mut sources = SourceDatabase::default();
    let id = sources
        .set(
            "provider.kgr",
            include_str!("../../../tests/fixtures/native/provider_scope.kgr").into(),
            SourceLayer::Base,
        )
        .unwrap();
    let cancel = CancellationToken::default();
    let snapshot = SemanticDb::default()
        .snapshot(sources.snapshot(), &cancel)
        .unwrap();
    project_provider_modules(&snapshot, [id], &cancel)
        .expect("valid Native and generic Script contracts");
    for recovery in [Ty::infer(23), Ty::unknown(), Ty::error()] {
        let mut forged = SemanticDb::default()
            .snapshot(sources.snapshot(), &cancel)
            .unwrap();
        let file = forged
            .test_signature_facts_mut(&cancel)
            .files
            .get_mut(&id)
            .unwrap();
        let signatures = &mut Arc::make_mut(&mut file.signatures).facts;
        let function = signatures
            .functions
            .iter_mut()
            .find(|function| function.name == "hp")
            .unwrap();
        function.return_type = Ty::tuple(vec![function.return_type.clone(), recovery]);
        assert!(matches!(
            project_provider_modules(&forged, [id], &cancel),
            Err(SourceInputError::InvalidModule(
                "unresolved callable signature"
            ))
        ));
    }
}

#[test]
fn retained_chain_analysis_reuses_visibility_rows() {
    const COUNT: usize = 24;
    let packages: Vec<_> = (0..COUNT).map(|i| format!("chain{i:02}")).collect();
    let aliases: Vec<_> = packages
        .windows(2)
        .map(|pair| (pair[0].as_str(), "next", pair[1].as_str()))
        .collect();
    let files = packages.iter().enumerate().map(|(i, package)| {
        let text = if i + 1 == COUNT {
            "pub fn witness() -> bool { true }"
        } else {
            "use next::entry::witness as dependency; pub fn witness() -> bool { dependency() }"
        };
        (package.as_str(), "entry", text)
    });
    let cancel = CancellationToken::default();
    let sources = authored_sources(&mut SourceDatabase::default(), files, &aliases);
    let project = SemanticDb::default().snapshot(sources, &cancel).unwrap();
    let modules: Vec<_> = packages
        .iter()
        .map(|package| ModuleIdentity::new(package.as_str(), ["entry"]).unwrap())
        .collect();
    let files: Vec<_> = modules
        .iter()
        .map(|module| project.module_graph().node(module).unwrap().file)
        .collect();
    let started = Instant::now();
    let signatures = project.signature_facts(&cancel).unwrap();
    let preparation = started.elapsed();
    assert_eq!(signatures.aggregates.reachability_stats().2, COUNT);
    project
        .analyze_modules(files.iter().copied(), &cancel)
        .unwrap();
    let retained: Vec<_> = files
        .iter()
        .map(|file| {
            let analysis = project.module(*file).unwrap().analyze(&cancel).unwrap();
            assert!(
                analysis.diagnostics().is_empty(),
                "{:?}",
                analysis.diagnostics()
            );
            analysis.facts()
        })
        .collect();
    let (bytes, rows, materializations) = retained[0].aggregates.reachability_stats();
    assert!((1..=1024 * 1024).contains(&bytes));
    assert_eq!((rows, materializations), (COUNT, COUNT));
    eprintln!(
        "{COUNT}-module chain: {preparation:?} signature preparation, {bytes} cached row bytes, {materializations} materializations"
    );
    for (i, analysis) in retained.into_iter().enumerate() {
        let catalog = analysis.aggregates.scope(&cancel).unwrap();
        assert!(catalog.includes_module(&modules[COUNT - 1]));
        assert_eq!(catalog.includes_module(&modules[0]), i == 0);
        assert_eq!(
            analysis.aggregates.reachability_stats(),
            (bytes, rows, materializations)
        );
    }
}

#[test]
fn implementation_overlap_reports_every_reachable_pair_at_its_defining_ranges() {
    let a = include_str!("../../../tests/fixtures/analysis/impl_overlap/a.kgr");
    let b = include_str!("../../../tests/fixtures/analysis/impl_overlap/b.kgr");
    let c = include_str!("../../../tests/fixtures/analysis/impl_overlap/c.kgr");
    // Each extension owns its concrete trait argument and sees the blanket impl,
    // but neither reaches the other extension until the app imports both.
    let sources = authored_sources(
        &mut SourceDatabase::default(),
        [
            (
                "app",
                "all",
                include_str!("../../../tests/fixtures/analysis/impl_overlap/all.kgr"),
            ),
            ("alpha", "a", a),
            ("beta", "b", b),
            ("common", "c", c),
            (
                "common",
                "api",
                include_str!("../../../tests/fixtures/analysis/impl_overlap/api.kgr"),
            ),
        ],
        &[
            ("app", "alpha", "alpha"),
            ("app", "beta", "beta"),
            ("alpha", "common", "common"),
            ("beta", "common", "common"),
        ],
    );
    let signatures = SemanticDb::default()
        .snapshot(with_foundation_sources(sources), &Default::default())
        .unwrap();
    let diagnostics = |package, module| {
        let identity = ModuleIdentity::new(package, [module]).unwrap();
        let file = signatures
            .modules()
            .find(|file| file.source().module_identity() == &identity)
            .unwrap();
        signatures
            .module(file.source().id())
            .unwrap()
            .signature_diagnostics(&Default::default())
            .unwrap()
    };
    let impl_range = |text: &str| Span::new(text.find("impl").unwrap(), text.trim_end().len());
    let location = |module, Span { start, end }| format!("{module} (bytes {start}..{end})");
    let blanket = location("common::c", impl_range(c));
    let conflict = |module, span| {
        format!(
            "overlapping implementations in {} and {blanket}",
            location(module, span)
        )
    };
    let expected = |reason, span| {
        let mut diagnostic = Diagnostic::error(DiagnosticKind::InvalidTraitImpl {
            trait_name: "Marker".into(),
            type_name: "i32".into(),
            reason,
        });
        diagnostic.span = span;
        diagnostic
    };
    let ac = conflict("alpha::a", impl_range(a));
    let bc = conflict("beta::b", impl_range(b));
    assert_eq!(
        diagnostics("app", "all"),
        &[expected(ac.clone(), None), expected(bc.clone(), None)]
    );
    assert_eq!(
        diagnostics("alpha", "a"),
        &[expected(ac, Some(impl_range(a)))]
    );
    assert_eq!(
        diagnostics("beta", "b"),
        &[expected(bc, Some(impl_range(b)))]
    );
    assert_eq!(diagnostics("common", "c"), &[]);
    assert_eq!(diagnostics("common", "api"), &[]);
}

#[test]
fn applied_bounds_are_signature_diagnostics_and_rebase_without_body_analysis() {
    let text = "use core::hash::{Hash};\nfn before() {} struct Key<T: Hash> { val value: T } struct Holder { val key: Key<f32> } enum Packet { Data(Key<f32>) } fn bad(x: Key<f32>) {} fn unresolved(x: Absent) {} fn good() -> i32 { 7 }";
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("applications.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let original = query(&mut db, &sources);
    let file = original.module(id).unwrap();
    assert_eq!(
        file.signature_diagnostics(&Default::default())
            .unwrap()
            .len(),
        4,
        "{:?}",
        file.signature_diagnostics(&Default::default()).unwrap()
    );
    assert_eq!(
        file.signatures(&Default::default())
            .unwrap()
            .diagnostics()
            .len(),
        4
    );
    assert_eq!(
        file.signature_diagnostics(&Default::default())
            .unwrap()
            .iter()
            .filter(|d| d.kind.code() == "E0225")
            .count(),
        3
    );
    let edit = text.replace("fn before() {}", "fn before() { val text = \"中文😀\"; }");
    sources
        .set("applications.kgr", edit.clone(), SourceLayer::Overlay)
        .unwrap();
    let changed = query(&mut db, &sources);
    let fresh = query(&mut SemanticDb::default(), &sources);
    assert_eq!(
        changed
            .module(id)
            .unwrap()
            .signature_diagnostics(&Default::default())
            .unwrap(),
        fresh
            .module(id)
            .unwrap()
            .signature_diagnostics(&Default::default())
            .unwrap()
    );
    let changed_diagnostics = changed
        .module(id)
        .unwrap()
        .signature_diagnostics(&Default::default())
        .unwrap();
    assert_eq!(changed_diagnostics.len(), 4);
    let shift = edit.len() - text.len();
    for (old, current) in file
        .signature_diagnostics(&Default::default())
        .unwrap()
        .iter()
        .zip(changed_diagnostics)
    {
        assert_eq!(old.kind, current.kind);
        let old_span = old.span.unwrap();
        let current_span = current.span.unwrap();
        assert_eq!(
            (current_span.start, current_span.end),
            (old_span.start + shift, old_span.end + shift)
        );
        assert_eq!(
            &text[old_span.start..old_span.end],
            &edit[current_span.start..current_span.end]
        );
    }
    let full = db
        .snapshot(
            with_foundation_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    assert_eq!(
        full.module(id)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .len(),
        4
    );
    assert_eq!(
        full.module(id)
            .unwrap()
            .signature_diagnostics(&Default::default())
            .unwrap(),
        changed_diagnostics
    );
    sources
        .set(
            "applications.kgr",
            edit.replace("Key<f32>", "Key<i32>")
                .replace("Absent", "i32"),
            SourceLayer::Overlay,
        )
        .unwrap();
    assert!(
        query(&mut db, &sources)
            .module(id)
            .unwrap()
            .signature_diagnostics(&Default::default())
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        file.signature_diagnostics(&Default::default())
            .unwrap()
            .len(),
        4
    );
}

#[test]
fn imported_applied_bound_changes_invalidate_signature_diagnostics() {
    let mut sources = SourceDatabase::default();
    for name in ["types", "facade", "user"] {
        sources
            .bind_module(
                &format!("mem://{name}"),
                ModuleIdentity::new("pkg", [name]).unwrap(),
            )
            .unwrap();
    }
    let _types_id = sources
        .set(
            "mem://types",
            "pub struct Key<T> { val value: T }".into(),
            SourceLayer::Base,
        )
        .unwrap();
    sources
        .set(
            "mem://facade",
            "pub use pkg::types::Key;".into(),
            SourceLayer::Base,
        )
        .unwrap();
    let id = sources
        .set(
            "mem://user",
            "use pkg::facade::Key; fn accept(x: Key<f32>) {}".into(),
            SourceLayer::Base,
        )
        .unwrap();
    let mut db = SemanticDb::default();
    let original = query(&mut db, &sources);
    assert!(
        original
            .module(id)
            .unwrap()
            .signature_diagnostics(&Default::default())
            .unwrap()
            .is_empty()
    );

    sources
        .set(
            "mem://types",
            "use core::hash::Hash; pub struct Key<T: Hash> { val value: T }".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let changed = query(&mut db, &sources);
    assert_eq!(
        changed
            .module(id)
            .unwrap()
            .signature_diagnostics(&Default::default())
            .unwrap()
            .len(),
        1
    );

    assert_eq!(
        changed
            .module(id)
            .unwrap()
            .signature_diagnostics(&Default::default())
            .unwrap()[0]
            .kind
            .code(),
        "E0225"
    );
    assert!(
        original
            .module(id)
            .unwrap()
            .signature_diagnostics(&Default::default())
            .unwrap()
            .is_empty()
    );
    let fresh = query(&mut SemanticDb::default(), &sources);
    assert_eq!(
        changed
            .module(id)
            .unwrap()
            .signature_diagnostics(&Default::default())
            .unwrap(),
        fresh
            .module(id)
            .unwrap()
            .signature_diagnostics(&Default::default())
            .unwrap()
    );
    sources
        .set(
            "mem://types",
            "pub struct Key<T> { val value: T }".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    assert!(
        query(&mut db, &sources)
            .module(id)
            .unwrap()
            .signature_diagnostics(&Default::default())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn signatures_own_constraints_for_shadowed_parameters_before_body_analysis() {
    for header in [
        "impl<T: Eq + Hash> HashSet<T>",
        "impl<T> HashSet<T> where T: Eq + Hash",
    ] {
        let text = format!(
            "use std::collections::HashSet; use core::hash::Hash; trait Get {{ fn get(self) -> i32; }} {header} {{ fn size<T: Get>(self, value: T) -> i32 {{ value.get() }} }} fn bad() {{ missing }}"
        );
        let mut sources = SourceDatabase::default();
        let id = sources.set("bounds.kgr", text, SourceLayer::Base).unwrap();
        let cancel = CancellationToken::default();
        let snapshot = SemanticDb::default()
            .snapshot(with_standard_sources(sources.snapshot()), &cancel)
            .unwrap();
        let file = snapshot.module(id).unwrap();
        let diagnostics = file.signature_diagnostics(&cancel).unwrap();
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        let method = file
            .signatures(&cancel)
            .unwrap()
            .functions()
            .iter()
            .find(|f| f.name == "size")
            .unwrap();
        let TyKind::Struct(receiver) = method.params[0].ty.kind() else {
            panic!("receiver");
        };
        let TyKind::Parameter(outer) = receiver.arguments[0].kind() else {
            panic!("impl binder");
        };
        let TyKind::Parameter(inner) = method.params[1].ty.kind() else {
            panic!("method binder");
        };
        assert_ne!(outer, inner);
        assert!(matches!(method.bounds[&outer.as_type()].as_slice(), [_, _]));
        assert!(matches!(method.bounds[&inner.as_type()].as_slice(), [_]));
        assert_eq!(method.bounds.len(), 2);
        let analysis = file.analyze(&cancel).unwrap();
        let [error] = analysis.diagnostics() else {
            panic!(
                "expected only the unrelated body error: {:?}",
                analysis.diagnostics()
            );
        };
        assert!(matches!(&error.kind, DiagnosticKind::UnknownName { name } if name == "missing"));
        let checked = analysis
            .facts()
            .typed
            .signatures
            .functions()
            .iter()
            .find(|f| f.name == "size")
            .unwrap();
        assert_eq!(method.bounds, checked.bounds);
    }
}

#[test]
fn signature_bounds_stay_stable_across_body_edits_and_govern_calls() {
    let text = include_str!("../../../tests/fixtures/analysis/signature-body-replay.kgr");
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("bound-edit.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let old = query(&mut db, &sources);
    let original = old
        .module(id)
        .unwrap()
        .signatures(&Default::default())
        .unwrap()
        .functions()
        .iter()
        .find(|f| f.name == "pass")
        .unwrap();
    sources
        .set(
            "bound-edit.kgr",
            text.replace("    x\n", "    val same = x; same\n"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let edited = query(&mut db, &sources);
    let unchanged = edited
        .module(id)
        .unwrap()
        .signatures(&Default::default())
        .unwrap()
        .functions()
        .iter()
        .find(|f| f.name == "pass")
        .unwrap();
    assert_eq!(original.bounds, unchanged.bounds);
    let good = db
        .snapshot(
            with_foundation_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    assert!(
        good.module(id)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );

    // A new local signature is not part of the workspace key. Its application
    // must still be checked even when the global type surfaces replay.
    sources
        .set(
            "bound-edit.kgr",
            text.replace("pass(7)", "fn local(value: Key<f32>) {} pass(7)"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let local = query(&mut db, &sources);
    let cold = query(&mut SemanticDb::default(), &sources);
    let diagnostics = local
        .module(id)
        .unwrap()
        .signature_diagnostics(&Default::default())
        .unwrap();
    assert!(diagnostics.iter().any(|error| error.kind.code() == "E0225"));
    assert!(local.signature_reuse().unwrap().type_surfaces);
    assert_eq!(
        diagnostics,
        cold.module(id)
            .unwrap()
            .signature_diagnostics(&Default::default())
            .unwrap()
    );

    sources
        .set(
            "bound-edit.kgr",
            text.replace("T: Eq + Hash", "T: Get"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let changed = query(&mut db, &sources);
    let current = changed
        .module(id)
        .unwrap()
        .signatures(&Default::default())
        .unwrap()
        .functions()
        .iter()
        .find(|f| f.name == "pass")
        .unwrap();
    assert_ne!(original.bounds, current.bounds);
    let bad = db
        .snapshot(
            with_foundation_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let analysis = bad.module(id).unwrap();
    assert!(
        analysis
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .any(|d| d.kind.code() == "E0225")
    );
    let fresh = query(&mut SemanticDb::default(), &sources);
    changed
        .module(id)
        .unwrap()
        .signatures(&Default::default())
        .unwrap()
        .assert_same_source_facts(
            fresh
                .module(id)
                .unwrap()
                .signatures(&Default::default())
                .unwrap(),
            changed.module(id).unwrap().lowered().module.nodes.arena(),
            fresh.module(id).unwrap().lowered().module.nodes.arena(),
        );
}

#[test]
fn independent_signature_query_preserves_errors_without_body_analysis() {
    let mut sources = SourceDatabase::default();
    let text = "fn bad(x: Absent) -> Absent { missing } const BAD: i32 = 1 / 0; fn good(x: i32) -> i32 { val local = x; local }";
    let id = sources
        .set("signatures.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let signatures = query(&mut db, &sources);
    let file = signatures.module(id).unwrap();
    let declarations = signatures.module(id).unwrap();
    assert!(std::ptr::eq(file.lowered(), declarations.lowered()));
    assert!(
        file.declarations()
            .iter()
            .all(|d| !matches!(d.id, DeclarationId::Binding(_)))
    );
    assert_eq!(
        file.signature_diagnostics(&Default::default())
            .unwrap()
            .len(),
        2
    );
    assert!(
        file.signature_diagnostics(&Default::default())
            .unwrap()
            .iter()
            .all(|d| matches!(d.kind, DiagnosticKind::UnknownType { .. }))
    );
    let good = file
        .signatures(&Default::default())
        .unwrap()
        .functions()
        .iter()
        .find(|f| f.name == "good")
        .unwrap();
    assert_eq!(good.return_type, Ty::builtin(BuiltinType::I32));

    let full = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    assert_eq!(
        file.signature_diagnostics(&Default::default()).unwrap(),
        full.module(id)
            .unwrap()
            .signature_diagnostics(&Default::default())
            .unwrap()
    );
    assert!(std::ptr::eq(
        full.module(id)
            .unwrap()
            .signatures(&Default::default())
            .unwrap(),
        full.module(id)
            .unwrap()
            .signatures(&Default::default())
            .unwrap()
    ));
    assert!(std::ptr::eq(
        full.module(id).unwrap().lowered(),
        full.module(id)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .facts()
            .lowered
            .as_ref(),
    ));
    let diagnostics = full
        .module(id)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .diagnostics();
    assert!(
        diagnostics
            .iter()
            .any(|d| matches!(&d.kind, DiagnosticKind::UnknownName { name } if name == "missing"))
    );
    assert!(diagnostics.iter().any(|d| matches!(&d.kind, DiagnosticKind::InvalidConstInitializer { const_name, .. } if const_name == "BAD")));
}

#[test]
fn constant_annotation_keeps_impl_self_type_in_signatures_and_initializers() {
    let mut sources = SourceDatabase::default();
    let id = sources
        .set(
            "limits.kgr",
            include_str!("../../../tests/fixtures/analysis/associated-constant-self-type.kgr")
                .into(),
            SourceLayer::Base,
        )
        .unwrap();
    let mut db = SemanticDb::default();
    let cancel = CancellationToken::default();
    let signatures = db.snapshot(sources.snapshot(), &cancel).unwrap();
    let file = signatures.module(id).unwrap();
    let member = &file.lowered().module.headers.impls[0].associated_consts[0];
    let initializer = member.initializer.unwrap();
    let facts = file
        .signatures(&Default::default())
        .unwrap()
        .signature_facts();
    let expected = Ty::builtin(BuiltinType::I32);
    assert_eq!(
        facts.type_ref(member.ty).map(|fact| &fact.ty),
        Some(&expected)
    );
    assert!(
        file.signature_diagnostics(&Default::default())
            .unwrap()
            .is_empty(),
        "{:?}",
        file.signature_diagnostics(&Default::default()).unwrap()
    );

    let snapshot = db.snapshot(sources.snapshot(), &cancel).unwrap();
    let result = snapshot
        .module(id)
        .unwrap()
        .analyze(&Default::default())
        .unwrap();
    assert!(
        result.diagnostics().is_empty(),
        "{:?}",
        result.diagnostics()
    );
    assert_eq!(
        result.facts().typed.consts().get(&initializer),
        Some(&expected)
    );
    assert_eq!(
        result.facts().typed.const_values().get(&initializer),
        Some(&ScalarValue::integer(1, IntegerType::I32).unwrap())
    );
}

#[test]
fn constant_missing_initializer_diagnostic_stays_with_its_owner() {
    let mut sources = SourceDatabase::default();
    let id = sources
        .set(
            "constants.kgr",
            include_str!("../../../tests/fixtures/analysis/constant-missing-initializer.kgr")
                .into(),
            SourceLayer::Base,
        )
        .unwrap();
    let snapshot = SemanticDb::default()
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let result = snapshot
        .module(id)
        .unwrap()
        .analyze(&Default::default())
        .unwrap();
    let facts = result.facts();
    let module = &facts.lowered.module;
    let [good, bad] = module.headers.consts.as_slice() else {
        panic!("expected both constants after parser recovery");
    };
    let body = |id| facts.typed.body(BodyOwner::Const(id)).unwrap();
    assert!(
        body(good.id).diagnostics().is_empty(),
        "unexpected diagnostics for GOOD: {:?}",
        body(good.id).diagnostics()
    );
    let diagnostics = body(bad.id).diagnostics();
    let [expected_expression, invalid_initializer] = diagnostics else {
        panic!("unexpected diagnostics for BAD: {diagnostics:?}");
    };
    assert_eq!(expected_expression.kind, DiagnosticKind::ExpectedExpression);
    assert!(matches!(
        &invalid_initializer.kind,
        DiagnosticKind::InvalidConstInitializer { const_name, reason }
            if const_name == "BAD" && reason == "unsupported const initializer expression"
    ));
    for error in diagnostics {
        let projected = error.project(module, BodyOwner::Const(bad.id));
        assert_eq!(projected.span, module.item_site(Item::Const(bad.id)).name);
        assert!(result.diagnostics().contains(&projected));
    }
}

#[test]
fn selected_environment_prepares_local_and_referenced_constant_owners() {
    let sources = authored_sources(
        &mut SourceDatabase::default(),
        [
            (
                "pkg",
                "client",
                "const LOCAL: i32 = 1 / 0; fn required() -> i32 { pkg::values::FIRST + pkg::values::SECOND }",
            ),
            (
                "pkg",
                "values",
                "const BASE: i32 = 40; pub const FIRST: i32 = BASE + 1; pub const SECOND: i32 = BASE + 2;",
            ),
            (
                "pkg",
                "members",
                "pub struct Limits {} impl Limits { pub const MAX: i32 = 3; }",
            ),
            (
                "pkg",
                "hidden",
                "struct Hidden {} impl Hidden { const BAD: i32 = 1 / 0; }",
            ),
        ],
        &[],
    );
    let cancel = CancellationToken::default();
    let mut db = SemanticDb::default();
    let signatures = db.snapshot(sources, &cancel).unwrap();
    let file_id = |name| {
        let identity = ModuleIdentity::new("pkg", [name]).unwrap();
        signatures.module_graph().node(&identity).unwrap().file
    };
    let [client, values, members, hidden] = ["client", "values", "members", "hidden"].map(file_id);
    let signatures = signatures.signature_facts(&cancel).unwrap();
    let selected = signatures
        .body_environments(
            &[client].into_iter().collect(),
            Default::default(),
            |_| None,
            &cancel,
        )
        .unwrap();
    assert_eq!(selected.len(), 1);
    let environment = &selected[&client];
    for (owner, name, value) in [
        (values, "FIRST", 41),
        (values, "SECOND", 42),
        (members, "MAX", 3),
    ] {
        let declaration = signatures.files[&owner]
            .declarations()
            .iter()
            .find(|declaration| declaration.name == name)
            .unwrap();
        let DeclarationId::Definition(id) = &declaration.id else {
            panic!("expected a definition for {name}");
        };
        let imported = environment.imported_constants.get(id).unwrap();
        assert_eq!(
            imported.value,
            ScalarValue::integer(value, IntegerType::I32).unwrap()
        );
    }

    let cache = signatures.cache.as_ref().unwrap();
    let hidden_key = signatures.files[&hidden]
        .constant_key(cache, Default::default(), &cancel)
        .unwrap()
        .unwrap();
    assert!(cache.constants(&hidden_key).is_none());

    let full = signatures
        .body_environments(
            &signatures.files.keys().copied().collect(),
            Default::default(),
            |_| None,
            &cancel,
        )
        .unwrap();
    assert_eq!(full.len(), signatures.files.len());
    for (environment, name) in [(environment, "LOCAL"), (&full[&hidden], "BAD")] {
        assert!(matches!(
            environment.constants.as_ref().unwrap().diagnostics.as_slice(),
            [diagnostic] if matches!(&diagnostic.kind, DiagnosticKind::InvalidConstInitializer { const_name, reason } if const_name == name && reason == "integer division by zero")
        ));
    }
}

#[test]
fn signatures_add_imported_type_facts_without_changing_declarations() {
    let mut sources = SourceDatabase::default();
    let mut ids = Vec::new();
    let user = include_str!("../../../tests/fixtures/analysis/records/user.kgr");
    for (name, text) in [
        (
            "types",
            include_str!("../../../tests/fixtures/analysis/records/types.kgr"),
        ),
        ("user", user),
    ] {
        let path = format!("mem://{name}");
        sources
            .bind_module(&path, ModuleIdentity::new("pkg", [name]).unwrap())
            .unwrap();
        ids.push(sources.set(&path, text.into(), SourceLayer::Base).unwrap());
    }
    let [provider, user]: [FileId; 2] = ids.try_into().unwrap();
    let mut db = SemanticDb::default();
    let checked = query(&mut db, &sources);
    let declarations = &checked;
    let headers = declarations.module(user).unwrap();
    let file = checked.module(user).unwrap();
    assert!(
        file.signature_diagnostics(&Default::default())
            .unwrap()
            .is_empty(),
        "{:?}",
        file.signature_diagnostics(&Default::default()).unwrap()
    );
    assert_ne!(
        file.signature_declarations(&Default::default())
            .unwrap()
            .imported_types(),
        headers.declarations().imported_types()
    );
    let data = declarations
        .module(provider)
        .unwrap()
        .declarations()
        .iter()
        .find(|declaration| declaration.name == "Data")
        .unwrap();
    let pass = file
        .signatures(&Default::default())
        .unwrap()
        .functions()
        .iter()
        .find(|f| f.name == "pass")
        .unwrap();
    let TyKind::Struct(nominal) = pass.return_type.kind() else {
        panic!("expected the imported Data type");
    };
    assert_eq!(
        data.id,
        DeclarationId::Definition(nominal.declaration.clone())
    );
    assert_eq!(pass.params[0].ty, pass.return_type);
}

#[test]
fn older_or_cancelled_signature_requests_preserve_each_revisions_facts() {
    let mut sources = SourceDatabase::default();
    let id = sources
        .set(
            "race.kgr",
            "fn value() -> i32 { 1 }".into(),
            SourceLayer::Base,
        )
        .unwrap();
    let old_source = sources.snapshot();
    let mut db = SemanticDb::default();
    let original = query(&mut db, &sources);
    sources
        .set(
            "race.kgr",
            "fn value() -> bool { true }".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let latest = query(&mut db, &sources);
    let token = CancellationToken::default();
    token.cancel();
    assert!(matches!(
        db.snapshot(old_source.clone(), &token),
        Err(AnalysisError::Cancelled)
    ));
    let stale = db.snapshot(old_source, &Default::default()).unwrap();
    let again = query(&mut db, &sources);
    assert_eq!(stale.revision(), original.revision());
    assert_eq!(again.revision(), latest.revision());
    for (snapshot, expected) in [
        (&original, BuiltinType::I32),
        (&stale, BuiltinType::I32),
        (&latest, BuiltinType::Bool),
        (&again, BuiltinType::Bool),
    ] {
        let signature = &snapshot
            .module(id)
            .unwrap()
            .signatures(&Default::default())
            .unwrap()
            .functions()[0];
        assert_eq!(signature.return_type, Ty::builtin(expected));
    }
}
