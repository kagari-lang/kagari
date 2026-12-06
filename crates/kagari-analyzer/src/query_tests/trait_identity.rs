use crate::file::FileQueries;
use kagari_base::{cancellation::*, identity::definition::DefinitionId};
use kagari_sema::{
    AnalyzedModule,
    aggregates::implementations::{
        ImplementationSearchContext, ImplementationSearchError, ImplementationSearchLimits,
    },
    db::{ProjectView, SemanticDb},
    declarations::DeclarationId,
    resolver::resolved::ResolvedName,
    typeck::table::CallTarget,
};
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::ty::{NominalTy, Ty};

const SOURCE: &str = "trait Get { fn get(self) -> i32; } struct Point { val n: i32 } impl Get for Point { fn get(self) -> i32 { self.n } } fn read<T: Get>(p: T) -> i32 { p.get() } fn main() -> i32 { read(Point { n: 7 }) }";

fn analyze(db: &mut SemanticDb, sources: &SourceDatabase) -> ProjectView {
    db.snapshot(sources.snapshot(), &Default::default())
        .unwrap()
}

fn targets(facts: &AnalyzedModule) -> (DefinitionId, DefinitionId, Ty) {
    let definition = facts
        .declarations
        .definition(ResolvedName::Trait(
            facts.lowered.module.headers.traits[0].id,
        ))
        .unwrap()
        .clone();
    let method = facts
        .declarations
        .definition(ResolvedName::Function(
            facts.lowered.module.headers.traits[0].methods[0].function,
        ))
        .unwrap()
        .clone();
    let point = Ty::structure(NominalTy {
        associated_types: Default::default(),
        declaration: facts
            .aggregates
            .structures()
            .find(|s| s.declaration.name == "Point")
            .unwrap()
            .id
            .clone(),
        arguments: Vec::new(),
    });
    (definition, method, point)
}

fn interface(id: &DefinitionId) -> NominalTy {
    NominalTy {
        associated_types: Default::default(),
        declaration: id.clone(),
        arguments: Vec::new(),
    }
}

#[test]
fn matching_local_slots_from_other_modules_never_match_trait_contracts() {
    let mut sources = SourceDatabase::default();
    let left = sources
        .set("left.kgr", SOURCE.into(), SourceLayer::Base)
        .unwrap();
    let right = sources
        .set("right.kgr", SOURCE.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = analyze(&mut SemanticDb::default(), &sources);
    let a = snapshot.module(left).unwrap();
    let b = snapshot.module(right).unwrap();
    for file in [a, b] {
        assert!(
            file.analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .is_empty(),
            "{:?}",
            file.analyze(&Default::default()).unwrap().diagnostics()
        );
    }
    let fa = a.analyze(&Default::default()).unwrap().facts();
    let fb = b.analyze(&Default::default()).unwrap().facts();
    assert_eq!(
        fa.lowered.module.headers.traits[0].id,
        fb.lowered.module.headers.traits[0].id
    );
    assert_eq!(
        fa.lowered.module.headers.traits[0].methods[0].function,
        fb.lowered.module.headers.traits[0].methods[0].function
    );
    let (ta, ma, pa) = targets(fa);
    let (tb, mb, pb) = targets(fb);
    assert_ne!(ta, tb);
    assert_ne!(ma, mb);
    let assumptions = Default::default();
    let cancel = Default::default();
    let search = ImplementationSearchContext {
        assumptions: &assumptions,
        limits: ImplementationSearchLimits {
            max_checks: 4096,
            max_depth: 64,
        },
        cancel: &cancel,
    };
    for (facts, own_trait, own_method, point, foreign_trait, foreign_method) in
        [(fa, &ta, &ma, &pa, &tb, &mb), (fb, &tb, &mb, &pb, &ta, &ma)]
    {
        assert_eq!(
            facts
                .aggregates
                .implementation_count_bounded(&interface(own_trait), point, search,),
            Ok(1)
        );
        assert_eq!(
            facts
                .aggregates
                .implementation_count_bounded(&interface(foreign_trait), point, search,),
            Ok(0)
        );
        assert!(
            facts
                .aggregates
                .implementation_method(own_method, &interface(own_trait), point, search,)
                .unwrap()
                .is_some()
        );
        assert!(
            facts
                .aggregates
                .implementation_method(foreign_method, &interface(foreign_trait), point, search,)
                .unwrap()
                .is_none()
        );
        let cancelled = CancellationToken::default();
        cancelled.cancel();
        assert_eq!(
            facts.aggregates.implementation_method(
                foreign_method,
                &interface(foreign_trait),
                point,
                ImplementationSearchContext {
                    cancel: &cancelled,
                    ..search
                },
            ),
            Err(ImplementationSearchError::Cancelled)
        );
        assert_eq!(
            facts.aggregates.implementation_method(
                own_method,
                &interface(own_trait),
                point,
                ImplementationSearchContext {
                    limits: ImplementationSearchLimits {
                        max_checks: 0,
                        max_depth: 64,
                    },
                    ..search
                },
            ),
            Err(ImplementationSearchError::LimitExceeded)
        );
        let table = facts.typed.type_table();
        let read = facts
            .lowered
            .module
            .headers
            .functions
            .iter()
            .find(|f| f.name == "read")
            .unwrap();
        assert_eq!(
            table.constraint(
                facts
                    .lowered
                    .module
                    .headers
                    .generic_parameter(read.generic_params[0])
                    .bounds[0]
                    .ty
            ),
            Some(interface(own_trait))
        );
        let method = facts
            .lowered
            .module
            .nodes
            .expressions()
            .find_map(|(id, _)| match table.call_resolution(id)?.target {
                CallTarget::TraitMethod { method, .. } => Some(method),
                _ => None,
            })
            .unwrap();
        assert_eq!(&method, own_method);
    }
    let offset = SOURCE.find("p.get").unwrap() + 2;
    assert_eq!(
        FileQueries::new(a, &Default::default())
            .unwrap()
            .definition_at(offset)
            .unwrap()
            .id,
        DeclarationId::Definition(ma)
    );
    assert_eq!(
        FileQueries::new(b, &Default::default())
            .unwrap()
            .definition_at(offset)
            .unwrap()
            .id,
        DeclarationId::Definition(mb)
    );
}

#[test]
fn declaration_reordering_preserves_trait_and_method_identities() {
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("reorder.kgr", SOURCE.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let old = analyze(&mut db, &sources);
    let before = old
        .module(file)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .facts();
    let (trait_id, method_id, point) = targets(before);
    let assumptions = Default::default();
    let cancel = Default::default();
    let search = ImplementationSearchContext {
        assumptions: &assumptions,
        limits: ImplementationSearchLimits {
            max_checks: 4096,
            max_depth: 64,
        },
        cancel: &cancel,
    };
    let previous_impl = before
        .aggregates
        .implementation_method(&method_id, &interface(&trait_id), &point, search)
        .unwrap()
        .unwrap();
    let edited = format!("trait Earlier {{ fn other(self); }} fn earlier() {{}} {SOURCE}");
    sources
        .set("reorder.kgr", edited.clone(), SourceLayer::Overlay)
        .unwrap();
    let new = analyze(&mut db, &sources);
    let after = new.module(file).unwrap();
    assert!(
        after
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        after.analyze(&Default::default()).unwrap().diagnostics()
    );
    let facts = after.analyze(&Default::default()).unwrap().facts();

    let table = &facts.typed.type_table();
    assert_eq!(
        facts
            .aggregates
            .implementation_count_bounded(&interface(&trait_id), &point, search,),
        Ok(1)
    );
    let next_impl = facts
        .aggregates
        .implementation_method(&method_id, &interface(&trait_id), &point, search)
        .unwrap()
        .unwrap();
    assert_eq!(previous_impl, next_impl);
    let local = |facts: &AnalyzedModule| {
        let handle = facts.declarations.definition_target(&previous_impl.0);
        assert!(matches!(handle, Some(ResolvedName::Function(_))));
        handle
    };
    assert_ne!(local(before), local(facts));
    let read = facts
        .lowered
        .module
        .headers
        .functions
        .iter()
        .find(|f| f.name == "read")
        .unwrap();
    assert_eq!(
        table.constraint(
            facts
                .lowered
                .module
                .headers
                .generic_parameter(read.generic_params[0])
                .bounds[0]
                .ty
        ),
        Some(interface(&trait_id))
    );
    assert_eq!(
        FileQueries::new(after, &Default::default())
            .unwrap()
            .definition_at(edited.find("p.get").unwrap() + 2)
            .unwrap()
            .id,
        DeclarationId::Definition(method_id.clone())
    );
    assert_eq!(
        FileQueries::new(old.module(file).unwrap(), &Default::default())
            .unwrap()
            .definition_at(SOURCE.find("p.get").unwrap() + 2)
            .unwrap()
            .id,
        DeclarationId::Definition(method_id)
    );
    assert_eq!(
        before.aggregates.implementation_method(
            &targets(before).1,
            &interface(&trait_id),
            &point,
            search,
        ),
        Ok(Some(previous_impl))
    );
}
