use crate::db::ProjectView;
use crate::db::SemanticDb;
use crate::{declarations::DeclarationId, typeck::table::CallTarget};
use kagari_base::{
    identity::{DefinitionKind, ModuleIdentity},
    span::Span,
};
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{
    language::Protocol,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::slice;

fn analyze(db: &mut SemanticDb, sources: &SourceDatabase) -> ProjectView {
    db.snapshot(
        crate::tests::with_foundation_sources(sources.snapshot()),
        &Default::default(),
    )
    .unwrap()
}

#[test]
fn generic_binders_and_explicit_traits_use_ordinary_constraint_names() {
    for name in ["SignedNumber", "OrderedNumber"] {
        let mut sources = SourceDatabase::default();
        let file = sources
            .set(
                "unknown.kgr",
                format!("fn take<T: {name}>(value: T) {{}}"),
                SourceLayer::Base,
            )
            .unwrap();
        let snapshot = analyze(&mut SemanticDb::default(), &sources);
        let result = snapshot
            .module(file)
            .unwrap()
            .analyze(&Default::default())
            .unwrap();
        assert!(result.diagnostics().iter().any(|diagnostic| matches!(
            &diagnostic.kind,
            DiagnosticKind::UnknownTrait { trait_name } if trait_name == name
        )));
        assert!(result.clone().into_codegen().is_err());
    }
    for text in [
        "trait View {} struct Point {} impl<View> View for Point {}",
        "trait View {} fn bad<View, T: View>(x: T) {}",
        "fn bad<Eq, T: Eq>(x: T) {}",
        "fn bad<OrderedNumber, T: OrderedNumber>(x: T) {}",
        "fn bad<SignedNumber, T: SignedNumber>(x: T) {}",
        "use core::cmp::Eq; struct Point {} impl Eq for Point {}",
        "trait View {} struct Point {} impl View<> for Point {}",
        "trait View<T> {} struct Point {} impl View for Point {}",
    ] {
        let mut sources = SourceDatabase::default();
        let file = sources
            .set("bad.kgr", text.into(), SourceLayer::Base)
            .unwrap();
        let snapshot = analyze(&mut SemanticDb::default(), &sources);
        let analysis = snapshot.module(file).unwrap();
        assert!(
            analysis
                .analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .iter()
                .any(|d| matches!(
                    d.kind.code(),
                    "KG_TYPE_INVALID_TRAIT_REFERENCE" | "KG_TYPE_INVALID_TRAIT_IMPL"
                )),
            "{text}: {:?}",
            analysis.analyze(&Default::default()).unwrap().diagnostics()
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
    let mut sources = SourceDatabase::default();
    let text = "trait Eq {} trait SignedNumber {} trait OrderedNumber {} struct Point {} impl Eq for Point {} impl SignedNumber for Point {} impl OrderedNumber for Point {} fn pass<T: Eq>(x: T) -> T { x } fn signed<T: SignedNumber>(x: T) -> T { x } fn ordered<T: OrderedNumber>(x: T) -> T { x } fn identity<Eq>(value: Eq) -> Eq { value }";
    let file = sources
        .set("valid.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = analyze(&mut SemanticDb::default(), &sources);
    let facts = snapshot
        .module(file)
        .unwrap()
        .analyze(&Default::default())
        .unwrap();
    assert!(facts.diagnostics().is_empty(), "{:?}", facts.diagnostics());
    let function = facts
        .facts()
        .lowered
        .module
        .headers
        .functions
        .iter()
        .find(|f| f.name == "pass")
        .unwrap();
    assert!(
        facts
            .facts()
            .typed
            .type_table
            .constraint(
                facts
                    .facts()
                    .lowered
                    .module
                    .headers
                    .generic_parameter(function.generic_params[0])
                    .bounds[0]
                    .ty
            )
            .is_some()
    );
}

#[test]
fn imported_supertraits_resolve_authored_associated_members_from_source_facts() {
    let mut sources = SourceDatabase::default();
    sources
        .bind_module("library", ModuleIdentity::new("pkg", ["library"]).unwrap())
        .unwrap();
    sources
        .set(
            "library",
            "use core::iter::Iterator as Base; pub trait Stream: Base {}".into(),
            SourceLayer::Base,
        )
        .unwrap();
    let text = "use pkg::library::Stream; fn identity<S: Stream>(source: S, item: S::Item) -> S::Item { item }";
    sources
        .bind_module("root", ModuleIdentity::new("pkg", ["consumer"]).unwrap())
        .unwrap();
    let root = sources.set("root", text.into(), SourceLayer::Base).unwrap();
    let snapshot = analyze(&mut SemanticDb::default(), &sources);
    let file = snapshot.module(root).unwrap();
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        file.analyze(&Default::default()).unwrap().diagnostics()
    );
    let signature = file
        .signatures(&Default::default())
        .unwrap()
        .functions()
        .iter()
        .find(|function| function.name == "identity")
        .unwrap();
    let TyKind::Projection {
        interface,
        member,
        arguments,
        ..
    } = signature.return_type.kind()
    else {
        panic!("inherited associated type must retain its declaring interface");
    };
    assert_eq!(
        Some(interface.declaration.clone()),
        Some(Protocol::Iterator.definition())
    );
    assert_eq!(
        Some(member.clone()),
        file.declarations()
            .member(
                &interface.declaration,
                DefinitionKind::AssociatedType,
                "Item",
                0
            )
            .cloned()
    );
    assert!(arguments.is_empty());
    assert_eq!(signature.params[1].ty, signature.return_type);
    let declaration = snapshot
        .declaration(&DeclarationId::Definition(member.clone()))
        .unwrap();
    let authored = snapshot
        .physical_sources()
        .module(&Protocol::Iterator.module())
        .unwrap();
    let start = authored.text().find("type Item;").unwrap() + "type ".len();
    let site = authored
        .span(Span::new(start, start + "Item".len()))
        .unwrap();
    assert_eq!(declaration.source_location(), Some(site));
}

#[test]
fn imported_applied_trait_methods_validate_and_resolve_bound_calls() {
    let mut sources = SourceDatabase::default();
    let mut root = None;
    let valid_root = "use pkg::api::Echo; struct Holder { val number: i32 } impl Echo<i32> for Holder { fn get(self) -> i32 { self.number } } fn read<U: Echo<i32>>(x: U) -> i32 { x.get() } fn accepts(value: Echo<i32>) {} fn main() -> i32 { read(Holder { number: 7 }) }";
    for (name, text) in [
        ("api", "pub trait Echo<T> { fn get(self) -> T; }"),
        ("root", valid_root),
    ] {
        sources
            .bind_module(name, ModuleIdentity::new("pkg", [name]).unwrap())
            .unwrap();
        let file = sources.set(name, text.into(), SourceLayer::Base).unwrap();
        if name == "root" {
            root = Some(file);
        }
    }
    let mut db = SemanticDb::default();
    let snapshot = analyze(&mut db, &sources);
    let root = root.unwrap();
    let analysis = snapshot.module(root).unwrap();
    assert!(
        analysis
            .analyze(&Default::default())
            .unwrap()
            .clone()
            .into_codegen()
            .is_ok()
    );

    let invalid = "use pkg::api::Echo; struct Holder { val number: i32 } impl Echo<i32> for Holder { fn get(self) -> bool { true } } fn main() {}";
    sources
        .set("root", invalid.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = analyze(&mut db, &sources);
    let analysis = snapshot.module(root).unwrap();
    assert!(
        analysis
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .any(|diagnostic| matches!(
                &diagnostic.kind,
                DiagnosticKind::TraitMethodMismatch { method_name, .. }
                    if method_name == "get"
            ))
    );
    assert!(
        analysis
            .analyze(&Default::default())
            .unwrap()
            .clone()
            .into_codegen()
            .is_err()
    );

    let missing = "use pkg::api::Echo; struct Holder { val number: i32 } impl Echo<i32> for Holder {} fn main() {}";
    sources
        .set("root", missing.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = analyze(&mut db, &sources);
    let analysis = snapshot.module(root).unwrap();
    assert!(
        analysis
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .any(|diagnostic| matches!(
                &diagnostic.kind,
                DiagnosticKind::TraitMethodMismatch { method_name, reason, .. }
                    if method_name == "get" && reason == "missing impl method"
            ))
    );

    sources
        .set("root", valid_root.into(), SourceLayer::Base)
        .unwrap();
    assert!(
        analyze(&mut db, &sources)
            .module(root)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    sources
        .set(
            "api",
            "pub trait Echo<T> { fn get(self) -> bool; }".into(),
            SourceLayer::Base,
        )
        .unwrap();
    let snapshot = analyze(&mut db, &sources);
    let analysis = snapshot.module(root).unwrap();
    assert!(
        analysis
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .any(|diagnostic| matches!(
                &diagnostic.kind,
                DiagnosticKind::TraitMethodMismatch { method_name, .. }
                    if method_name == "get"
            ))
    );
}

#[test]
fn imported_trait_parameter_bounds_reject_invalid_implementations() {
    let mut sources = SourceDatabase::default();
    let mut root = None;
    for (name, text) in [
        (
            "api",
            "use core::cmp::Eq; use core::hash::Hash; pub trait Echo<T: Eq + Hash> { fn get(self) -> i32; }",
        ),
        (
            "root",
            "use pkg::api::Echo; struct Holder {} impl Echo<f32> for Holder { fn get(self) -> i32 { 1 } } fn main() {}",
        ),
    ] {
        sources
            .bind_module(name, ModuleIdentity::new("pkg", [name]).unwrap())
            .unwrap();
        let file = sources.set(name, text.into(), SourceLayer::Base).unwrap();
        if name == "root" {
            root = Some(file);
        }
    }
    let mut db = SemanticDb::default();
    let snapshot = analyze(&mut db, &sources);
    let analysis = snapshot.module(root.unwrap()).unwrap();
    assert!(
        analysis
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .any(|diagnostic| { diagnostic.kind.code() == "KG_TYPE_GENERIC_BOUND_NOT_SATISFIED" })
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

#[test]
fn imported_generic_method_requires_a_static_bound() {
    let mut sources = SourceDatabase::default();
    let mut root = None;
    for (name, text) in [
        (
            "api",
            include_str!("../../../tests/fixtures/analysis/external/method_generic_api.kgr"),
        ),
        (
            "root",
            include_str!("../../../tests/fixtures/analysis/external/method_generic_client.kgr"),
        ),
    ] {
        sources
            .bind_module(name, ModuleIdentity::new("pkg", [name]).unwrap())
            .unwrap();
        let file = sources.set(name, text.into(), SourceLayer::Base).unwrap();
        if name == "root" {
            root = Some(file);
        }
    }
    let mut db = SemanticDb::default();
    let snapshot = analyze(&mut db, &sources);
    let analysis = snapshot
        .module(root.unwrap())
        .unwrap()
        .analyze(&Default::default())
        .unwrap();
    let [diagnostic] = analysis.diagnostics() else {
        panic!("expected one diagnostic: {:?}", analysis.diagnostics());
    };
    assert!(matches!(
        &diagnostic.kind,
        DiagnosticKind::InvalidInterfaceType { trait_name, reason }
            if trait_name == "Mapper<i32>"
                && reason.starts_with("method `Mapper.map` has method-local type parameters")
    ));
    assert!(analysis.clone().into_codegen().is_err());

    let facts = analysis.facts();
    let api = ModuleIdentity::new("pkg", ["api"]).unwrap();
    let i32 = Ty::builtin(BuiltinType::I32);
    let applications = facts
        .lowered
        .module
        .nodes
        .expressions()
        .filter_map(|(id, _)| facts.typed.type_table.call_resolution(id))
        .filter_map(|call| match &call.target {
            CallTarget::TraitMethod { method, interface } if method.module() == &api => {
                assert_eq!(interface.arguments.as_slice(), slice::from_ref(&i32));
                assert_eq!(call.signature.as_ref().unwrap().return_type, i32);
                Some(call.type_arguments)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(applications.len(), 2);
    assert!(applications.contains(&vec![i32]));
    assert!(applications.contains(&vec![Ty::builtin(BuiltinType::String)]));
}

#[test]
fn impl_trait_references_belong_to_their_own_lowering() {
    let text = "trait View {} struct Point {} impl View for Point { fn value(self) -> i32 { 1 } }";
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
    let old_ref = old_facts.lowered.module.headers.impls[0]
        .trait_ref
        .as_ref()
        .unwrap()
        .ty;
    let edited = text.replace("{ 1 }", "{ val x = 2; x }");
    sources
        .set("cache.kgr", edited.clone(), SourceLayer::Overlay)
        .unwrap();
    let new = analyze(&mut db, &sources);
    let new_file = new.module(file).unwrap();
    let authoring_facts = new_file.analyze(&Default::default()).unwrap().clone();
    let facts = authoring_facts.facts();
    assert!(facts.typed.type_table.type_ref(old_ref).is_none());
    let fresh = analyze(&mut SemanticDb::default(), &sources);
    let authoring_fresh = fresh
        .module(file)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .clone();
    let fresh = authoring_fresh.facts();
    facts.typed.type_table.assert_same_source_facts(
        &fresh.typed.type_table,
        facts.lowered.module.nodes.arena(),
        fresh.lowered.module.nodes.arena(),
    );
    sources
        .set(
            "cache.kgr",
            edited.replace("impl View for", "impl View<i32> for"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let invalid = analyze(&mut db, &sources);
    assert!(
        invalid
            .module(file)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .clone()
            .into_codegen()
            .is_err()
    );
    assert!(matches!(
        (old_facts.typed.type_table.type_ref(old_ref).unwrap().ty).kind(),
        TyKind::Trait(_)
    ));
}

#[test]
fn imported_interface_eligibility_checks_method_bounds() {
    for (argument, accepted) in [("Self", false), ("i32", true)] {
        let mut sources = SourceDatabase::default();
        let mut root = None;
        for (name, text) in [
            (
                "api",
                format!(
                    "pub trait Related<T> {{}} pub trait View {{ type Item; fn read(self) where Self::Item: Related<{argument}>; }}"
                ),
            ),
            (
                "root",
                "use pkg::api::View; fn accept(value: View<Item = i32>) {}".into(),
            ),
        ] {
            sources
                .bind_module(name, ModuleIdentity::new("pkg", [name]).unwrap())
                .unwrap();
            let file = sources.set(name, text, SourceLayer::Base).unwrap();
            if name == "root" {
                root = Some(file);
            }
        }
        let mut db = SemanticDb::default();
        let snapshot = analyze(&mut db, &sources);
        let analysis = snapshot
            .module(root.unwrap())
            .unwrap()
            .analyze(&Default::default())
            .unwrap();
        if accepted {
            assert!(
                analysis.diagnostics().is_empty(),
                "{:?}",
                analysis.diagnostics()
            );
        } else {
            assert!(analysis.diagnostics().iter().any(|diagnostic| matches!(
                &diagnostic.kind,
                DiagnosticKind::InvalidInterfaceType { reason, .. }
                    if reason == "method `View.read` has a call constraint depending on erased Self"
            )), "{:?}", analysis.diagnostics());
        }
        assert_eq!(analysis.clone().into_codegen().is_ok(), accepted);
    }
}

#[test]
fn callable_facts_match_fresh_checking_after_a_neighbor_edit() {
    let text = r#"
use core::ops::Fn;
struct Add {val value:i32}
impl Fn<(i32,)> for Add {type Output=i32; fn call(self,args:(i32,))->i32 {self.value+args[0]}}
fn apply<F: Fn(i32)->i32>(f:F)->i32 {f(1)}
fn callback()->fn(i32)->i32 {Add{value:41}}
fn untouched()->i32 {1}
"#;
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("callables.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let old = analyze(&mut db, &sources);
    assert!(
        old.module(file)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );

    sources
        .set(
            "callables.kgr",
            text.replace("fn untouched()->i32 {1}", "fn untouched()->i32 {1+2}"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let updated = analyze(&mut db, &sources);
    let fresh = analyze(&mut SemanticDb::default(), &sources);
    let authoring_facts = updated
        .module(file)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .clone();
    let facts = authoring_facts.facts();
    let authoring_fresh = fresh
        .module(file)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .clone();
    let fresh = authoring_fresh.facts();
    facts.typed.type_table.assert_same_source_facts(
        &fresh.typed.type_table,
        facts.lowered.module.nodes.arena(),
        fresh.lowered.module.nodes.arena(),
    );
    assert!(
        updated
            .module(file)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
}
