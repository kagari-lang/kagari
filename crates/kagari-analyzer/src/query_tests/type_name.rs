use crate::AnalyzerQueries;
use crate::file::FileQueries;
use kagari_base::span::Span;
use kagari_hir::imports::scope::NameResolution;
use kagari_sema::db::SemanticDb;
use kagari_sema::{
    aggregates::implementations::{ImplementationSearchContext, ImplementationSearchLimits},
    declarations::DeclarationId,
    resolver::resolved::ResolvedName,
};
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::{
    names::NameNamespace,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

#[test]
fn duplicate_declarations_have_no_winner_in_any_semantic_consumer() {
    let declarations = [
        "struct Clash {}",
        "enum Clash { Ready }",
        "trait Clash {}",
        "fn Clash() -> i32 { 1 }",
        "const Clash: i32 = 2;",
        "mod Clash;",
    ];
    for first in declarations {
        let namespace = if first.starts_with("fn ") || first.starts_with("const ") {
            NameNamespace::Value
        } else {
            NameNamespace::Type
        };
        for second in declarations {
            let second_namespace = if second.starts_with("fn ") || second.starts_with("const ") {
                NameNamespace::Value
            } else {
                NameNamespace::Type
            };
            if namespace != second_namespace {
                continue;
            }
            let text = format!(
                "{first} {second} struct Valid {{}} fn bad(x: Clash) -> Clash {{ Clash::Ready }} fn make() {{ val x = Clash {{}}; }} fn call() {{ Clash(); }} fn read() {{ Clash; }} fn bound<T>(x: T) -> T where T: Clash {{ x }} impl Clash for Valid {{}} fn good(x: i32) -> i32 {{ x }}"
            );
            let mut sources = SourceDatabase::default();
            let file = sources
                .set("collision.kgr", text.clone(), SourceLayer::Base)
                .unwrap();
            let mut db = SemanticDb::default();
            let headers = db
                .snapshot(sources.snapshot(), &Default::default())
                .unwrap();
            let header = headers.module(file).unwrap();
            assert_eq!(
                header.names().items.lookup("Clash", namespace),
                Some(NameResolution::Ambiguous)
            );
            let duplicates = header
                .signature_diagnostics(&Default::default())
                .unwrap()
                .iter()
                .filter(|d| d.kind.code() == "E0108")
                .collect::<Vec<_>>();
            assert_eq!(duplicates.len(), 1, "{text}");
            let mut names = text
                .match_indices("Clash")
                .map(|(start, name)| Span::new(start, start + name.len()));
            assert_eq!(duplicates[0].related(), names.next());
            assert_eq!(duplicates[0].span, names.next());
            let retained = header
                .declarations()
                .iter()
                .filter(|d| d.name == "Clash")
                .collect::<Vec<_>>();
            assert_eq!(retained.len(), 2);
            assert_ne!(retained[0].id, retained[1].id);

            let snapshot = db
                .snapshot(sources.snapshot(), &Default::default())
                .unwrap();
            let analysis = snapshot.module(file).unwrap();
            let annotation = text.find("x: Clash").unwrap() + 3;
            assert_eq!(
                FileQueries::new(analysis, &Default::default())
                    .unwrap()
                    .type_at(annotation),
                Some(Ty::error())
            );
            assert!(
                FileQueries::new(analysis, &Default::default())
                    .unwrap()
                    .definition_at(annotation)
                    .is_none()
            );
            assert!(
                FileQueries::new(analysis, &Default::default())
                    .unwrap()
                    .definition_at(text.find("{ Clash();").unwrap() + 2)
                    .is_none()
            );
            assert!(
                FileQueries::new(analysis, &Default::default())
                    .unwrap()
                    .definition_at(text.find("{ Clash;").unwrap() + 2)
                    .is_none()
            );
            assert!(
                FileQueries::new(analysis, &Default::default())
                    .unwrap()
                    .definition_at(text.find("Clash::Ready").unwrap())
                    .is_none()
            );
            assert!(
                FileQueries::new(analysis, &Default::default())
                    .unwrap()
                    .definition_at(text.find("T: Clash").unwrap() + 3)
                    .is_none()
            );
            let diagnostics = analysis.analyze(&Default::default()).unwrap().diagnostics();
            let facts = analysis.analyze(&Default::default()).unwrap().facts();
            let valid = facts
                .aggregates
                .structures()
                .find(|item| item.declaration.name == "Valid")
                .unwrap();
            for item in &facts.lowered.module.headers.traits {
                assert_eq!(
                    facts
                        .aggregates
                        .implementation_count_bounded(
                            &NominalTy {
                                associated_types: Default::default(),
                                declaration: facts
                                    .declarations
                                    .definition(ResolvedName::Trait(item.id))
                                    .unwrap()
                                    .clone(),
                                arguments: Vec::new(),
                            },
                            &Ty::structure(NominalTy {
                                associated_types: Default::default(),
                                declaration: valid.id.clone(),
                                arguments: Vec::new()
                            }),
                            ImplementationSearchContext {
                                assumptions: &Default::default(),
                                limits: ImplementationSearchLimits {
                                    max_checks: 4096,
                                    max_depth: 64,
                                },
                                cancel: &Default::default(),
                            },
                        )
                        .unwrap(),
                    0
                );
            }
            assert!(
                diagnostics.iter().any(|d| d.kind.code() == "E0222"),
                "{diagnostics:?}"
            );
            assert!(
                diagnostics.iter().any(|d| d.kind.code() == "E0114"),
                "{diagnostics:?}"
            );
            let good_use = text.rfind(" x }").unwrap() + 1;
            assert_eq!(
                FileQueries::new(analysis, &Default::default())
                    .unwrap()
                    .type_at(good_use),
                Some(Ty::builtin(BuiltinType::I32))
            );
            assert!(
                FileQueries::new(analysis, &Default::default())
                    .unwrap()
                    .definition_at(good_use)
                    .is_some()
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
    }
}

#[test]
fn introducing_and_removing_a_type_collision_updates_selected_body_types() {
    let text = "enum Event { Ready } fn keep() -> Event { Event::Ready }";
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("edit.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let old = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let analysis = old.module(file).unwrap();
    let DeclarationId::Definition(owner) = &analysis
        .analyze(&Default::default())
        .unwrap()
        .facts()
        .declarations
        .iter()
        .find(|d| d.name == "keep")
        .unwrap()
        .id
    else {
        panic!("function definition");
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
    assert!(original.diagnostics().is_empty());
    let constructor = text.find("Event::Ready").unwrap();
    let original_ty = original_project
        .queries()
        .body_type_at(&original, constructor)
        .expect("original enum constructor");
    sources
        .set(
            "edit.kgr",
            format!("{text} struct Event {{}}"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let broken_project = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let broken = broken_project
        .module_by_identity((owner).module())
        .expect("selected module")
        .body(owner, &Default::default())
        .unwrap()
        .unwrap();
    let annotation = text.find("-> Event").unwrap() + 3;
    let queries = broken_project.queries();
    assert_eq!(
        queries
            .signature_type_at(
                broken_project.module(file).unwrap(),
                annotation,
                &Default::default(),
            )
            .unwrap(),
        Some(Ty::error())
    );
    assert_eq!(queries.body_type_at(&broken, annotation), None);
    assert_eq!(
        queries.body_type_at(&broken, constructor),
        Some(Ty::error())
    );
    assert!(
        db.snapshot(sources.snapshot(), &Default::default())
            .unwrap()
            .module(file)
            .unwrap()
            .signature_diagnostics(&Default::default())
            .unwrap()
            .iter()
            .any(|d| d.kind.code() == "E0108")
    );
    sources
        .set("edit.kgr", text.into(), SourceLayer::Overlay)
        .unwrap();
    let repaired_project = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let repaired = repaired_project
        .module_by_identity((owner).module())
        .expect("selected module")
        .body(owner, &Default::default())
        .unwrap()
        .unwrap();
    assert!(
        repaired.diagnostics().is_empty(),
        "{:?}",
        repaired.diagnostics()
    );
    assert_eq!(
        repaired_project
            .queries()
            .body_type_at(&repaired, constructor),
        Some(original_ty)
    );
    assert!(
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .definition_at(text.find("Event::Ready").unwrap() + "Event::".len())
            .is_some()
    );
    assert!(
        analysis
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
}
