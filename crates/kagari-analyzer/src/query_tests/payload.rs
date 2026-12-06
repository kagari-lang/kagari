use crate::file::FileQueries;
use kagari_base::span::Span;
use kagari_hir::hir::ids::HirOwner;
use kagari_sema::db::ProjectView;
use kagari_sema::db::SemanticDb;
use kagari_sema::declarations::DeclarationId;
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

fn analyze(db: &mut SemanticDb, sources: &SourceDatabase) -> ProjectView {
    db.snapshot(sources.snapshot(), &Default::default())
        .unwrap()
}

#[test]
fn payload_errors_preserve_later_types_and_neighbor_queries() {
    let text = "struct Point { val x: i32 } enum Event { Empty, Data(Missing, (Missing, Point), i32), Hole(, Point) } fn bad() { unknown } fn good(p: Point) -> i32 { p.x }";
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("payload.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let signatures = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let signature = signatures.module(file).unwrap();
    assert!(
        signature
            .signature_diagnostics(&Default::default())
            .unwrap()
            .iter()
            .any(|d| d.kind.code() == "KG_TYPE_UNKNOWN_ANNOTATION")
    );
    assert!(
        !signature
            .signature_diagnostics(&Default::default())
            .unwrap()
            .iter()
            .any(|d| {
                d.span
                    .is_some_and(|span| span.start == text.find("unknown").unwrap())
            })
    );
    let point_offset = text.find("Point)").unwrap();
    assert!(matches!(
        (FileQueries::new(signature, &Default::default())
            .unwrap()
            .type_at(point_offset))
        .as_ref()
        .map(|ty| ty.kind()),
        Some(TyKind::Struct(_))
    ));
    assert_eq!(
        FileQueries::new(signature, &Default::default())
            .unwrap()
            .type_at(text.find("Missing").unwrap()),
        Some(Ty::error())
    );
    assert_eq!(
        FileQueries::new(signature, &Default::default())
            .unwrap()
            .type_at(text.find("i32), Hole").unwrap()),
        Some(Ty::builtin(BuiltinType::I32))
    );
    let snapshot = analyze(&mut db, &sources);
    let analysis = snapshot.module(file).unwrap();
    let facts = analysis.analyze(&Default::default()).unwrap().facts();
    let variants = &facts.lowered.module.headers.enums[0].variants;
    assert_eq!(
        variants.iter().map(|v| v.payload.len()).collect::<Vec<_>>(),
        [0, 3, 2]
    );
    for ty in variants.iter().flat_map(|v| &v.payload) {
        assert_eq!(ty.owner(), HirOwner::Declaration);
        assert!(facts.typed.type_table().type_ref(*ty).is_some());
    }
    let missing = text.find(", Point) }").unwrap();
    assert_eq!(
        facts.lowered.module.type_ref_span(variants[2].payload[0]),
        Span::new(missing, missing)
    );
    let DeclarationId::Definition(id) = &facts.declarations.variant(variants[2].id).unwrap().id
    else {
        panic!("variant identity")
    };
    let hole = facts.aggregates.variant(id).unwrap();
    assert_eq!(hole.payload[0], Ty::error());
    assert!(matches!((hole.payload[1]).kind(), TyKind::Struct(_)));
    assert_eq!(
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .definition_at(point_offset)
            .unwrap()
            .name,
        "Point"
    );
    assert_eq!(
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .type_at(text.rfind("p.x").unwrap() + 2),
        Some(Ty::builtin(BuiltinType::I32))
    );
    assert!(
        analysis
            .analyze(&Default::default())
            .unwrap()
            .clone()
            .into_codegen()
            .is_err()
    );
}
