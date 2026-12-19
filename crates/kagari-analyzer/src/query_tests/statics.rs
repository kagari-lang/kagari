use crate::AnalyzerQueries;
use crate::file::FileQueries;
use kagari_base::identity::ModuleIdentity;
use kagari_hir::hir::expr::ExprKind;
use kagari_sema::db::SemanticDb;
use kagari_sema::{analysis::eligibility::BodyEligibility, resolver::resolved::ResolvedName};
use kagari_source::{
    identity::FileId,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{scalar::BuiltinType, ty::Ty};

fn insert(sources: &mut SourceDatabase, name: &str, text: &str) -> FileId {
    let path = format!("mem://{name}");
    sources
        .bind_module(&path, ModuleIdentity::new("pkg", name.split("::")).unwrap())
        .unwrap();
    sources.set(&path, text.into(), SourceLayer::Base).unwrap()
}

#[test]
fn static_imports_reexports_inline_modules_and_navigation_keep_original_identity() {
    let mut sources = SourceDatabase::default();
    let owner_text = "pub static var counter: i32 = seed(); pub static val fixed: i32 = 4; fn seed() -> i32 { 1 }";
    let owner = insert(&mut sources, "state", owner_text);
    insert(
        &mut sources,
        "facade",
        "pub use pkg::state::counter as exposed;",
    );
    let text = "use pkg::facade::exposed as count; static val start: i32 = count; fn run() -> i32 { count += 1; count } mod child {
    use super::*; pub static val nested: i32 = 2; } fn nested() -> i32 { child::nested }";
    let root = insert(&mut sources, "root", text);
    let snapshot = SemanticDb::default()
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    snapshot.check_program(root, &Default::default()).unwrap();
    let file = snapshot.module(root).unwrap();
    let target = snapshot
        .queries()
        .definition_at(root, text.rfind("count }").unwrap(), &Default::default())
        .unwrap()
        .unwrap();
    assert_eq!(target.source_location().unwrap().file, owner);
    assert_eq!(
        target.source_location().unwrap().range.start,
        owner_text.find("counter").unwrap()
    );
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .definition_at(text.rfind("count }").unwrap()),
        Some(&target)
    );
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .type_at(text.rfind("count }").unwrap()),
        Some(Ty::builtin(BuiltinType::I32))
    );
    for reference in [
        "exposed as",
        "count; static",
        "count; fn",
        "count +=",
        "count }",
    ] {
        let offset = text.find(reference).unwrap();
        assert_eq!(
            snapshot
                .queries()
                .definition_at(root, offset, &Default::default())
                .unwrap(),
            Some(target.clone()),
            "{reference}"
        );
    }
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .type_at(text.find("count; fn").unwrap()),
        Some(Ty::builtin(BuiltinType::I32))
    );
    let nested = FileQueries::new(file, &Default::default())
        .unwrap()
        .definition_at(text.rfind("nested }").unwrap())
        .unwrap();
    assert_eq!(nested.source_location().unwrap().file, root);
    assert_eq!(
        nested.source_location().unwrap().range.start,
        text.find("nested: i32").unwrap()
    );
    let facts = file.analyze(&Default::default()).unwrap().facts();
    let references: Vec<_> = facts
        .lowered
        .module
        .nodes
        .expressions()
        .filter(|(_, expr)| matches!(&expr.kind, ExprKind::Name { path } if path.names(&facts.lowered.module.nodes).single_name() == Some("count")))
        .filter_map(|(id, _)| match facts.names.expr_resolution(id) {
            Some(ResolvedName::Definition(id)) if facts.imported_statics.get(&id).is_some() => {
                Some(id)
            }
            _ => None,
        })
        .collect();
    assert_eq!(references.len(), 2);
    assert_eq!(references[0], references[1]);
}

#[test]
fn static_initializer_scopes_navigation_and_recovered_method_completion() {
    let text = r#"
struct Packet { val value: i32 }
impl Packet { fn read(self) -> i32 { self.value } }
static val SEED: i32 = 1;
static val RESULT: i32 = {
    val value = SEED;
    val value = value + 1;
    val callback = |argument: i32| value + argument;
    callback(value)
};
static val EDITING: i32 = { val packet = Packet { value: SEED }; packet. };
fn read_local(arg: i32) -> i32 {
    static val seed: i32 = SEED;
    static var total: i32 = seed;
    total += arg;
    total
}
"#;
    let mut sources = SourceDatabase::default();
    let root = insert(&mut sources, "tooling", text);
    let snapshot = SemanticDb::default()
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let file = snapshot.module(root).unwrap();
    let queries = FileQueries::new(file, &Default::default()).unwrap();
    let initializer = text.find("= seed;").unwrap() + 2;
    let bindings = queries.visible_bindings(initializer);
    assert!(!bindings.iter().any(|item| item.declaration.name == "arg"));
    let seed = bindings
        .iter()
        .find(|item| item.declaration.name == "seed")
        .unwrap();
    assert_eq!(seed.ty, Ty::builtin(BuiltinType::I32));
    assert_eq!(queries.definition_at(initializer), Some(&seed.declaration));
    assert!(
        queries
            .visible_bindings(text.find("total +=").unwrap())
            .iter()
            .any(|item| item.declaration.name == "arg")
    );
    let outer = FileQueries::new(file, &Default::default())
        .unwrap()
        .definition_at(text.find("value + 1").unwrap())
        .unwrap();
    assert_eq!(
        outer.source_location().unwrap().range.start,
        text.find("val value = SEED").unwrap() + 4
    );
    let capture_offset = text.find("value + argument").unwrap();
    let inner = FileQueries::new(file, &Default::default())
        .unwrap()
        .definition_at(capture_offset)
        .unwrap();
    assert_ne!(outer.id, inner.id);
    let visible = FileQueries::new(file, &Default::default())
        .unwrap()
        .visible_bindings(capture_offset);
    for name in ["value", "argument"] {
        let binding = visible.iter().find(|b| b.declaration.name == name).unwrap();
        assert_eq!(binding.ty, Ty::builtin(BuiltinType::I32), "{name}");
    }
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .definition_at(text.find("callback(value)").unwrap() + 9),
        Some(inner)
    );
    let candidates = FileQueries::new(file, &Default::default())
        .unwrap()
        .method_completions(text.find("packet. }").unwrap() + 7, &Default::default())
        .unwrap();
    let read = candidates
        .iter()
        .find(|candidate| candidate.label == "read")
        .unwrap();
    let method = snapshot
        .declaration(read.declaration.as_ref().unwrap())
        .unwrap();
    assert_eq!(
        method.source_location().unwrap().range.start,
        text.find("read(self)").unwrap()
    );
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .definition_at(text.find("value: SEED").unwrap())
            .unwrap()
            .source_location()
            .unwrap()
            .range
            .start,
        text.find("value: i32").unwrap()
    );
    // Recoverable navigation facts do not authorize semantic lints when shared
    // parser inputs are invalid, even for the otherwise healthy initializer.
    assert!(!file.declarations_eligible(&Default::default()).unwrap());
    let statics = &file
        .analyze(&Default::default())
        .unwrap()
        .facts()
        .lowered
        .module
        .headers
        .statics;
    assert_eq!(
        file.static_initializer_eligibility(statics[1].id, &Default::default())
            .unwrap(),
        BodyEligibility::Unavailable
    );
    assert_eq!(
        file.static_initializer_eligibility(statics[2].id, &Default::default())
            .unwrap(),
        BodyEligibility::Unavailable
    );
}
