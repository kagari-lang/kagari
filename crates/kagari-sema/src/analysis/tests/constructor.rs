use crate::db::ProjectView;
use crate::db::SemanticDb;
use crate::declarations::DeclarationId;
use crate::tests::with_standard_sources;
use kagari_hir::hir::expr::ExprKind;
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

fn analyze(db: &mut SemanticDb, sources: &SourceDatabase) -> ProjectView {
    db.snapshot(
        with_standard_sources(sources.snapshot()),
        &Default::default(),
    )
    .unwrap()
}

#[test]
fn struct_update_facts_remap_rebase_and_invalidate_with_their_base_and_fields() {
    let text = "struct Item { val value: i32, val flag: bool } fn first() -> i32 { 1 } fn keep(base: Item, other: Item) -> Item { Item { value: 42, ..base } }";
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("update-reuse.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let old = analyze(&mut db, &sources);
    let authoring = old
        .module(file)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .clone();
    let facts = authoring.facts();
    let DeclarationId::Definition(owner) = &facts
        .declarations
        .iter()
        .find(|declaration| declaration.name == "keep")
        .unwrap()
        .id
    else {
        panic!("function declaration");
    };
    let owner = owner.clone();
    let body_project = db
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let body = body_project
        .module_by_identity((owner).module())
        .expect("selected module")
        .body(&owner, &Default::default())
        .unwrap()
        .unwrap();
    assert!(body.diagnostics().is_empty());
    let old_init = body
        .lowered()
        .module
        .nodes
        .expressions()
        .find(|(_, expr)| matches!(expr.kind, ExprKind::StructInit { .. }))
        .unwrap()
        .0;
    let old_target = body.type_table().struct_init(old_init).unwrap();
    assert_eq!(old_target.fields.len(), 1);
    assert_eq!(old_target.base_fields.len(), 1);
    let changed = text.replace("{ 1 }", "{ val n = 2; n }");
    sources
        .set("update-reuse.kgr", changed.clone(), SourceLayer::Overlay)
        .unwrap();
    let current_project = db
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let current = current_project
        .module_by_identity((owner).module())
        .expect("selected module")
        .body(&owner, &Default::default())
        .unwrap()
        .unwrap();
    assert!(current.type_table().struct_init(old_init).is_none());
    let mut fresh_db = SemanticDb::default();
    let declarations = fresh_db
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let path = owner.clone();
    let fresh_owner = declarations
        .module(file)
        .unwrap()
        .declarations()
        .canonical_source_name(&path)
        .unwrap();
    let fresh_project = fresh_db
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let fresh = fresh_project
        .module_by_identity((fresh_owner).module())
        .expect("selected module")
        .body(fresh_owner, &Default::default())
        .unwrap()
        .unwrap();
    current.type_table().assert_same_source_facts(
        fresh.type_table(),
        current.lowered().module.nodes.arena(),
        fresh.lowered().module.nodes.arena(),
    );
    for text in [
        changed.replace("..base", "..other"),
        changed.replace("flag: bool", "flag: String"),
    ] {
        sources
            .set("update-reuse.kgr", text, SourceLayer::Overlay)
            .unwrap();
        let invalidated_project = db
            .snapshot(
                with_standard_sources(sources.snapshot()),
                &Default::default(),
            )
            .unwrap();
        let invalidated = invalidated_project
            .module_by_identity((owner).module())
            .expect("selected module")
            .body(&owner, &Default::default())
            .unwrap()
            .unwrap();
        assert!(
            invalidated.diagnostics().is_empty(),
            "{:?}",
            invalidated.diagnostics()
        );
    }
    let rebased = analyze(&mut db, &sources);
    let authoring = rebased
        .module(file)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .clone();
    let facts = authoring.facts();
    for (id, _) in facts.lowered.module.nodes.expressions() {
        if let Some(target) = facts.typed.type_table.struct_init(id) {
            let field = facts.aggregates.field(&target.base_fields[0]).unwrap();
            assert_eq!(field.name, "flag");
            assert_eq!(field.ty, Ty::builtin(BuiltinType::String));
        }
    }
    assert_eq!(
        body.type_table()
            .struct_init(old_init)
            .unwrap()
            .base_fields
            .len(),
        1
    );
}

#[test]
fn independent_body_queries_rebase_constructor_targets_and_invalidate_payload_changes() {
    let text =
        "enum Event { Data(i32) } fn first() -> i32 { 1 } fn keep() -> Event { Event::Data(7) }";
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("cache.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let old = analyze(&mut db, &sources);
    let authoring_old_facts = old
        .module(file)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .clone();
    let old_facts = authoring_old_facts.facts();
    let DeclarationId::Definition(owner) = &old_facts
        .declarations
        .iter()
        .find(|d| d.name == "keep")
        .unwrap()
        .id
    else {
        panic!("function")
    };
    let body_project = db
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let body = body_project
        .module_by_identity((owner).module())
        .expect("selected module")
        .body(owner, &Default::default())
        .unwrap()
        .unwrap();
    assert!(body.diagnostics().is_empty());
    let old_expr = body
        .lowered()
        .module
        .nodes
        .expressions()
        .find(|(id, e)| {
            matches!(e.kind, ExprKind::Call { .. })
                && body.type_table().enum_constructor(*id).is_some()
        })
        .unwrap()
        .0;
    let changed = text.replace("{ 1 }", "{ val n = 2; n }");
    sources
        .set("cache.kgr", changed.clone(), SourceLayer::Overlay)
        .unwrap();
    let current_project = db
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let current = current_project
        .module_by_identity((owner).module())
        .expect("selected module")
        .body(owner, &Default::default())
        .unwrap()
        .unwrap();
    assert!(current.type_table().enum_constructor(old_expr).is_none());
    let mut fresh_db = SemanticDb::default();
    let fresh_declarations = fresh_db
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let query = owner.clone();
    let fresh_owner = fresh_declarations
        .module(file)
        .unwrap()
        .declarations()
        .canonical_source_name(&query)
        .unwrap();
    let fresh_project = fresh_db
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let fresh = fresh_project
        .module_by_identity((fresh_owner).module())
        .expect("selected module")
        .body(fresh_owner, &Default::default())
        .unwrap()
        .unwrap();
    current.type_table().assert_same_source_facts(
        fresh.type_table(),
        current.lowered().module.nodes.arena(),
        fresh.lowered().module.nodes.arena(),
    );
    sources
        .set(
            "cache.kgr",
            changed.replace("Data(i32)", "Data(String)"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let invalidated_project = db
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let invalidated = invalidated_project
        .module_by_identity((owner).module())
        .expect("selected module")
        .body(owner, &Default::default())
        .unwrap()
        .unwrap();
    assert!(
        invalidated
            .diagnostics()
            .iter()
            .any(|d| matches!(d.kind, DiagnosticKind::ArgumentTypeMismatch { .. }))
    );
    assert!(body.diagnostics().is_empty());
}
