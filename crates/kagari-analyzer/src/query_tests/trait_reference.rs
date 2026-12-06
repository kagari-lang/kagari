use crate::AnalyzerQueries;
use crate::file::FileQueries;
use crate::query_tests::{with_foundation, with_standard_sources};
use kagari_base::identity::ModuleIdentity;
use kagari_hir::hir::{ids::HirOwner, ty::TypeKind};
use kagari_sema::db::ProjectView;
use kagari_sema::db::SemanticDb;
use kagari_sema::{resolver::resolved::ResolvedName, typeck::table::ResolvedTypeTarget};
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

fn analyze(db: &mut SemanticDb, sources: &SourceDatabase) -> ProjectView {
    db.snapshot(with_foundation(sources.snapshot()), &Default::default())
        .unwrap()
}

#[test]
fn impl_headers_keep_trait_targets_arguments_and_exact_source_positions() {
    let text = "// 中文 😀\r\ntrait View {} struct Point {} impl View for Point {} impl View<Missing, Point> for Point {} fn good(x: i32) -> i32 { x }";
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("impl.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let signatures = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let header = signatures.module(file).unwrap();
    assert!(matches!(
        (FileQueries::new(header, &Default::default())
            .unwrap()
            .type_at(text.find("impl View for").unwrap() + 5))
        .as_ref()
        .map(|ty| ty.kind()),
        Some(TyKind::Trait(_))
    ));
    assert_eq!(
        FileQueries::new(header, &Default::default())
            .unwrap()
            .type_at(text.find("Missing").unwrap()),
        Some(Ty::error())
    );
    assert!(matches!(
        (FileQueries::new(header, &Default::default())
            .unwrap()
            .type_at(text.find(", Point>").unwrap() + 2))
        .as_ref()
        .map(|ty| ty.kind()),
        Some(TyKind::Struct(_))
    ));
    let snapshot = analyze(&mut db, &sources);
    let analysis = snapshot.module(file).unwrap();
    let facts = analysis.analyze(&Default::default()).unwrap().facts();
    let valid = facts.lowered.module.headers.impls[0]
        .trait_ref
        .as_ref()
        .unwrap();
    let applied = facts.lowered.module.headers.impls[1]
        .trait_ref
        .as_ref()
        .unwrap();
    assert_eq!(valid.ty.owner(), HirOwner::Declaration);
    assert_eq!(applied.ty.owner(), HirOwner::Declaration);
    let nominal = facts.typed.type_table().type_ref(valid.ty).unwrap();
    assert_eq!(
        nominal.target,
        Some(ResolvedTypeTarget::Source(
            facts
                .declarations
                .definition(ResolvedName::Trait(
                    facts.lowered.module.headers.traits[0].id
                ))
                .unwrap()
                .clone()
        ))
    );
    assert!(facts.typed.type_table().constraint(valid.ty).is_some());
    let invalid = facts.typed.type_table().type_ref(applied.ty).unwrap();
    assert_eq!(invalid.ty, Ty::error());
    assert_eq!(invalid.target, nominal.target);
    assert!(facts.typed.type_table().constraint(applied.ty).is_none());
    let TypeKind::Generic { arguments, .. } = &facts.lowered.module.type_ref(applied.ty).kind
    else {
        panic!("retained application");
    };
    assert_eq!(arguments.positional().count(), 2);
    assert!(
        arguments
            .positional()
            .all(|arg| arg.owner() == HirOwner::Declaration)
    );
    let span = facts.lowered.module.type_ref_span(applied.ty);
    assert_eq!(&text[span.start..span.end], "View<Missing, Point>");
    let error = analysis
        .analyze(&Default::default())
        .unwrap()
        .diagnostics()
        .iter()
        .find(|d| d.kind.code() == "KG_TYPE_INVALID_TRAIT_REFERENCE")
        .unwrap();
    assert_eq!(error.span, Some(span));
    assert_eq!(
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .definition_at(span.start),
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .definition_at(facts.lowered.module.type_ref_span(valid.ty).start)
    );
    assert_eq!(
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .type_at(text.rfind(" x }").unwrap() + 1),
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

#[test]
fn imported_generic_traits_require_arguments_and_keep_their_navigation_target() {
    for (path, declaration) in [
        ("core::ops::Add", None),
        ("pkg::library::Build", Some("pub trait Build<T> {}")),
    ] {
        let mut sources = SourceDatabase::default();
        if let Some(declaration) = declaration {
            sources
                .bind_module("library", ModuleIdentity::new("pkg", ["library"]).unwrap())
                .unwrap();
            sources
                .set("library", declaration.into(), SourceLayer::Base)
                .unwrap();
        }
        let text = format!(
            "use {path} as Protocol; fn bad<T: Protocol>(value: T) {{}} fn good<T: Protocol<i32>>(value: T) {{}}"
        );
        sources
            .bind_module("root", ModuleIdentity::new("pkg", ["root"]).unwrap())
            .unwrap();
        let file = sources
            .set("root", text.clone(), SourceLayer::Base)
            .unwrap();
        let snapshot = analyze(&mut SemanticDb::default(), &sources);
        let analysis = snapshot.module(file).unwrap();
        let bad = text.find("T: Protocol>").unwrap() + 3;
        let good = text.find("T: Protocol<i32>").unwrap() + 3;
        assert_eq!(
            snapshot
                .queries()
                .definition_at(file, bad, &Default::default())
                .unwrap()
                .unwrap()
                .id,
            snapshot
                .queries()
                .definition_at(file, good, &Default::default())
                .unwrap()
                .unwrap()
                .id
        );
        assert!(
            analysis
                .analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .iter()
                .any(|diagnostic| matches!(
                    &diagnostic.kind,
                    DiagnosticKind::InvalidTraitReference { reason, .. }
                        if *reason == "generic trait references require concrete type arguments"
                ))
        );
        let facts = analysis.analyze(&Default::default()).unwrap().facts();
        for function in &facts.lowered.module.headers.functions {
            let bound = facts
                .lowered
                .module
                .headers
                .generic_parameter(function.generic_params[0])
                .bounds[0]
                .ty;
            assert_eq!(
                facts.typed.type_table().constraint(bound).is_some(),
                function.name == "good"
            );
        }
    }
}

#[test]
fn imported_trait_headers_keep_distinct_executable_identities() {
    let mut sources = SourceDatabase::default();
    let mut insert = |name: &str, text: &str| {
        sources
            .bind_module(name, ModuleIdentity::new("pkg", [name]).unwrap())
            .unwrap();
        sources.set(name, text.into(), SourceLayer::Base).unwrap()
    };
    let left = insert("left", "pub trait View {}");
    let right = insert("right", "pub trait View {}");
    insert("facade", "pub use pkg::left::View;");
    let text = "use pkg::facade::View as L; use pkg::right as r; struct Point {} impl L for Point {} impl r::View for Point {} fn bound<T: L>(x: T) {} fn good(x: i32) -> i32 { x }";
    let root = insert("root", text);
    let mut db = SemanticDb::default();
    let signatures = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let header = signatures.module(root).unwrap();
    let first = text.find("impl L").unwrap() + 5;
    let second = text.find("impl r::View").unwrap() + "impl r::".len();
    assert!(matches!(
        (FileQueries::new(header, &Default::default())
            .unwrap()
            .type_at(first))
        .as_ref()
        .map(|ty| ty.kind()),
        Some(TyKind::Trait(_))
    ));
    assert_ne!(
        FileQueries::new(header, &Default::default())
            .unwrap()
            .type_at(first),
        FileQueries::new(header, &Default::default())
            .unwrap()
            .type_at(second)
    );
    let snapshot = analyze(&mut db, &sources);
    let analysis = snapshot.module(root).unwrap();
    assert_eq!(
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .definition_at(first)
            .unwrap()
            .source_location()
            .unwrap()
            .file,
        left
    );
    assert_eq!(
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .definition_at(second)
            .unwrap()
            .source_location()
            .unwrap()
            .file,
        right
    );
    assert_eq!(
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .definition_at(text.find("T: L").unwrap() + 3)
            .unwrap()
            .source_location()
            .unwrap()
            .file,
        left
    );
    assert!(
        !analysis
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .any(|d| d.kind.code() == "KG_TYPE_UNKNOWN_TRAIT")
    );
    assert!(
        analysis
            .analyze(&Default::default())
            .unwrap()
            .clone()
            .into_codegen()
            .is_ok()
    );
}

#[test]
fn callable_bounds_keep_navigation_and_check_after_unrelated_body_edits() {
    let text = r#"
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
    let old = db
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    assert!(
        old.module(file)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    let bound = text.find("Fn(i32)").unwrap();
    let definition = old
        .queries()
        .documentation_at(file, bound, &Default::default())
        .unwrap()
        .unwrap();
    assert_eq!(definition.declaration.name, "Fn");
    sources
        .set(
            "callables.kgr",
            text.replace("fn untouched()->i32 {1}", "fn untouched()->i32 {1+2}"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let updated = db
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let current = updated
        .queries()
        .documentation_at(file, bound, &Default::default())
        .unwrap()
        .unwrap();
    assert_eq!(current.declaration, definition.declaration);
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
