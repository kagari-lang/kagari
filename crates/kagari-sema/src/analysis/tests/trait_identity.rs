use crate::db::ProjectView;
use crate::db::SemanticDb;
use crate::{declarations::DeclarationId, typeck::table::CallTarget};
use kagari_source::source_database::{SourceDatabase, SourceLayer};

const SOURCE: &str = "trait Get { fn get(self) -> i32; } struct Point { val n: i32 } impl Get for Point { fn get(self) -> i32 { self.n } } fn read<T: Get>(p: T) -> i32 { p.get() } fn main() -> i32 { read(Point { n: 7 }) }";

fn analyze(db: &mut SemanticDb, sources: &SourceDatabase) -> ProjectView {
    db.snapshot(sources.snapshot(), &Default::default())
        .unwrap()
}

#[test]
fn selected_method_receivers_follow_their_lowering_and_keep_nominal_targets() {
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("cache.kgr", SOURCE.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let old = analyze(&mut db, &sources);
    let authoring_before = old
        .module(file)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .clone();
    let before = authoring_before.facts();
    let read = before
        .declarations
        .iter()
        .find(|d| d.name == "read")
        .unwrap();
    let DeclarationId::Definition(owner) = &read.id else {
        panic!("function declaration");
    };
    let original_project = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let original = original_project
        .module_by_identity((owner).module())
        .expect("selected module")
        .body(owner, &Default::default())
        .unwrap()
        .unwrap();
    let old_call = original
        .lowered()
        .module
        .nodes
        .expressions()
        .find_map(|(expr, _)| {
            original
                .type_table()
                .call_resolution(expr)
                .filter(|call| matches!(call.target, CallTarget::TraitMethod { .. }))
                .map(|call| (expr, call))
        })
        .unwrap();
    sources
        .set(
            "cache.kgr",
            SOURCE.replace("{ self.n }", "{ val n = self.n; n }"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let current_project = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let current = current_project
        .module_by_identity((owner).module())
        .expect("selected module")
        .body(owner, &Default::default())
        .unwrap()
        .unwrap();
    assert!(current.type_table().call_resolution(old_call.0).is_none());
    let new_call = current
        .lowered()
        .module
        .nodes
        .expressions()
        .find_map(|(id, _)| {
            current
                .type_table()
                .call_resolution(id)
                .filter(|call| matches!(call.target, CallTarget::TraitMethod { .. }))
        })
        .unwrap();
    assert_eq!(old_call.1.target, new_call.target);
    assert_ne!(
        old_call.1.receiver.unwrap().arena(),
        new_call.receiver.unwrap().arena()
    );
    let mut fresh_db = SemanticDb::default();
    let fresh_declarations = fresh_db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let query = owner.clone();
    let fresh_owner = fresh_declarations
        .module(file)
        .unwrap()
        .declarations()
        .canonical_source_name(&query)
        .unwrap();
    let fresh_project = fresh_db
        .snapshot(sources.snapshot(), &Default::default())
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
}
