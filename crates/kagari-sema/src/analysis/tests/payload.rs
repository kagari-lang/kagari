use crate::aggregates::{AggregateCatalog, EnumSignature, VariantSignature};
use crate::db::ProjectView;
use crate::db::SemanticDb;
use crate::tests::with_standard_sources;
use kagari_base::identity::ModuleIdentity;
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::{language::binding, scalar::BuiltinType, ty::Ty};
use std::collections::BTreeMap;

fn analyze(db: &mut SemanticDb, sources: &SourceDatabase) -> ProjectView {
    db.snapshot(
        with_standard_sources(sources.snapshot()),
        &Default::default(),
    )
    .unwrap()
}

#[test]
fn body_edits_rebase_payload_references_and_match_fresh_facts() {
    let text = "fn first() -> i32 { 1 } enum Event { Data(i32, [String]) } fn keep() -> i32 { 7 }";
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("edit.kgr", text.into(), SourceLayer::Base)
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
    let old_ty = old_facts.lowered.module.headers.enums[0].variants[0].payload[0];
    sources
        .set(
            "edit.kgr",
            text.replace("{ 1 }", "{ val x: i32 = 2; x }"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let new = analyze(&mut db, &sources);
    let new_file = new.module(file).unwrap();
    let authoring_new_facts = new_file.analyze(&Default::default()).unwrap().clone();
    let new_facts = authoring_new_facts.facts();
    assert!(new_facts.typed.type_table.type_ref(old_ty).is_none());
    let original_enum = old_facts
        .aggregates
        .enumerations()
        .find(|item| {
            item.declaration
                .source_location()
                .is_some_and(|site| site.file == file)
        })
        .unwrap();
    let current_enum = new_facts.aggregates.enumeration(&original_enum.id).unwrap();
    let original_variant = &original_enum.variants[0];
    let current_variant = &current_enum.variants[0];
    assert_eq!(original_variant.id, current_variant.id);
    assert_eq!(original_variant.payload, current_variant.payload);
    assert_eq!(
        old_facts.typed.type_table.type_ref(old_ty).unwrap().ty,
        Ty::builtin(BuiltinType::I32)
    );

    // Independent adoption/lowering must agree semantically without sharing native
    // graph provenance. Compare canonical IDs without equating source addresses or HIR maps.
    let mut independent_db = SemanticDb::default();
    let independent = analyze(&mut independent_db, &sources);
    let independent_file = independent.module(file).unwrap();
    let authoring_independent = independent_file
        .analyze(&Default::default())
        .unwrap()
        .clone();
    let independent_facts = authoring_independent.facts();
    assert_ne!(
        new_facts.lowered.module.nodes.arena(),
        independent_facts.lowered.module.nodes.arena()
    );
    new_facts.typed.type_table.assert_same_source_facts(
        &independent_facts.typed.type_table,
        new_facts.lowered.module.nodes.arena(),
        independent_facts.lowered.module.nodes.arena(),
    );
    let independent_aggregates = &independent_facts.aggregates;
    // Compare enum contracts without navigation sites, and complete independent impls.
    let enum_contracts = |catalog: &AggregateCatalog| {
        catalog
            .enumerations()
            .map(|enumeration| {
                let EnumSignature {
                    id,
                    generic_params,
                    bounds,
                    declaration: _,
                    variants,
                } = enumeration;
                let variants = variants
                    .iter()
                    .map(|variant| {
                        let VariantSignature {
                            reports_failure,
                            shape,
                            id,
                            owner,
                            slot,
                            name,
                            payload,
                            declaration: _,
                        } = variant;
                        (
                            id.clone(),
                            owner.clone(),
                            *slot,
                            name.clone(),
                            payload.clone(),
                            *reports_failure,
                            shape.clone(),
                        )
                    })
                    .collect::<Vec<_>>();
                (
                    id.clone(),
                    (generic_params.clone(), bounds.clone(), variants),
                )
            })
            .collect::<BTreeMap<_, _>>()
    };
    assert_eq!(
        enum_contracts(&new_facts.aggregates),
        enum_contracts(independent_aggregates)
    );
    assert_eq!(
        new_facts.aggregates.implementations().collect::<Vec<_>>(),
        independent_aggregates.implementations().collect::<Vec<_>>()
    );
}

#[test]
fn imported_payload_changes_invalidate_consumers_and_keep_nominal_owners() {
    let mut sources = SourceDatabase::default();
    let mut insert = |name: &str, text: &str| {
        let path = format!("mem://{name}");
        sources
            .bind_module(&path, ModuleIdentity::new("pkg", [name]).unwrap())
            .unwrap();
        sources.set(&path, text.into(), SourceLayer::Base).unwrap()
    };
    let left = insert(
        "left",
        "pub struct Point { val x: i32 } pub enum Event { Data(Point, i32) }",
    );
    let right = insert(
        "right",
        "pub struct Point { val x: i32 } pub enum Event { Data(Point, i32) }",
    );
    let root = insert(
        "root",
        "use pkg::left; use pkg::right; enum Both { Left(left::Event), Right(right::Event) } fn keep() -> i32 { 7 }",
    );
    let unrelated = insert("unrelated", "pub enum Hidden { A }");
    sources
        .bind_module(
            "mem://unrelated",
            ModuleIdentity::new("independent", ["unrelated"]).unwrap(),
        )
        .unwrap();
    let mut db = SemanticDb::default();
    let old = analyze(&mut db, &sources);
    let old_root = old.module(root).unwrap();
    assert!(
        old_root
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        old_root.analyze(&Default::default()).unwrap().diagnostics()
    );
    let authoring_catalog = old_root.analyze(&Default::default()).unwrap().clone();
    let catalog = &authoring_catalog.facts().aggregates;
    assert_eq!(
        catalog
            .enumerations()
            .filter(|item| item.id.module().package().as_str() == "pkg")
            .count(),
        3
    );
    for name in [binding::option_declaration(), binding::result_declaration()] {
        assert!(catalog.enumeration(&name).is_some(), "{name:?}");
    }
    let authoring_a = old
        .module(left)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .clone();
    let a = authoring_a
        .facts()
        .aggregates
        .enumerations()
        .find(|item| *item.id.module() == ModuleIdentity::new("pkg", ["left"]).unwrap())
        .unwrap();
    let authoring_b = old
        .module(right)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .clone();
    let b = authoring_b
        .facts()
        .aggregates
        .enumerations()
        .find(|item| *item.id.module() == ModuleIdentity::new("pkg", ["right"]).unwrap())
        .unwrap();
    assert_ne!(a.variants[0].payload[0], b.variants[0].payload[0]);
    assert_eq!(
        catalog.enumeration(&a.id).unwrap().variants[0].payload,
        a.variants[0].payload
    );
    assert_eq!(
        catalog.enumeration(&b.id).unwrap().variants[0].payload,
        b.variants[0].payload
    );
    let authoring_hidden = old
        .module(unrelated)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .clone();
    let hidden = authoring_hidden
        .facts()
        .aggregates
        .enumerations()
        .find(|item| {
            *item.id.module() == ModuleIdentity::new("independent", ["unrelated"]).unwrap()
        })
        .unwrap();
    assert!(catalog.enumeration(&hidden.id).is_none());
    sources
        .set(
            "mem://left",
            "pub struct Point { val x: i32 } pub enum Event { Data(Point, String) }".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let new = analyze(&mut db, &sources);
    let new_root = new.module(root).unwrap();
    let authoring_new = new_root.analyze(&Default::default()).unwrap().clone();
    let new_catalog = &authoring_new.facts().aggregates;
    assert_eq!(
        catalog.enumeration(&a.id).unwrap().variants[0].payload[1],
        Ty::builtin(BuiltinType::I32)
    );
    assert_eq!(
        new_catalog.enumeration(&a.id).unwrap().variants[0].payload,
        [
            a.variants[0].payload[0].clone(),
            Ty::builtin(BuiltinType::String)
        ]
    );
    assert_eq!(
        new_catalog.enumeration(&b.id).unwrap().variants[0].payload,
        b.variants[0].payload
    );
}
