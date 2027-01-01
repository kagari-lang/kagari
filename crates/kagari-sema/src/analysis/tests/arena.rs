use crate::db::{ProjectView, SemanticDb};
use crate::resolver::resolved::ResolvedName;
use kagari_hir::hir::{ids::HirOwner, nodes::HirNodes, stmt::StmtKind};
use kagari_hir::test_support::local_id;
use kagari_source::source_database::{SourceDatabase, SourceLayer};

fn analyze(db: &mut SemanticDb, source: &SourceDatabase) -> ProjectView {
    db.snapshot(source.snapshot(), &Default::default()).unwrap()
}

#[test]
fn identical_local_slots_from_different_lowerings_cannot_resolve() {
    let mut sources = SourceDatabase::default();
    let text = include_str!("../../../tests/fixtures/analysis/arena_bindings.kgr");
    let left_id = sources
        .set("left.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let right_id = sources
        .set("right.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = analyze(&mut SemanticDb::default(), &sources);
    let right_module = snapshot.module(right_id).unwrap();
    let cancel = Default::default();
    let left = snapshot
        .module(left_id)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .facts();
    let right = snapshot
        .module(right_id)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .facts();
    assert_ne!(
        left.lowered.module.nodes.arena(),
        right.lowered.module.nodes.arena()
    );
    let a = &left.lowered.module.headers.functions[0];
    let b = &right.lowered.module.headers.functions[0];
    let left_root = left.lowered.module.function_body(a.id).unwrap();
    let right_root = right.lowered.module.function_body(b.id).unwrap();
    assert_eq!(left_root.index(), right_root.index());
    assert_ne!(left_root, right_root);
    assert_eq!(a.params[0].id.index(), b.params[0].id.index());
    assert_ne!(a.params[0].id, b.params[0].id);
    assert_ne!(a.params[0].ty, b.params[0].ty);
    assert!(std::ptr::eq(
        left.lowered.module.parameter(a.params[0].id),
        &a.params[0]
    ));
    assert!(std::panic::catch_unwind(|| right.lowered.module.parameter(a.params[0].id)).is_err());
    assert!(right.typed.type_table.type_ref(a.params[0].ty).is_none());
    assert!(
        right
            .declarations
            .target(ResolvedName::Param(a.params[0].id))
            .is_none()
    );
    let body_owner = ResolvedName::Function(b.id);
    let definition = right.declarations.definition(body_owner).unwrap();
    let body = right_module.body(definition, &cancel).unwrap().unwrap();
    let retained = right
        .lowered
        .module
        .nodes
        .expressions()
        .find(|(id, _)| body.expr(*id).is_some())
        .unwrap()
        .0;
    assert_eq!(
        body.expr_span(retained),
        Some(right.lowered.module.expr_span(retained))
    );
    assert_eq!(
        body.expr_type(retained).cloned(),
        right.typed.type_table.expr_type(retained)
    );
    for (expr, _) in left.lowered.module.nodes.expressions() {
        assert!(body.expr(expr).is_none());
        assert!(body.expr_span(expr).is_none());
        assert!(body.expr_type(expr).is_none());
        assert!(right.typed.type_table.expr_type(expr).is_none());
        assert!(right.names.expr_resolution(expr).is_none());
    }
    let left_stmt = left
        .lowered
        .module
        .block(left_root)
        .statements()
        .next()
        .unwrap();
    let right_stmt = right
        .lowered
        .module
        .block(right_root)
        .statements()
        .next()
        .unwrap();
    assert_eq!(left_stmt.index(), right_stmt.index());
    assert_ne!(left_stmt, right_stmt);
    let StmtKind::Binding {
        pattern: left_pattern,
        ..
    } = left.lowered.module.stmt(left_stmt).kind
    else {
        panic!("binding");
    };
    let StmtKind::Binding {
        pattern: right_pattern,
        ..
    } = right.lowered.module.stmt(right_stmt).kind
    else {
        panic!("binding");
    };
    let nodes = &left.lowered.module.nodes;
    let binding = |nodes: &HirNodes, pattern| {
        let mut local = None;
        nodes
            .try_for_each_pattern_binding(pattern, |id, name| {
                assert_eq!(nodes.local(id).name, name);
                assert!(local.replace(id).is_none());
                Ok::<_, ()>(())
            })
            .unwrap();
        local.unwrap()
    };
    let left_local = binding(nodes, left_pattern);
    let right_local = binding(&right.lowered.module.nodes, right_pattern);
    assert_eq!(left_pattern.index(), right_pattern.index());
    assert_ne!(left_pattern, right_pattern);
    assert_eq!(left_local.index(), right_local.index());
    assert_ne!(left_local, right_local);
    assert!(right.typed.type_table.local_type(left_local).is_none());
    assert!(std::panic::catch_unwind(|| right.lowered.module.nodes.local(left_local)).is_err());
    let wrong_owner = local_id(
        left_local.arena(),
        HirOwner::Declaration,
        left_local.index(),
    );
    assert!(std::panic::catch_unwind(|| nodes.local(wrong_owner)).is_err());
    // Internal node/span access rejects foreign IDs before indexing by the slot.
    assert!(std::panic::catch_unwind(|| right.lowered.module.block(left_root)).is_err());
    assert!(
        std::panic::catch_unwind(|| right.lowered.module.parameter_site(a.params[0].id)).is_err()
    );
    assert!(std::panic::catch_unwind(|| right.lowered.module.stmt(left_stmt)).is_err());
    assert!(
        std::panic::catch_unwind(|| binding(&right.lowered.module.nodes, left_pattern)).is_err()
    );
}

#[test]
fn edited_lowerings_reject_old_local_ids_without_changing_retained_facts() {
    let mut sources = SourceDatabase::default();
    let text = "fn value(x: i32) -> i32 { x + 1 }";
    let id = sources
        .set("edit.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let old = analyze(&mut db, &sources);
    let old_facts = old
        .module(id)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .facts();
    let old_expr = old_facts
        .lowered
        .module
        .nodes
        .expressions()
        .find(|(expr, _)| old_facts.typed.type_table.expr_type(*expr).is_some())
        .unwrap()
        .0;
    sources
        .set("edit.kgr", format!("\n\n{text}"), SourceLayer::Overlay)
        .unwrap();
    let edited = analyze(&mut db, &sources);
    let new = edited
        .module(id)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .facts();
    assert_ne!(old_expr.arena(), new.lowered.module.nodes.arena());
    assert!(new.typed.type_table.expr_type(old_expr).is_none());
    assert!(old_facts.typed.type_table.expr_type(old_expr).is_some());
    let old_span = old_facts.lowered.module.expr_span(old_expr);
    let new_expr = new
        .lowered
        .module
        .nodes
        .expressions()
        .nth(old_expr.index())
        .unwrap()
        .0;
    let new_span = new.lowered.module.expr_span(new_expr);
    assert_eq!(
        (new_span.start, new_span.end),
        (old_span.start + 2, old_span.end + 2)
    );
    assert!(std::panic::catch_unwind(|| new.lowered.module.expr_span(old_expr)).is_err());
    let old_parameter = old_facts.lowered.module.headers.functions[0].params[0].id;
    let new_parameter = new.lowered.module.headers.functions[0].params[0].id;
    assert_eq!((old_parameter.index(), new_parameter.index()), (0, 0));
    assert_eq!(old_facts.lowered.module.parameter(old_parameter).name, "x");
    assert_eq!(new.lowered.module.parameter(new_parameter).name, "x");
    assert!(std::panic::catch_unwind(|| new.lowered.module.parameter(old_parameter)).is_err());
    assert!(
        std::panic::catch_unwind(|| new
            .lowered
            .module
            .parameter_site(old_parameter)
            .name_or_full())
        .is_err()
    );
}

#[test]
fn interleaved_queries_reuse_exact_lowering_but_not_source_units() {
    let mut sources = SourceDatabase::default();
    let text = "fn value(x: i32) -> i32 { val y: i32 = x; y }";
    let id = sources
        .set("stages.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let old_source = sources.snapshot();
    let mut db = SemanticDb::default();
    let old = analyze(&mut db, &sources);
    // Keep an independent session with the same resident source. The live
    // session replaces its single document slot when it sees the overlay.
    let mut independent = db.clone();
    let old_arena = old
        .module(id)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .facts()
        .lowered
        .module
        .nodes
        .arena();
    sources
        .set(
            "stages.kgr",
            text.replace("= x", "= x + 1"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let newest_declarations = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    // Explicit reuse may share the unchanged unit as well as the HIR.
    let retained = old
        .source_reuse()
        .snapshot(&mut db, old_source.clone(), &Default::default())
        .unwrap();
    // Without an explicit prior, revisiting the evicted revision in this
    // session must not bind either version's catalog to the rebuilt HIR.
    let rebuilt = db
        .snapshot(old_source.clone(), &Default::default())
        .unwrap();
    let rebuilt_file = rebuilt.module(id).unwrap();
    let rebuilt_arena = rebuilt_file.lowered().module.nodes.arena();
    assert_ne!(rebuilt_arena, old_arena);
    assert_ne!(
        rebuilt_arena,
        newest_declarations
            .module(id)
            .unwrap()
            .lowered()
            .module
            .nodes
            .arena()
    );
    assert!(
        rebuilt_file
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    let reconstructed = independent
        .snapshot(old_source, &Default::default())
        .unwrap();
    let file = reconstructed.module(id).unwrap();
    let arena = file
        .analyze(&Default::default())
        .unwrap()
        .facts()
        .lowered
        .module
        .nodes
        .arena();
    assert_eq!(old_arena, arena);
    let old_catalog = &old.module_graph().catalog;
    let current_catalog = &reconstructed.module_graph().catalog;
    let old_unit = old_catalog.source_unit(file.identity()).unwrap();
    let current_unit = current_catalog.source_unit(file.identity()).unwrap();
    assert!(old_unit.matches(file.lowered(), old_catalog));
    assert!(!old_unit.matches(rebuilt_file.lowered(), &rebuilt.module_graph().catalog));
    assert!(old_unit.matches(
        retained.module(id).unwrap().lowered(),
        &retained.module_graph().catalog
    ));
    assert!(current_unit.matches(file.lowered(), current_catalog));
    assert!(!old_unit.matches(file.lowered(), current_catalog));
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        file.analyze(&Default::default()).unwrap().diagnostics()
    );
    let signatures = reconstructed.module(id).unwrap();
    assert!(std::ptr::eq(
        file.signatures(&Default::default()).unwrap(),
        signatures.signatures(&Default::default()).unwrap()
    ));
    let signature = &file.signatures(&Default::default()).unwrap().functions()[0];
    assert_eq!(signature.params[0].id.arena(), arena);
    let ty = file
        .analyze(&Default::default())
        .unwrap()
        .facts()
        .lowered
        .module
        .headers
        .functions[0]
        .params[0]
        .ty;
    assert!(
        file.signatures(&Default::default())
            .unwrap()
            .signature_facts()
            .type_ref(ty)
            .is_some()
    );
    let fresh = analyze(&mut SemanticDb::default(), &sources);
    let latest = analyze(&mut db, &sources);
    latest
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
            latest
                .module(id)
                .unwrap()
                .analyze(&Default::default())
                .unwrap()
                .facts()
                .lowered
                .module
                .nodes
                .arena(),
            fresh
                .module(id)
                .unwrap()
                .analyze(&Default::default())
                .unwrap()
                .facts()
                .lowered
                .module
                .nodes
                .arena(),
        );
    let header = newest_declarations.module(id).unwrap();
    let latest_header = latest.module(id).unwrap();
    assert_ne!(latest_header.lowered().module.nodes.arena(), arena);
    assert_eq!(
        header.source().revision(),
        latest_header.source().revision()
    );
    assert_eq!(
        header.signature_diagnostics(&Default::default()).unwrap(),
        latest_header
            .signature_diagnostics(&Default::default())
            .unwrap()
    );
    assert!(std::ptr::eq(
        latest_header.lowered(),
        latest
            .module(id)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .facts()
            .lowered
            .as_ref()
    ));
}
