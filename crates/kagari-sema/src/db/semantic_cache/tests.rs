use super::*;
use crate::{
    analysis::eligibility::BodyEligibility,
    compile_input::program::CheckedSourceModule,
    db::{ModuleView, ProjectView, SemanticDb},
    program::{CheckedProgram, ProgramCheckError},
    resolver::resolved::ResolvedName,
    tests::{authored_sources, import_test_identity, insert_import_test_source},
    typeck::{diagnostics::ItemAnchor, scalar::ScalarValue, table::CallTarget},
};
use kagari_base::{
    identity::{PackageId, definition::DefinitionId},
    span::Span,
};
use kagari_hir::{
    hir::ids::{BodyOwner, HirOwner},
    imports::ResolvedTarget,
};
use kagari_source::{
    diagnostic::{Diagnostic, DiagnosticKind},
    package::PackageScope,
    presentation::{Applicability, DiagnosticSource, LabelStyle},
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{
    scalar::{BuiltinType, IntegerType},
    ty::Ty,
};
use std::collections::BTreeMap;

const CLIENT: &str =
    include_str!("../../../tests/fixtures/analysis/incremental/constant_client.kgr");
const PROVIDER: &str =
    include_str!("../../../tests/fixtures/analysis/incremental/constant_provider.kgr");
const LOCALS: &str =
    include_str!("../../../tests/fixtures/analysis/incremental/local_siblings.kgr");
const GEOMETRY: &str =
    include_str!("../../../tests/fixtures/analysis/incremental/diagnostic_geometry.kgr");
const EXECUTABLE_RECOVERY: &str =
    include_str!("../../../tests/fixtures/analysis/incremental/executable_recovery.kgr");
const BODY_CACHE_EVICTION: &str =
    include_str!("../../../tests/fixtures/analysis/incremental/body_cache_eviction.kgr");

#[test]
fn structural_definition_key_matches_canonical_bytes() {
    const DOMAIN: &str = "kagari sema structural definition test";
    // p::a::bc / Struct X#7 / Field y#0, including path counts and byte lengths.
    let bytes = b"\x01\0\0\0\0\0\0\0p\
                  \x02\0\0\0\0\0\0\0\x01\0\0\0\0\0\0\0a\x02\0\0\0\0\0\0\0bc\
                  \x02\0\0\0\0\0\0\0\
                  \x03\x01\0\0\0\0\0\0\0X\x07\0\0\0\
                  \x04\x01\0\0\0\0\0\0\0y\0\0\0\0";
    let expected = *Blake3::new_derive_key(DOMAIN)
        .update(bytes)
        .finalize()
        .as_bytes();
    let key = |module, segments: [(DefinitionKind, &str, u32); 2]| {
        let mut id = DefinitionId::root(module).unwrap();
        for (kind, name, occurrence) in segments {
            id = id.child(kind, name, occurrence).unwrap();
        }
        let mut hash = SemanticHash::new(DOMAIN);
        hash.definition(&id);
        hash.finish_digest()
    };
    let path = [
        (DefinitionKind::Struct, "X", 7),
        (DefinitionKind::Field, "y", 0),
    ];
    assert_eq!(
        key(ModuleIdentity::new("p", ["a", "bc"]).unwrap(), path),
        expected
    );
    let reconstructed = ModuleIdentity::root("p")
        .child("a")
        .unwrap()
        .child("bc")
        .unwrap();
    assert_eq!(key(reconstructed.clone(), path), expected);
    assert_ne!(
        key(ModuleIdentity::new("p", ["ab", "c"]).unwrap(), path),
        expected
    );
    assert_ne!(key(reconstructed, [path[1], path[0]]), expected);
}

#[test]
fn package_key_preserves_scope_order_and_optional_inputs() {
    let left = PackageId::new("left");
    let right = PackageId::new("right");
    let scope = PackageScope {
        dependency_aliases: [("dep".into(), right.clone())].into(),
        ..Default::default()
    };
    let key = |scopes| {
        let mut hash = SemanticHash::new("kagari sema structural package test");
        hash.packages(&PackageEnvironment::new(BTreeMap::from(scopes)).unwrap());
        hash.finish_digest()
    };
    let left_first = |scope| {
        [
            (left.clone(), scope),
            (right.clone(), PackageScope::default()),
        ]
    };
    let original = key(left_first(scope.clone()));
    assert_ne!(
        key(left_first(PackageScope {
            test: true,
            ..scope.clone()
        })),
        original
    );
    assert_eq!(
        key([
            (right.clone(), PackageScope::default()),
            (left.clone(), scope.clone())
        ]),
        original
    );
    assert_ne!(
        key(left_first(PackageScope {
            selection_fingerprint: Some([0; 32].into()),
            ..scope.clone()
        })),
        original
    );
    assert_ne!(
        key(left_first(PackageScope {
            prelude: Some(ModuleIdentity::root(right.clone())),
            ..scope
        })),
        original
    );
}

fn snapshot(db: &mut SemanticDb, source: &SourceDatabase) -> ProjectView {
    db.snapshot(source.snapshot(), &Default::default()).unwrap()
}

fn imported_limit(
    view: &ProjectView,
    file: FileId,
    definition: &DefinitionId,
) -> Option<ScalarValue> {
    view.module(file)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .facts()
        .imported_constants
        .get(definition)
        .map(|item| item.value.clone())
}

fn function_id(module: ModuleView<'_>, name: &str) -> DefinitionId {
    let function = module
        .items()
        .functions
        .iter()
        .find(|function| function.name == name)
        .unwrap();
    module
        .signature_declarations(&Default::default())
        .unwrap()
        .definition(ResolvedName::Function(function.id))
        .unwrap()
        .clone()
}

#[test]
fn edited_nominal_module_keeps_method_identity_but_moves_its_site() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let mut db = SemanticDb::default();
    let mut prior = None;
    for offset in [0, 3, 1] {
        let text = format!("{}{EXECUTABLE_RECOVERY}", "\n".repeat(offset));
        let inputs = authored_sources(&mut sources, [("pkg", "", text.as_str())], &[]);
        let file = inputs.files().next().unwrap().id();
        let mut edited = |old: &ProjectView| {
            let next = old
                .physical_sources()
                .with_projected_edits(inputs.revision(), inputs.files())
                .unwrap();
            db.snapshot_edit(old, next, file, &cancel).unwrap()
        };
        let current = match &prior {
            Some(old) => {
                let view = edited(old);
                assert!(view.signature_reuse().is_some());
                view
            }
            None => db.snapshot(inputs.clone(), &cancel).unwrap(),
        };
        let method = |view: &ProjectView| {
            let facts = view.signature_facts(&cancel).unwrap();
            let catalog = facts.aggregates.scope(&cancel).unwrap();
            let candidate = catalog.inherent_methods().next().unwrap();
            let by_id = catalog
                .inherent_method_by_id(&candidate.declaration)
                .unwrap();
            let signed = &facts.files[&file];
            assert!(
                by_id
                    .id
                    .unit
                    .matches(signed.lowered(), &signed.names.facts().catalog)
            );
            (
                by_id.declaration.clone(),
                by_id.site.source_location().unwrap(),
            )
        };
        let fresh = SemanticDb::default().snapshot(inputs, &cancel).unwrap();
        assert_eq!(method(&current), method(&fresh));
        assert!(current.diagnostics(file, &cancel).unwrap().is_empty());
        prior = Some(current);
    }
}

#[test]
fn recovered_executable_body_reuses_signatures_and_matches_a_cold_database() {
    let mut sources = SourceDatabase::default();
    let file = insert_import_test_source(&mut sources, "recovery", EXECUTABLE_RECOVERY);
    let mut db = SemanticDb::default();
    let cancel = CancellationToken::default();
    let original = snapshot(&mut db, &sources);
    assert!(original.diagnostics(file, &cancel).unwrap().is_empty());
    let original_module = original.module(file).unwrap();
    let original_key = original_module
        .project
        .signature_facts(&cancel)
        .unwrap()
        .cache
        .as_ref()
        .unwrap()
        .key;

    let changed = EXECUTABLE_RECOVERY
        .replace(
            "val x = items;",
            "fn helper() {}\n    fn helper() {}\n    val x = items.",
        )
        .replace("        1\n", "        self.\n");
    sources
        .set("mem://recovery", changed.clone(), SourceLayer::Overlay)
        .unwrap();
    let active = snapshot(&mut db, &sources);
    let hot = active.module(file).unwrap();
    assert!(!hot.entry.has_header_errors);
    let expected_fields = ["self.", "items."].map(|receiver| {
        let expression_end = changed.find(receiver).unwrap() + receiver.len();
        let closing = expression_end + changed[expression_end..].find('}').unwrap();
        Some(Span::new(closing, closing + 1))
    });
    let missing_fields = |diagnostics: &[Diagnostic]| {
        diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.kind == DiagnosticKind::ExpectedFieldName)
            .map(|diagnostic| diagnostic.span)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        missing_fields(hot.declaration_diagnostics()),
        expected_fields
    );
    assert!(hot.declaration_diagnostics().iter().any(|diagnostic| {
        matches!(&diagnostic.kind, DiagnosticKind::DuplicateDeclaration { name } if name == "helper")
    }));
    let before = db.semantic_cache.hits();
    let hot_analysis = hot.analyze(&cancel).unwrap();
    assert_eq!(missing_fields(hot_analysis.diagnostics()), expected_fields);
    let after = db.semantic_cache.hits();
    assert_eq!(after.signatures - before.signatures, 2);
    assert_eq!(after.type_surfaces - before.type_surfaces, 1);
    let active_key = hot
        .project
        .signature_facts(&cancel)
        .unwrap()
        .cache
        .as_ref()
        .unwrap()
        .key;
    assert_eq!(active_key, original_key);

    let cold_project = snapshot(&mut SemanticDb::default(), &sources);
    let cold = cold_project.module(file).unwrap();
    let cold_analysis = cold.analyze(&cancel).unwrap();
    assert_eq!(hot_analysis.diagnostics(), cold_analysis.diagnostics());
    assert_eq!(
        active.diagnostics(file, &cancel).unwrap(),
        cold_project.diagnostics(file, &cancel).unwrap()
    );
    assert!(matches!(
        active.check_program(file, &cancel),
        Err(ProgramCheckError::Diagnostics(records))
            if records.iter().any(|record| record.diagnostic.kind == DiagnosticKind::ExpectedFieldName)
    ));
    let signatures = |module: ModuleView<'_>| {
        module
            .signatures(&cancel)
            .unwrap()
            .functions()
            .iter()
            .map(|function| {
                let params = function
                    .params
                    .iter()
                    .map(|param| (param.name.clone(), param.ty.clone()))
                    .collect::<Vec<_>>();
                (function.name.clone(), params, function.return_type.clone())
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(signatures(hot), signatures(cold));
    let expression_types = |module: ModuleView<'_>| {
        let analysis = module.analyze(&cancel).unwrap().facts();
        let lowered = &analysis.lowered.module;
        lowered
            .nodes
            .expressions()
            .map(|(expr, _)| {
                (
                    lowered.expr_span(expr),
                    analysis.typed.type_table().expr_type(expr),
                )
            })
            .collect::<Vec<_>>()
    };
    let hot_types = expression_types(hot);
    assert!(
        hot_types
            .iter()
            .any(|(_, ty)| *ty == Some(Ty::builtin(BuiltinType::I32)))
    );
    assert_eq!(hot_types, expression_types(cold));
}

#[test]
fn header_initializers_and_escaping_delimiters_disable_workspace_reuse() {
    let mut sources = SourceDatabase::default();
    let file = insert_import_test_source(&mut sources, "recovery", EXECUTABLE_RECOVERY);
    let mut db = SemanticDb::default();
    let cancel = CancellationToken::default();
    assert!(
        snapshot(&mut db, &sources)
            .diagnostics(file, &cancel)
            .unwrap()
            .is_empty()
    );
    let before = db.semantic_cache.hits();
    for (valid, broken) in [
        ("items: Item", "items:"),
        ("as Item;", "as ;"),
        ("BASE: i32 = 1", "BASE: i32 = 1 +"),
        ("TOTAL: i32 = 2", "TOTAL: i32 = { 2 + }"),
        ("val x = items;", "{ val x = items.;"),
    ] {
        let changed = EXECUTABLE_RECOVERY.replace(valid, broken);
        sources
            .set("mem://recovery", changed, SourceLayer::Overlay)
            .unwrap();
        let active = snapshot(&mut db, &sources);
        let module = active.module(file).unwrap();
        assert!(!module.declaration_diagnostics().is_empty(), "{broken}");
        assert!(module.entry.has_header_errors, "{broken}");
        assert!(
            module
                .project
                .signature_facts(&cancel)
                .unwrap()
                .cache
                .is_none(),
            "{broken}"
        );
        assert_eq!(db.semantic_cache.hits(), before);
    }
}

#[test]
fn constant_owner_changes_and_budget_invalidate_importing_bodies() {
    let mut sources = SourceDatabase::default();
    let client = insert_import_test_source(&mut sources, "client", CLIENT);
    let provider = insert_import_test_source(&mut sources, "provider", PROVIDER);
    let mut db = SemanticDb::default();
    let cancel = CancellationToken::default();
    let old = snapshot(&mut db, &sources);
    let old_program = old.check_program(client, &cancel).unwrap();
    let provider_view = old.module(provider).unwrap();
    let id = provider_view
        .declarations()
        .definition(ResolvedName::Const(provider_view.items().consts[0].id))
        .unwrap();
    let expected = |value| Some(ScalarValue::integer(value, IntegerType::I32).unwrap());
    assert_eq!(imported_limit(&old, client, id), expected(10));

    sources
        .set("mem://client", format!("\n{CLIENT}"), SourceLayer::Overlay)
        .unwrap();
    let warm = snapshot(&mut db, &sources);
    let before = db.semantic_cache.hits();
    assert_eq!(imported_limit(&warm, client, id), expected(10));
    let hits = db.semantic_cache.hits();
    assert!(hits.signatures > before.signatures);
    assert_eq!(hits.constants - before.constants, 2);
    assert_eq!(hits.bodies - before.bodies, 1);
    let new_program = warm.check_program(client, &cancel).unwrap();
    assert_ne!(
        old_program.root().lowered.module.nodes.arena(),
        new_program.root().lowered.module.nodes.arena()
    );

    sources
        .set(
            "mem://provider",
            PROVIDER.replace("= 10", "= 20"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let updated = snapshot(&mut db, &sources);
    let before = db.semantic_cache.hits();
    assert_eq!(imported_limit(&updated, client, id), expected(20));
    let hits = db.semantic_cache.hits();
    assert!(hits.signatures > before.signatures);
    assert_eq!(hits.constants - before.constants, 1);
    assert_eq!(hits.bodies, before.bodies);

    sources
        .set(
            "mem://provider",
            PROVIDER.replace("= 1;", "= 1 / 0;"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let invalid = snapshot(&mut db, &sources);
    assert_eq!(imported_limit(&invalid, client, id), None);
    let before = db.semantic_cache.hits();
    let invalid_replay = snapshot(&mut db, &sources);
    assert_eq!(imported_limit(&invalid_replay, client, id), None);
    assert_eq!(db.semantic_cache.hits().constants - before.constants, 2);
    assert!(
        matches!(invalid_replay.check_program(client, &cancel), Err(ProgramCheckError::Diagnostics(items)) if items.iter().any(|item| matches!(&item.diagnostic.kind, DiagnosticKind::InvalidConstInitializer { const_name, reason } if const_name == "UNUSED" && reason == "integer division by zero")))
    );

    db.set_const_limits(ConstLimits {
        max_steps: Some(0),
        ..Default::default()
    });
    let before = db.semantic_cache.hits();
    let limited = db
        .snapshot(old.physical_sources().clone(), &cancel)
        .unwrap();
    assert_eq!(imported_limit(&limited, client, id), None);
    let hits = db.semantic_cache.hits();
    assert!(hits.signatures > before.signatures);
    assert_eq!(
        (hits.constants, hits.bodies),
        (before.constants, before.bodies)
    );
    assert!(
        matches!(limited.check_program(client, &cancel), Err(ProgramCheckError::Diagnostics(items)) if items.iter().any(|item| matches!(item.diagnostic.kind, DiagnosticKind::CompileLimitExceeded { resource: "const steps", limit: 0 })))
    );
    assert_eq!(imported_limit(&old, client, id), expected(10));
    assert_eq!(provider_view.source().text(), PROVIDER);
}

#[test]
fn local_signature_edit_invalidates_siblings_but_not_the_next_item() {
    let mut sources = SourceDatabase::default();
    let file = insert_import_test_source(&mut sources, "locals", LOCALS);
    let mut db = SemanticDb::default();
    let cancel = CancellationToken::default();
    let old = snapshot(&mut db, &sources);
    let module = old.module(file).unwrap();
    let read = function_id(module, "read");
    let old_body = module.body(&read, &cancel).unwrap().unwrap();
    let old_id = old_body
        .lowered()
        .module
        .nodes
        .expressions()
        .find_map(|(id, _)| old_body.call(id).map(|_| id))
        .unwrap();
    assert!(old_body.is_valid());
    old.check_program(file, &cancel).unwrap();

    let text = LOCALS.replace("helper() -> i32", "helper() -> i64");
    sources
        .set("mem://locals", text, SourceLayer::Overlay)
        .unwrap();
    let next = snapshot(&mut db, &sources);
    let changed = next.module(file).unwrap();
    assert_eq!(
        module.lowered().module.items_fingerprint(),
        changed.lowered().module.items_fingerprint()
    );
    let before = db.semantic_cache.hits();
    let analysis = changed.analyze(&cancel).unwrap();
    let hits = db.semantic_cache.hits();
    assert!(hits.signatures > before.signatures);
    assert_eq!(hits.constants - before.constants, 1);
    assert_eq!(
        hits.bodies - before.bodies,
        1,
        "only keeper has unchanged prerequisites"
    );
    assert!(analysis.diagnostics().iter().any(|diagnostic| matches!(&diagnostic.kind, DiagnosticKind::ReturnTypeMismatch { function_name, expected, found } if function_name == "read" && expected == "i32" && found == "i64")));
    let body = changed.body(&read, &cancel).unwrap().unwrap();
    assert_eq!(body.eligibility(), BodyEligibility::Unavailable);
    assert!(body.expr(old_id).is_none());
    let helper = changed
        .items()
        .functions
        .iter()
        .find(|f| f.name == "helper")
        .unwrap();
    let new_call = body
        .lowered()
        .module
        .nodes
        .expressions()
        .find_map(|(id, _)| body.call(id))
        .unwrap();
    assert_eq!(new_call.target, CallTarget::Function(helper.id));
    let sibling = changed
        .body(&function_id(changed, "keeper"), &cancel)
        .unwrap()
        .unwrap();
    let foreign = body
        .lowered()
        .module
        .nodes
        .expressions()
        .find_map(|(id, _)| body.expr(id).map(|_| id))
        .unwrap();
    assert!(sibling.expr(foreign).is_none());
    assert!(sibling.expr_type(foreign).is_none());
    assert!(old_body.call(old_id).is_some());
    assert!(old_body.is_valid());
}

#[test]
fn participation_changes_invalidate_even_unchanged_bodies() {
    let mut sources = SourceDatabase::default();
    let text = "fn edit() -> i32 { 1 } fn unchanged() -> i32 { 2 }";
    let client = insert_import_test_source(&mut sources, "client", text);
    insert_import_test_source(&mut sources, "provider", "pub fn number() -> i32 { 3 }");
    let mut db = SemanticDb::default();
    let cancel = CancellationToken::default();
    let original = snapshot(&mut db, &sources);
    original.check_program(client, &cancel).unwrap();
    let old = original.module(client).unwrap();
    let participation = old.names().imports.participation_fingerprint();
    for expression in ["pkg::provider::number()", "{ val f = async { 3 }; 1 }"] {
        sources
            .set(
                "mem://client",
                text.replace("{ 1 }", &format!("{{ {expression} }}")),
                SourceLayer::Overlay,
            )
            .unwrap();
        let before = db.semantic_cache.hits();
        let new = snapshot(&mut db, &sources);
        let file = new.module(client).unwrap();
        file.analyze(&cancel).unwrap();
        assert_eq!(db.semantic_cache.hits(), before);
        assert_eq!(
            old.lowered().module.items_fingerprint(),
            file.lowered().module.items_fingerprint()
        );
        assert_ne!(
            participation,
            file.names().imports.participation_fingerprint()
        );
    }
}

#[test]
fn category_only_edit_invalidates_identity_on_an_imported_alias() {
    let mut sources = SourceDatabase::default();
    let original = "pub struct Token<T> { pub val data: T } pub type Key = Token<i32>;";
    insert_import_test_source(&mut sources, "provider", original);
    let client = insert_import_test_source(
        &mut sources,
        "client",
        "use pkg::provider::Key; fn same(a: Key, b: Key) -> bool { a === b }",
    );
    let mut db = SemanticDb::default();
    let diagnostics = |db: &mut SemanticDb, sources: &SourceDatabase| {
        snapshot(db, sources)
            .diagnostics(client, &Default::default())
            .unwrap()
    };
    let initial = diagnostics(&mut db, &sources);
    assert!(initial.is_empty(), "{initial:?}");
    sources
        .set(
            "mem://provider",
            original.replace("pub struct", "pub value struct"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let changed = diagnostics(&mut db, &sources);
    assert_eq!(changed, diagnostics(&mut SemanticDb::default(), &sources));
    assert!(
        matches!(changed.as_slice(), [error] if matches!(error.kind, DiagnosticKind::BinaryOperandTypeMismatch { operator: "===", .. })),
        "{changed:?}"
    );
}

#[test]
fn disk_direct_bodies_recheck_bindings_after_unit_import() {
    let bodies = include_str!("../../../tests/fixtures/analysis/incremental/direct_bindings.kgr");
    let cancel = CancellationToken::default();
    let check = |text: &str, previous: Option<&[u8]>| {
        let mut sources = SourceDatabase::default();
        insert_import_test_source(
            &mut sources,
            "provider",
            "pub struct Token; pub type Scalar = i32;",
        );
        let client = insert_import_test_source(&mut sources, "client", text);
        let package = PackageId::new("pkg");
        let session = BodySession::new(
            [1; 32],
            package.clone(),
            [package].into(),
            previous,
            BTreeMap::new(),
            &cancel,
        )
        .unwrap();
        let view = SemanticDb::default()
            .snapshot_with_session(sources.snapshot(), Some(&session), &cancel)
            .unwrap();
        let diagnostics = view.diagnostics(client, &cancel).unwrap();
        (diagnostics, session)
    };

    let (initial, session) = check(bodies, None);
    assert!(initial.is_empty(), "{initial:?}");
    assert_eq!(session.stats().retained, 3);
    let frame = session.encode(&cancel).unwrap().root;

    // Changing imports rules out the workspace key. A type-only Token leaves
    // both Value lookups untouched, so all three direct bodies must still hit.
    let type_only = format!("use pkg::provider::Scalar as Token;\n{bodies}");
    let (valid, session) = check(&type_only, Some(&frame));
    assert!(valid.is_empty(), "{valid:?}");
    assert_eq!(session.stats().reused, 3);

    let unit = format!("use pkg::provider::Token;\n{bodies}");
    let (cold, _) = check(&unit, None);
    let errors = cold
        .iter()
        .map(|d| {
            let span = d.span.unwrap();
            (d.kind.code(), &unit[span.start..span.end])
        })
        .collect::<Vec<_>>();
    assert_eq!(errors, [("E0307", "Token"), ("E0108", "Token")]);
    let (restored, session) = check(&unit, Some(&frame));
    let stats = session.stats();
    assert_eq!(restored, cold, "{stats:?}");
    assert_eq!((stats.checked, stats.reused), (2, 1));
}

#[test]
fn cached_argument_evidence_follows_the_current_parameter_site() {
    let mut sources = SourceDatabase::default();
    let provider =
        include_str!("../../../tests/fixtures/analysis/incremental/argument_provider.kgr");
    let client = include_str!("../../../tests/fixtures/analysis/incremental/argument_client.kgr");
    sources
        .bind_module(
            "mem://root",
            import_test_identity("provider").parent().unwrap(),
        )
        .unwrap();
    sources
        .set("mem://root", String::new(), SourceLayer::Base)
        .unwrap();
    let callee = insert_import_test_source(&mut sources, "provider", provider);
    let caller = insert_import_test_source(&mut sources, "client", client);
    let mut db = SemanticDb::default();
    let project = snapshot(&mut db, &sources);
    let project_record = |view: &ProjectView, client_access: DiagnosticSource| {
        let diagnostics = view.diagnostics(caller, &Default::default()).unwrap();
        let [diagnostic] = diagnostics.as_slice() else {
            panic!("{diagnostics:?}")
        };
        view.diagnostic_record(caller, diagnostic, |source| {
            if source.id() == caller {
                client_access
            } else {
                DiagnosticSource::ReadOnly
            }
        })
    };
    let original = project_record(&project, DiagnosticSource::Editable);
    assert_eq!(original.code, "E0204");
    let [primary, secondary] = original.labels.as_slice() else {
        panic!("{original:?}")
    };
    assert_eq!(primary.style, LabelStyle::Primary);
    assert_eq!(Some(primary.span), original.span);
    assert_eq!(primary.span.file, caller);
    assert_eq!(
        &client[primary.span.range.start..primary.span.range.end],
        r#""42""#
    );
    assert_eq!(secondary.style, LabelStyle::Secondary);
    assert_eq!(secondary.span.file, callee);
    assert_eq!(
        &provider[secondary.span.range.start..secondary.span.range.end],
        "count: i32"
    );
    let [suggestion] = original.suggestions.as_slice() else {
        panic!("{original:?}")
    };
    assert_eq!(suggestion.applicability, Applicability::MaybeIncorrect);
    let [edit] = suggestion.edits() else {
        panic!("{suggestion:?}")
    };
    assert_eq!(edit.span, primary.span);
    assert_eq!(edit.replacement, "42");
    assert!(
        project_record(&project, DiagnosticSource::ReadOnly)
            .suggestions
            .is_empty()
    );

    let prefix = "\n\n\n";
    sources
        .set(
            "mem://provider",
            format!("{prefix}{provider}"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let before = db.semantic_cache.hits();
    let current = sources.snapshot();
    let projected = project
        .physical_sources()
        .with_projected_edits(current.revision(), [current.file(callee).unwrap()])
        .unwrap();
    let moved = db
        .snapshot_edit(&project, projected, callee, &Default::default())
        .unwrap();
    assert!(moved.signature_reuse().unwrap().callable_contracts > 0);
    let record = project_record(&moved, DiagnosticSource::Editable);
    assert!(db.semantic_cache.hits().bodies > before.bodies);
    let cold = snapshot(&mut SemanticDb::default(), &sources);
    assert_eq!(record, project_record(&cold, DiagnosticSource::Editable));
    let new_site = record.labels[1].span;
    assert_eq!(
        new_site.range.start,
        secondary.span.range.start + prefix.len()
    );
    assert_ne!(new_site.revision, secondary.span.revision);
    assert_eq!(
        original,
        project_record(&project, DiagnosticSource::Editable)
    );
}

#[test]
fn diagnostic_projection_checks_geometry_and_module_budget() {
    let mut sources = SourceDatabase::default();
    let file = insert_import_test_source(&mut sources, "geometry", GEOMETRY);
    let mut db = SemanticDb::default();
    let cancel = CancellationToken::default();
    let old = snapshot(&mut db, &sources);
    let module = old.module(file).unwrap();
    let old_diagnostics = module.analyze(&cancel).unwrap().diagnostics();
    let collect_kind = |diagnostics: &[Diagnostic]| {
        diagnostics
            .iter()
            .map(|item| (item.kind.clone(), item.span.unwrap(), item.related()))
            .collect::<Vec<_>>()
    };
    let expected = collect_kind(old_diagnostics);
    let result = old_diagnostics
        .iter()
        .find(|d| matches!(d.kind, DiagnosticKind::ReturnTypeMismatch { .. }))
        .unwrap();
    let expression = result.span.unwrap();
    let annotation = result.related().expect("return type annotation");
    assert_eq!(&GEOMETRY[expression.start..expression.end], "false");
    assert_eq!(&GEOMETRY[annotation.start..annotation.end], "i32");
    let checked = module.signatures(&cancel).unwrap();
    assert!(
        checked
            .diagnostics()
            .iter()
            .any(|d| matches!(d.anchor, ItemAnchor::Field(_)))
    );
    assert!(
        checked
            .diagnostics()
            .iter()
            .any(|d| matches!(d.anchor, ItemAnchor::Variant(_)))
    );

    let shifted = format!("\n{GEOMETRY}");
    sources
        .set("mem://geometry", shifted.clone(), SourceLayer::Overlay)
        .unwrap();
    let before = db.semantic_cache.hits();
    let moved_project = snapshot(&mut db, &sources);
    let moved = moved_project.module(file).unwrap();
    let shifted_diagnostics = moved.analyze(&cancel).unwrap().diagnostics();
    assert_eq!(
        collect_kind(shifted_diagnostics),
        expected
            .iter()
            .map(|(kind, span, related)| {
                let shift = |span: Span| Span::new(span.start + 1, span.end + 1);
                (kind.clone(), shift(*span), related.map(shift))
            })
            .collect::<Vec<_>>()
    );
    let hits = db.semantic_cache.hits();
    assert!(hits.signatures > before.signatures);
    assert_eq!(hits.constants - before.constants, 1);
    assert_eq!(hits.bodies - before.bodies, 2);

    let second_field = shifted.rfind("val x: i32").unwrap();
    let comment = format!(
        "{}val /* field */ {}",
        &shifted[..second_field],
        &shifted[second_field + "val ".len()..]
    )
    .replace("    false", "    /* result */ false");
    sources
        .set("mem://geometry", comment.clone(), SourceLayer::Overlay)
        .unwrap();
    let mutated = snapshot(&mut db, &sources);
    let before = db.semantic_cache.hits();
    let diagnostics = mutated.diagnostics(file, &cancel).unwrap();
    assert_eq!(db.semantic_cache.hits().bodies - before.bodies, 1);
    let fresh = snapshot(&mut SemanticDb::default(), &sources);
    assert_eq!(diagnostics, fresh.diagnostics(file, &cancel).unwrap());
    let field = diagnostics.iter().find(|d| matches!(&d.kind, DiagnosticKind::DuplicateField { struct_name, .. } if struct_name == "Pair")).unwrap().span.unwrap();
    assert_eq!(
        field.start,
        comment.find("/* field */ x").unwrap() + "/* field */ ".len()
    );
    assert_eq!(&comment[field.start..field.end], "x");

    let start = comment.find("fn bad").unwrap();
    let next_item = comment.find("fn wrong").unwrap();
    let swapped = format!(
        "{}{}\n\n{}\n",
        &comment[..start],
        comment[next_item..].trim_end(),
        comment[start..next_item].trim_end()
    );
    sources
        .set("mem://geometry", swapped.clone(), SourceLayer::Overlay)
        .unwrap();
    let before = db.semantic_cache.hits();
    let reordered = snapshot(&mut db, &sources);
    assert!(reordered.diagnostics(file, &cancel).unwrap().iter().any(|d| matches!(&d.kind, DiagnosticKind::UnknownType { function_name, .. } if function_name == "bad") && d.span.is_some_and(|span| span.start == swapped.find("Missing").unwrap())));
    assert_eq!(db.semantic_cache.hits(), before);

    let inserted = swapped.replace(
        "/* result */ false",
        "fn nested(input: i32) -> i32 { input } /* result */ false",
    );
    sources
        .set("mem://geometry", inserted.clone(), SourceLayer::Overlay)
        .unwrap();
    let reallocated = snapshot(&mut db, &sources);
    let active = reallocated.module(file).unwrap();
    let bad = |module: ModuleView<'_>| {
        let header = module
            .items()
            .functions
            .iter()
            .find(|f| f.name == "bad")
            .unwrap();
        (header.id, header.params[0].ty)
    };
    let previous = reordered.module(file).unwrap();
    let (old_function, old_type) = bad(previous);
    let (function, annotation) = bad(active);
    assert_ne!(old_function, function);
    assert_ne!(old_type.index(), annotation.index());
    assert_eq!(
        active.lowered().module.items_fingerprint(),
        previous.lowered().module.items_fingerprint()
    );
    let before = db.semantic_cache.hits();
    let anchor = active.signatures(&cancel).unwrap().diagnostics().iter().find(|d| matches!(&d.kind, DiagnosticKind::UnknownType { function_name, .. } if function_name == "bad")).unwrap();
    assert!(db.semantic_cache.hits().signatures > before.signatures);
    assert_eq!(anchor.anchor, ItemAnchor::TypeRef(annotation));
    assert_eq!(
        anchor.project(active.lowered()).span,
        Some(Span::new(
            inserted.find("Missing").unwrap(),
            inserted.find("Missing").unwrap() + "Missing".len()
        ))
    );

    db.set_max_semantic_diagnostics(0);
    let before = db.semantic_cache.hits();
    snapshot(&mut db, &sources)
        .diagnostics(file, &cancel)
        .unwrap();
    assert_eq!(db.semantic_cache.hits(), before);
    let truncated = snapshot(&mut db, &sources);
    let hidden = truncated.module(file).unwrap();
    let before = db.semantic_cache.hits();
    let [notice] = hidden.analyze(&cancel).unwrap().diagnostics() else {
        panic!("a zero budget must retain only the truncation notice");
    };
    assert!(notice.is_truncation());
    assert!(matches!(
        notice.kind,
        DiagnosticKind::CompileLimitExceeded {
            resource: "semantic diagnostics",
            limit: 0
        }
    ));
    assert_eq!(db.semantic_cache.hits().bodies - before.bodies, 3);
    let wrong = hidden
        .items()
        .functions
        .iter()
        .find(|f| f.name == "wrong")
        .unwrap();
    assert_eq!(
        hidden.body_eligibility(wrong.id, &cancel).unwrap(),
        BodyEligibility::Unavailable
    );
    assert!(matches!(
        truncated.check_program(file, &cancel),
        Err(ProgramCheckError::Diagnostics(records))
            if records.iter().any(|record| record.diagnostic == *notice)
    ));
}

#[test]
fn package_rebinding_changes_semantic_keys_without_moving_source_sites() {
    let mut sources = SourceDatabase::default();
    let documents = [
        (
            "app",
            "root",
            "use selected::{value, Amount}; fn read() -> Amount { value() }",
        ),
        (
            "left",
            "",
            "pub type Amount = i32; pub fn value() -> Amount { 1 }",
        ),
        (
            "right",
            "",
            "pub type Amount = i64; pub fn value() -> Amount { 2 }",
        ),
    ];
    let mut db = SemanticDb::default();
    let cancel = CancellationToken::default();
    let original = authored_sources(&mut sources, documents, &[("app", "selected", "left")]);
    let root = original
        .module(&ModuleIdentity::new("app", ["root"]).unwrap())
        .unwrap()
        .id();
    let old = db.snapshot(original, &cancel).unwrap();
    let resolve = |project: &ProjectView| {
        let file = project.module(root).unwrap();
        let ResolvedTarget::Source(target) = *file.names().imports.directives[0]
            .resolution
            .target()
            .unwrap()
        else {
            panic!("source function")
        };
        let body = file
            .body(&function_id(file, "read"), &cancel)
            .unwrap()
            .unwrap();
        let call = body
            .lowered()
            .module
            .nodes
            .expressions()
            .find_map(|(id, _)| body.call(id))
            .unwrap();
        let CallTarget::SourceFunction(definition) = call.target else {
            panic!("canonical call")
        };
        (definition, target, call.signature.unwrap().return_type)
    };
    let (left, old_target, result) = resolve(&old);
    assert_eq!(left.module().package().as_str(), "left");
    assert_eq!(result, Ty::builtin(BuiltinType::I32));
    let before = db.semantic_cache.hits();
    let warm = db
        .snapshot(old.physical_sources().clone(), &cancel)
        .unwrap();
    assert_eq!(resolve(&warm).2, result);
    let hits = db.semantic_cache.hits();
    assert_eq!(hits.type_surfaces - before.type_surfaces, 1);
    assert_eq!(hits.bodies - before.bodies, 1);
    assert!(
        old.check_program(root, &cancel)
            .unwrap()
            .source_function(&old_target)
            .is_some()
    );
    let before = db.semantic_cache.hits();
    let rebound = authored_sources(&mut sources, documents, &[("app", "selected", "right")]);
    let next = db.snapshot(rebound, &cancel).unwrap();
    let (right, current_target, result) = resolve(&next);
    assert_eq!(right.module().package().as_str(), "right");
    assert_eq!(result, Ty::builtin(BuiltinType::I64));
    assert_eq!(db.semantic_cache.hits(), before);
    assert_ne!(old_target.unit, current_target.unit);
    let checked = next.check_program(root, &cancel).unwrap();
    assert!(checked.source_function(&current_target).is_some());
    assert!(checked.source_function(&old_target).is_none());
    assert_eq!(
        old.module(root).unwrap().source().text(),
        next.module(root).unwrap().source().text()
    );
}

#[test]
fn bounded_body_eviction_cannot_invalidate_a_retained_view() {
    let mut sources = SourceDatabase::default();
    let body_capacity = 2;
    let file = insert_import_test_source(&mut sources, "bounded", BODY_CACHE_EVICTION);
    let mut db = SemanticDb::default();
    db.set_semantic_cache_limits(SemanticCacheLimits {
        bodies: body_capacity,
        ..Default::default()
    });
    let cancel = CancellationToken::default();
    let old = snapshot(&mut db, &sources);
    let module = old.module(file).unwrap();
    let first = function_id(module, "first");
    let second = function_id(module, "second");
    let third = function_id(module, "third");
    let body = module.body(&first, &cancel).unwrap().unwrap();
    let BodyOwner::Function(function) = body.body_owner() else {
        panic!("function")
    };
    let root = body.lowered().module.function_body(function).unwrap();
    let expr = body.lowered().module.nodes.block(root).tail_expr().unwrap();
    assert_eq!(expr.owner(), HirOwner::Body(body.body_owner()));
    module.body(&second, &cancel).unwrap().unwrap();

    let active = snapshot(&mut db, &sources);
    let next = active.module(file).unwrap();
    next.body(&first, &cancel).unwrap().unwrap();
    next.body(&third, &cancel).unwrap().unwrap();
    assert_eq!(
        db.semantic_cache.entries.lock().unwrap().bodies.len(),
        body_capacity
    );
    let before = db.semantic_cache.hits();
    next.body(&first, &cancel).unwrap().unwrap();
    assert_eq!(
        db.semantic_cache.hits().bodies,
        before.bodies + 1,
        "touching the first body preserved its cache entry"
    );
    next.body(&second, &cancel).unwrap().unwrap();
    assert_eq!(db.semantic_cache.hits().bodies, before.bodies + 1);
    let baseline = active.check_program(file, &cancel).unwrap();
    CheckedSourceModule::for_program(&baseline, &cancel).unwrap();
    drop(db);
    let mut cold = SemanticDb::default();
    cold.set_semantic_cache_limits(SemanticCacheLimits {
        bodies: 0,
        ..Default::default()
    });
    sources
        .set(
            "mem://bounded",
            BODY_CACHE_EVICTION.replace("43", "44"),
            SourceLayer::Base,
        )
        .unwrap();
    let update = snapshot(&mut cold, &sources);
    let (current, changes) = update.check_update(file, &baseline, &cancel).unwrap();
    assert_eq!(changes.changed, [first.clone()].into_iter().collect());
    let rebound = CheckedSourceModule::for_program(&current, &cancel).unwrap();
    assert_eq!(rebound[0].bodies().count(), 3);
    for key in [&second, &third] {
        let facts = |program: &CheckedProgram| {
            let owner = program.root();
            let Some(ResolvedName::Function(id)) = owner.declarations.definition_target(key) else {
                panic!("checked owner")
            };
            owner
                .typed
                .type_table()
                .detached_body(BodyOwner::Function(id))
                .unwrap()
        };
        assert!(Arc::ptr_eq(&facts(&baseline), &facts(&current)));
    }
    assert!(body.is_valid());
    assert_eq!(
        body.expr_type(expr),
        Some(&ScalarValue::integer(43, IntegerType::I32).unwrap().ty())
    );
    assert_eq!(next.source().text(), BODY_CACHE_EVICTION);
}
