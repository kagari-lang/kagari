use super::*;
use crate::{
    aggregates::implementations::{ImplementationSearchContext, ImplementationSearchLimits},
    db::SemanticDb,
    tests::{
        import_test_identity, insert_import_test_source, with_foundation_sources,
        with_standard_sources,
    },
    typeck::table::CallTarget,
};
use kagari_hir::{
    hir::attribute::AttributeTarget,
    imports::{ModuleOrderError, ResolvedTarget},
};
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer, SourceSnapshot},
};
use kagari_types::{
    names::NameNamespace,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::ptr;

#[test]
fn new_import_competitor_rechecks_the_untouched_client() {
    let cancel = CancellationToken::default();
    let mut db = SemanticDb::default();
    let mut sources = SourceDatabase::default();
    let root = insert_import_test_source(
        &mut sources,
        "app",
        "use pkg::left::*; use pkg::right::*; fn read() -> i32 { select() }",
    );
    let provider = "pub fn select() -> i32 { 1 }";
    insert_import_test_source(&mut sources, "seed", provider);
    let glob = "pub use pkg::seed::*;";
    insert_import_test_source(&mut sources, "left", glob);
    insert_import_test_source(&mut sources, "right", "");
    let old = db.snapshot(sources.snapshot(), &cancel).unwrap();
    let baseline = old.check_program(root, &cancel).unwrap();
    let retained = old.source_reuse();
    let next = |sources: &SourceDatabase| {
        retained
            .snapshot(&mut SemanticDb::default(), sources.snapshot(), &cancel)
            .unwrap()
    };
    sources
        .set("mem://right", provider.into(), SourceLayer::Overlay)
        .unwrap();
    let conflict = next(&sources);
    let Err(ProgramCheckError::Graph(ModuleOrderError::InvalidImports(module))) =
        conflict.check_update(root, &baseline, &cancel)
    else {
        panic!("conflicting glob imports must fail before body checking");
    };
    let node = conflict.module_graph().node(&module).unwrap();
    assert_eq!(node.file, root);
    assert!(
        node.imports
            .diagnostics
            .iter()
            .any(|d| matches!(&d.kind, DiagnosticKind::DuplicateImport { name } if name=="select"))
    );
    // A move withdraws the original contribution and adds the new one in
    // the same revision. Keep both sides of the previous conflict in scope.
    sources
        .set("mem://seed", String::new(), SourceLayer::Overlay)
        .unwrap();
    let moved = next(&sources);
    let cold = SemanticDb::default()
        .snapshot(sources.snapshot(), &cancel)
        .unwrap();
    let moved_verdict = moved.check_root(root, &cancel).unwrap();
    assert_eq!(moved_verdict.errors, 0);
    assert_eq!(moved_verdict, cold.check_root(root, &cancel).unwrap());
    for view in [&moved, &cold] {
        let file = view.module(root).unwrap();
        let hit = file
            .names()
            .items
            .lookup("select", NameNamespace::Value)
            .unwrap();
        let ResolvedTarget::Source(item) = hit.target().unwrap() else {
            panic!("moved function");
        };
        assert_eq!(item.unit.file, sources.file_id("mem://right").unwrap());
    }
    sources.close_overlay("mem://seed").unwrap();
    sources.close_overlay("mem://right").unwrap();
    sources
        .set(
            "mem://left",
            format!("{glob} pub fn select() -> bool {{ true }}"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let shadow = next(&sources);
    assert!(ptr::eq(
        shadow.module(root).unwrap().lowered(),
        baseline.root().lowered.as_ref()
    ));
    let error = shadow.check_update(root, &baseline, &cancel).unwrap_err();
    let ProgramCheckError::Diagnostics(errors) = error else {
        panic!("{error:?}")
    };
    assert!(errors.iter().any(|e| e.file==root && matches!(&e.diagnostic.kind, DiagnosticKind::ReturnTypeMismatch {function_name,expected,found} if function_name=="read" && expected=="i32" && found=="bool")),"{errors:?}");
}

#[test]
fn unit_constructor_retarget_cannot_hide_behind_an_unchanged_type() {
    let cancel = CancellationToken::default();
    let mut db = SemanticDb::default();
    let mut sources = SourceDatabase::default();
    // Adding a Value must not invalidate the existing Type-only body.
    let record = "pub struct Token {} pub use pkg::fallback::*; fn make() -> Token { Token {} }";
    let root = insert_import_test_source(&mut sources, "app", record);
    insert_import_test_source(&mut sources, "fallback", "pub struct Token {}");
    let view = db.snapshot(sources.snapshot(), &cancel).unwrap();
    let before = view.check_program(root, &cancel).unwrap();
    let app = import_test_identity("app");
    sources
        .set(
            "mem://app",
            record.replacen(" {}", ";", 1),
            SourceLayer::Overlay,
        )
        .unwrap();
    let added = view
        .source_reuse()
        .snapshot(&mut db, sources.snapshot(), &cancel)
        .unwrap();
    let (installed, changes) = added.check_update(root, &before, &cancel).unwrap();
    let exports = &installed.exports().namespaces()[&app];
    assert_eq!(exports.constructors["Token"].module(), &app);
    assert!(changes.export_paths.is_empty());
    assert!(changes.new_exports.is_empty());
    assert!(changes.changed.is_empty());

    sources.close_overlay("mem://app").unwrap();
    sources
        .set(
            "mem://fallback",
            "pub struct Token;".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let next = added
        .source_reuse()
        .snapshot(&mut db, sources.snapshot(), &cancel)
        .unwrap();
    let candidate = next.check_program(root, &cancel).unwrap();
    let redirected = &candidate.exports().namespaces()[&app];
    assert_eq!(redirected.types, exports.types);
    assert_eq!(
        redirected.constructors["Token"].module(),
        &import_test_identity("fallback")
    );
    let error = next.check_update(root, &installed, &cancel).unwrap_err();
    assert!(
        matches!(&error, ProgramCheckError::Update(reason) if reason.contains("changed public paths")),
        "{error:?}"
    );
}

#[test]
fn withdrawing_a_facade_constructor_rechecks_qualified_readers() {
    let cancel = CancellationToken::default();
    let mut db = SemanticDb::default();
    let mut sources = SourceDatabase::default();
    let root = insert_import_test_source(
        &mut sources,
        "app",
        "use pkg::facade; pub fn read() -> bool { facade::Key === facade::Key }",
    );
    insert_import_test_source(&mut sources, "api", "pub struct Token;");
    let alias = "use pkg::api::Token as Key;";
    insert_import_test_source(&mut sources, "facade", &format!("pub {alias}"));
    let view = db.snapshot(sources.snapshot(), &cancel).unwrap();
    let before = view.check_program(root, &cancel).unwrap();
    sources
        .set("mem://facade", alias.into(), SourceLayer::Overlay)
        .unwrap();
    let next = view
        .source_reuse()
        .snapshot(&mut db, sources.snapshot(), &cancel)
        .unwrap();
    let fresh = SemanticDb::default()
        .snapshot(sources.snapshot(), &cancel)
        .unwrap();
    for error in [
        fresh.check_program(root, &cancel).unwrap_err(),
        next.check_update(root, &before, &cancel).unwrap_err(),
    ] {
        let ProgramCheckError::Diagnostics(errors) = error else {
            panic!("{error:?}")
        };
        assert!(errors.iter().any(|e| e.file == root && matches!(&e.diagnostic.kind, DiagnosticKind::UnknownName { name } if name.contains("Key"))), "{errors:?}");
    }
}

#[test]
fn adding_a_unit_constructor_rechecks_a_provisional_alias_pattern() {
    let cancel = CancellationToken::default();
    let mut db = SemanticDb::default();
    let mut sources = SourceDatabase::default();
    let root = insert_import_test_source(
        &mut sources,
        "app",
        "use pkg::api::Token as Key; fn read(n: i32) -> i32 { match n { Key => 1 } } \
         fn unread() { val Key = 1; } fn parameter(Key: i32) {}",
    );
    insert_import_test_source(&mut sources, "api", "pub struct Token {}");
    let view = db.snapshot(sources.snapshot(), &cancel).unwrap();
    let before = view.check_program(root, &cancel).unwrap();
    sources
        .set(
            "mem://api",
            "pub struct Token;".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let next = view
        .source_reuse()
        .snapshot(&mut db, sources.snapshot(), &cancel)
        .unwrap();
    assert!(ptr::eq(
        next.module(root).unwrap().lowered(),
        before.root().lowered.as_ref()
    ));
    let error = next.check_update(root, &before, &cancel).unwrap_err();
    let ProgramCheckError::Diagnostics(errors) = error else {
        panic!("{error:?}");
    };
    let mut sites = errors
        .iter()
        .map(|error| {
            assert_eq!(error.file, root);
            (
                error.diagnostic.span.unwrap().start,
                error.diagnostic.kind.code(),
            )
        })
        .collect::<Vec<_>>();
    sites.sort_unstable();
    let text = before.root().lowered.source.text();
    assert_eq!(
        sites,
        [
            (text.find("Key =>").unwrap(), "E0307"),
            (text.find("Key = 1").unwrap(), "E0307"),
            (text.find("Key:").unwrap(), "E0108"),
        ],
        "{errors:?}"
    );
}

#[test]
fn anonymous_trait_import_only_rechecks_implicit_calls() {
    let cancel = CancellationToken::default();
    let mut db = SemanticDb::default();
    let mut sources = SourceDatabase::default();
    let initial = include_str!("../../../tests/fixtures/analysis/method-scope.kgr");
    let root = insert_import_test_source(&mut sources, "app", initial);
    insert_import_test_source(
        &mut sources,
        "types",
        include_str!("../../../tests/fixtures/analysis/method-scope-types.kgr"),
    );
    let old = db
        .snapshot(with_foundation_sources(sources.snapshot()), &cancel)
        .unwrap();
    let baseline = old.check_program(root, &cancel).unwrap();
    sources
        .set(
            "mem://app",
            initial.replace("Factory as _", "Other as _"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let next = old
        .source_reuse()
        .snapshot(
            &mut db,
            with_foundation_sources(sources.snapshot()),
            &cancel,
        )
        .unwrap();
    let (_, changes) = next.check_update(root, &baseline, &cancel).unwrap();
    let selected = changes
        .changed
        .iter()
        .map(|id| id.name().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(selected, ["imported"]);
}

#[test]
fn qualified_constant_edits_reach_only_affected_users() {
    let cancel = CancellationToken::default();
    let mut db = SemanticDb::default();
    let mut sources = SourceDatabase::default();
    let root = insert_import_test_source(
        &mut sources,
        "app",
        "use pkg::provider; pub use pkg::other; fn read() -> i32 { provider::N } static val SAVED: i32 = provider::N;",
    );
    insert_import_test_source(&mut sources, "utils", "pub fn helper() {}");
    let initial = "const SEED: i32 = 1; const MID: i32 = SEED; pub(crate) const N: i32 = MID; const UNTOUCHED: i32 = 8; fn keep() -> i32 { UNTOUCHED }";
    let revised = initial.replace("= 1", "= 2");
    insert_import_test_source(&mut sources, "provider", initial);
    let other = insert_import_test_source(
        &mut sources,
        "other",
        "pub use pkg::utils::helper; const N: i32 = 3; pub fn read() -> i32 { N }",
    );
    let old = db.snapshot(sources.snapshot(), &cancel).unwrap();
    let baseline = old.check_program(root, &cancel).unwrap();
    sources
        .set("mem://provider", revised.clone(), SourceLayer::Overlay)
        .unwrap();
    let value_edit = old
        .source_reuse()
        .snapshot(&mut db, sources.snapshot(), &cancel)
        .unwrap();
    let (edited, delta) = value_edit.check_update(root, &baseline, &cancel).unwrap();
    let mut affected = delta
        .changed
        .iter()
        .map(|id| id.name().unwrap())
        .collect::<Vec<_>>();
    affected.sort_unstable();
    assert_eq!(affected, ["MID", "N", "SAVED", "SEED", "read"]);
    // The consumer needs new values, but the same arena and header inputs
    // still own both its written and normalized callable signatures.
    let before = baseline.root();
    let after = edited.root();
    assert!(Arc::ptr_eq(
        &before.declarations.authored().unwrap(),
        &after.declarations.authored().unwrap()
    ));
    // The source unit denotes the consumer's lowering. Its binding to
    // the replaced provider must still move to the new catalog.
    assert!(!Arc::ptr_eq(&before.names.items, &after.names.items));
    assert_eq!(
        before.names.items.source_unit(),
        after.names.items.source_unit()
    );
    assert!(Arc::ptr_eq(&before.signatures, &after.signatures));
    assert!(Arc::ptr_eq(
        &before.typed.signatures,
        &after.typed.signatures
    ));
    assert!(!Arc::ptr_eq(
        &before.typed.body_hashes,
        &after.typed.body_hashes
    ));
    sources
        .set(
            "mem://provider",
            format!("{revised} pub fn added() -> i32 {{ N }}"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let next = old
        .source_reuse()
        .snapshot(&mut db, sources.snapshot(), &cancel)
        .unwrap();
    let (checked, changes) = next.check_update(root, &baseline, &cancel).unwrap();
    // The value namespace gained a function. Signatures in untouched
    // arenas remain valid even though constant consumers must run again.
    assert!(Arc::ptr_eq(
        &baseline.root().signatures,
        &checked.root().signatures
    ));
    let other = old.module(other).unwrap().source().module_identity();
    assert!(Arc::ptr_eq(
        &baseline.exports().namespaces()[other],
        &checked.exports().namespaces()[other],
    ));
    assert!(Arc::ptr_eq(
        &baseline.member(other).unwrap().typed.body_hashes,
        &checked.member(other).unwrap().typed.body_hashes
    ));
    let mut selected = changes
        .changed
        .iter()
        .filter(|id| id.module() == baseline.root().lowered.source.module_identity())
        .map(|id| id.name().unwrap())
        .collect::<Vec<_>>();
    selected.sort_unstable();
    assert_eq!(selected, ["SAVED", "read"]);

    // Closing the previous SEED -> MID read must not reuse MID's old
    // value while SEED is starting to read it. Repair the same edge.
    for (text, cyclic) in [
        (initial.replace("= 1;", "= MID;"), true),
        (initial.into(), false),
    ] {
        sources
            .set("mem://provider", text, SourceLayer::Overlay)
            .unwrap();
        let warm = old
            .source_reuse()
            .snapshot(&mut db, sources.snapshot(), &cancel)
            .unwrap();
        let update = warm.check_update(root, &baseline, &cancel);
        if cyclic {
            let Err(ProgramCheckError::Diagnostics(errors)) = update else {
                panic!("expected a rejected constant cycle");
            };
            assert!(
                errors
                    .iter()
                    .any(|e| matches!(e.diagnostic.kind, DiagnosticKind::ConstCycle { .. }))
            );
        } else {
            update.unwrap();
        }
        let cold = SemanticDb::default()
            .snapshot(sources.snapshot(), &cancel)
            .unwrap();
        assert_eq!(
            warm.check_root(root, &cancel).unwrap(),
            cold.check_root(root, &cancel).unwrap()
        );
        let provider = sources.file_id("mem://provider").unwrap();
        let actual = warm.diagnostics(provider, &cancel).unwrap();
        assert_eq!(actual, cold.diagnostics(provider, &cancel).unwrap());
        assert_eq!(
            actual
                .iter()
                .any(|d| matches!(d.kind, DiagnosticKind::ConstCycle { .. })),
            cyclic,
            "{actual:?}"
        );
        if !cyclic {
            assert!(actual.is_empty());
        }
    }
}

#[test]
fn adding_a_public_path_cannot_change_a_privately_reached_public_constant() {
    let cancel = CancellationToken::default();
    let mut db = SemanticDb::default();
    let mut sources = SourceDatabase::default();
    let root = insert_import_test_source(&mut sources, "app", "use pkg::seed::N;");
    insert_import_test_source(&mut sources, "seed", "pub const N: i32 = 1;");
    let old = db.snapshot(sources.snapshot(), &cancel).unwrap();
    let baseline = old.check_program(root, &cancel).unwrap();
    sources
        .set(
            "mem://app",
            "pub use pkg::seed::N;".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    sources
        .set(
            "mem://seed",
            "pub const N: i32 = 2;".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let next = db.snapshot(sources.snapshot(), &cancel).unwrap();
    let error = next.check_update(root, &baseline, &cancel).unwrap_err();
    assert!(
        matches!(&error, ProgramCheckError::Update(message) if message.contains("changed constant contract")),
        "{error:?}"
    );
}

#[test]
fn freeze_binders_and_old_outer_types_but_admit_new_receivers() {
    let cancel = CancellationToken::default();
    let mut db = SemanticDb::default();
    let mut sources = SourceDatabase::default();
    let initial = "use pkg::other; trait Mark {} struct Old {} struct Original {} impl Mark for Original {} fn unused<T: Mark>(x:T)->T { x }";
    let root = insert_import_test_source(&mut sources, "owner", initial);
    insert_import_test_source(&mut sources, "other", "pub fn value() -> i32 { 1 }");
    let view = db
        .snapshot(with_foundation_sources(sources.snapshot()), &cancel)
        .unwrap();
    let baseline = view.check_program(root, &cancel).unwrap();
    let mut update = |text: String| {
        sources
            .set("mem://owner", text, SourceLayer::Overlay)
            .unwrap();
        let next = view
            .source_reuse()
            .snapshot(
                &mut db,
                with_foundation_sources(sources.snapshot()),
                &cancel,
            )
            .unwrap();
        let (program, changes) = next.check_update(root, &baseline, &cancel)?;
        Ok((next, program, changes))
    };
    for (text, reason) in [
        (initial.replace(": Mark", ""), "changed installed"),
        (
            format!("{initial} impl Mark for Old {{}}"),
            "installed outer type",
        ),
    ] {
        let Err(ProgramCheckError::Update(error)) = update(text) else {
            panic!("missing source rejection for {reason}")
        };
        assert!(error.contains(reason), "{error}");
    }
    let (reordered, next, changes) = update(format!(
        "pub struct Fresh {{}} impl Mark for Fresh {{}} {initial}"
    ))
    .unwrap();
    let original = baseline.root().lowered.module.headers.impls[0].id;
    let moved = next.root().lowered.module.headers.impls[1].id;
    let identity = baseline
        .root()
        .declarations
        .impl_identity(original)
        .unwrap();
    assert_eq!(
        next.root().declarations.impl_identity(moved),
        Some(identity)
    );
    assert!(!changes.changed.contains(identity));
    assert!(
        changes
            .new_exports
            .iter()
            .any(|id| id.name() == Some("Fresh"))
    );
    assert!(!changes.changed.iter().any(|id| id.name() == Some("unused")));

    // The next edit reuses the owner's arena, whose source order now
    // differs from the installed occurrence order.
    sources
        .set(
            "mem://other",
            "pub fn value() -> i32 { 2 }".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let edited = reordered
        .source_reuse()
        .snapshot(
            &mut db,
            with_foundation_sources(sources.snapshot()),
            &cancel,
        )
        .unwrap();
    let (latest, changes) = edited.check_update(root, &next, &cancel).unwrap();
    assert!(Arc::ptr_eq(&next.root().lowered, &latest.root().lowered));
    // Aligning installed IDs must preserve the import decisions of this edit.
    assert!(Arc::ptr_eq(
        &edited.module(root).unwrap().names().imports,
        &latest.root().names.imports,
    ));
    assert_eq!(
        latest.root().declarations.impl_identity(moved),
        Some(identity)
    );
    assert_eq!(changes.changed.len(), 1);
    assert!(changes.changed.iter().any(|id| id.name() == Some("value")));
}

#[test]
fn first_derive_reuses_core_participation_without_admitting_new_imports() {
    // The standard prelude supplies a lexical binding. Without it, only
    // the qualified reference through the facade reveals the Core origin.
    let mut standard = SourceDatabase::default();
    check_first_derive(&mut standard, "fn existing() {}", with_standard_sources);
    let mut foundation = SourceDatabase::default();
    insert_import_test_source(&mut foundation, "facade", "pub use core::option::Option;");
    check_first_derive(
        &mut foundation,
        "fn existing(x: crate::facade::Option<i32>) {}",
        with_foundation_sources,
    );
}

fn check_first_derive(
    sources: &mut SourceDatabase,
    initial: &str,
    include: fn(SourceSnapshot) -> SourceSnapshot,
) {
    let cancel = CancellationToken::default();
    let mut db = SemanticDb::default();
    let root = insert_import_test_source(sources, "app", initial);
    let view = db.snapshot(include(sources.snapshot()), &cancel).unwrap();
    let baseline = view.check_program(root, &cancel).unwrap();
    let mut update = |text: String| {
        sources
            .set("mem://app", text, SourceLayer::Overlay)
            .unwrap();
        let inputs = include(sources.snapshot());
        let edited = view
            .source_reuse()
            .snapshot(&mut db, inputs.clone(), &cancel)
            .unwrap();
        let clean = SemanticDb::default().snapshot(inputs, &cancel).unwrap();
        let owner = baseline.root().lowered.source.module_identity();
        assert_eq!(
            edited.module_graph().node(owner).unwrap().dependencies(),
            clean.module_graph().node(owner).unwrap().dependencies()
        );
        edited.check_update(root, &baseline, &cancel)
    };
    let added = format!("{initial}\n#[derive(Hash)] struct Fresh {{}}");
    let (_, delta) = update(added.clone()).unwrap();
    assert!(delta.changed.iter().any(|id| id.name() == Some("hash")));
    let error = update(format!("use core::array as _;\n{added}")).unwrap_err();
    assert!(
        matches!(error, ProgramCheckError::Update(ref why) if why.contains("changes dependencies")),
        "{error:?}"
    );
}

#[test]
fn derived_update_preserves_installed_relationships_and_generic_calls() {
    let cancel = CancellationToken::default();
    let mut db = SemanticDb::default();
    let mut sources = SourceDatabase::default();
    let initial = include_str!("../../../tests/fixtures/analysis/derive-update.kgr");
    let root = insert_import_test_source(&mut sources, "app", initial);
    let view = db
        .snapshot(with_foundation_sources(sources.snapshot()), &cancel)
        .unwrap();
    let baseline = view.check_program(root, &cancel).unwrap();
    let mut edited = |text: String| {
        sources
            .set("mem://app", text, SourceLayer::Overlay)
            .unwrap();
        view.source_reuse()
            .snapshot(
                &mut db,
                with_foundation_sources(sources.snapshot()),
                &cancel,
            )
            .unwrap()
    };
    // No caller uses Debug or PartialEq. Neither removal nor addition is compatible.
    for (list, reason) in [
        ("Hash", "removed or changed installed implementation"),
        ("Debug, Hash, PartialEq", "installed outer type"),
    ] {
        let next = edited(initial.replace("Debug, Hash", list));
        let Err(ProgramCheckError::Update(message)) = next.check_update(root, &baseline, &cancel)
        else {
            panic!("missing source rejection for {list}");
        };
        assert!(message.contains(reason), "{message}");
    }

    let selected = |program: &CheckedProgram| {
        let module = program.root();
        let &[site] = module.names.method_calls("hash") else {
            panic!("expected a single hash call");
        };
        let types = module.typed.type_table();
        let call = types.call_resolution(site).unwrap();
        let CallTarget::TraitMethod { method, interface } = call.target else {
            panic!("expected a Hash method");
        };
        let receiver = types.expr_type(call.receiver.unwrap()).unwrap();
        let (target, arguments) = module
            .aggregates
            .implementation_method(
                &method,
                &interface,
                &receiver,
                ImplementationSearchContext {
                    assumptions: &Default::default(),
                    limits: ImplementationSearchLimits {
                        max_checks: 4096,
                        max_depth: 64,
                    },
                    cancel: &cancel,
                },
            )
            .unwrap()
            .unwrap();
        assert_eq!(arguments, [Ty::builtin(BuiltinType::I32)]);
        let owner = target.parent().unwrap();
        let row = module.aggregates.implementation_signature(owner).unwrap();
        assert!(
            matches!(row.for_type.kind(), TyKind::Struct(t) if t.declaration.name() == Some("B"))
        );
        target
    };
    let installed = selected(&baseline);
    // A metadata-only edit must reach tools without changing the installed Hash impl.
    let updated = edited(initial.replace("\"id\"", "\"identifier\""));
    let file = updated.module(root).unwrap();
    let field = file.items().structs[0].fields[0].id;
    let attributes: Vec<_> = file
        .lowered()
        .module
        .attributes()
        .filter(|(fact, _)| fact.target == AttributeTarget::Field(field))
        .map(|(fact, span)| {
            (
                fact.qualified_name(),
                &file.source().text()[span.start..span.end],
            )
        })
        .collect();
    assert_eq!(
        attributes,
        [
            (
                Some(("codec", "rename")),
                "#[codec::rename(\"identifier\")]"
            ),
            (
                Some(("editor", "panel::hidden")),
                "#[editor::panel::hidden]"
            ),
        ]
    );
    let (unchanged, metadata_delta) = updated.check_update(root, &baseline, &cancel).unwrap();
    assert!(metadata_delta.changed.is_empty());
    assert_eq!(selected(&unchanged), installed);

    let reordered = initial.replace("Debug, Hash", "Hash, Debug");
    let (same, delta) = edited(reordered.clone())
        .check_update(root, &baseline, &cancel)
        .unwrap();
    assert!(delta.changed.is_empty());
    assert_eq!(selected(&same), installed);

    // The same source installs B before A here and after A in a fresh program.
    let both = reordered.replace(
        "#[derive(Hash, Debug)]",
        "#[derive(Hash)] struct A {}\n#[derive(Hash, Debug)]",
    );
    let view = edited(both.clone());
    let clean = view.check_program(root, &cancel).unwrap();
    let (appended, delta) = view.check_update(root, &same, &cancel).unwrap();
    assert_ne!(selected(&clean), installed);
    assert_eq!(selected(&appended), installed);
    let hash = delta
        .changed
        .iter()
        .find(|id| id.name() == Some("hash"))
        .unwrap();
    assert_eq!(delta.changed.len(), 3);
    assert!(delta.changed.contains(hash.parent().unwrap()));
    let row = appended
        .root()
        .aggregates
        .implementation_signature(hash.parent().unwrap())
        .unwrap();
    assert!(
        matches!(row.for_type.kind(), TyKind::Struct(t) if t.declaration.name() == Some("A") && delta.changed.contains(&t.declaration))
    );

    let written = both + "\nstruct Extra {} impl Hash for Extra { fn hash(self) -> i64 { 1 } }";
    let (mixed, _) = edited(written.clone())
        .check_update(root, &appended, &cancel)
        .unwrap();
    assert_eq!(selected(&mixed), installed);
    let (latest, delta) = edited(written.replace("{ 1 }", "{ 2 }"))
        .check_update(root, &mixed, &cancel)
        .unwrap();
    assert_eq!(selected(&latest), installed);
    let [written] = &latest.root().lowered.module.headers.impls[..] else {
        panic!("expected one written impl");
    };
    let method = latest
        .root()
        .declarations
        .definition(ResolvedName::Function(written.methods[0].function))
        .unwrap();
    assert_eq!(delta.changed, [method.clone()].into_iter().collect());
}

#[test]
fn positional_renames_recheck_unchanged_function_text() {
    let cancel = CancellationToken::default();
    let mut db = SemanticDb::default();
    let mut sources = SourceDatabase::default();
    let source = "pub fn choose(first:i32, last:i32) -> i32 { first }";
    let root = insert_import_test_source(&mut sources, "owner", source);
    let view = db.snapshot(sources.snapshot(), &cancel).unwrap();
    let baseline = view.check_program(root, &cancel).unwrap();
    let mut update = |parameters: &str| {
        let text = source.replace("first:i32, last:i32", parameters);
        sources
            .set("mem://owner", text, SourceLayer::Overlay)
            .unwrap();
        db.snapshot(sources.snapshot(), &cancel)
            .unwrap()
            .check_update(root, &baseline, &cancel)
    };
    let (_, changes) = update("last:i32, first:i32").unwrap();
    assert_eq!(changes.changed.len(), 1);
    assert!(changes.changed.iter().any(|id| id.name() == Some("choose")));
    let Err(ProgramCheckError::Diagnostics(errors)) = update("other:i32, last:i32") else {
        panic!("the old parameter binding must be gone");
    };
    assert!(errors.iter().any(|e| e.file == root && matches!(&e.diagnostic.kind, DiagnosticKind::UnknownName { name } if name == "first")), "{errors:?}");
}
