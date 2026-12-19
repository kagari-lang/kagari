use crate::file::FileQueries;
use crate::{
    AnalyzerQueries,
    query_tests::{common::assert_source_spelling, with_standard_sources},
};
use kagari_sema::db::ProjectView;
use kagari_sema::db::SemanticDb;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use kagari_base::identity::ModuleIdentity;
use kagari_source::source_database::{SourceDatabase, SourceLayer};

fn snapshot(db: &mut SemanticDb, sources: &SourceDatabase) -> ProjectView {
    db.snapshot(sources.snapshot(), &Default::default())
        .unwrap()
}

#[test]
fn core_type_annotations_resolve_aliases_and_qualified_source_declarations() {
    let text = include_str!("../../tests/fixtures/core-type-annotations.kgr");
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("native-types.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = SemanticDb::default()
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let file = snapshot.module(id).unwrap();
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        file.analyze(&Default::default()).unwrap().diagnostics()
    );
    let annotation = |parameter: &str| text.find(parameter).unwrap() + parameter.len();
    for (left, right, uri, spelling) in [
        ("a: ", "b: ", "kagari-core:///alloc/string.kgr", "String"),
        (
            "a: ",
            "c: library::",
            "kagari-core:///alloc/string.kgr",
            "String",
        ),
        (
            "d: language::",
            "e: ",
            "kagari-core:///core/option.kgr",
            "Option",
        ),
        (
            "f: core::ops::",
            "g: ",
            "kagari-core:///core/ops.kgr",
            "RangeFull",
        ),
    ] {
        let left = annotation(left);
        let right = annotation(right);
        let declaration = snapshot
            .queries()
            .definition_at(id, left, &Default::default())
            .unwrap()
            .unwrap();
        assert_eq!(
            declaration.id,
            snapshot
                .queries()
                .definition_at(id, right, &Default::default())
                .unwrap()
                .unwrap()
                .id
        );
        assert_source_spelling(&snapshot, &declaration, uri, spelling);
        assert_eq!(
            FileQueries::new(file, &Default::default())
                .unwrap()
                .type_at(left),
            FileQueries::new(file, &Default::default())
                .unwrap()
                .type_at(right)
        );
        assert!(
            FileQueries::new(file, &Default::default())
                .unwrap()
                .type_at(left)
                .is_some_and(|ty| !ty.is_unresolved())
        );
    }

    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .type_at(annotation("a: ")),
        Some(Ty::builtin(BuiltinType::String))
    );
}

#[test]
fn source_bindings_shadow_native_types_and_the_standard_namespace() {
    for name in ["String", "ParseError", "Ordering", "RangeFull"] {
        let text = format!("struct {name} {{}} fn inspect(value: {name}) {{}}");
        let mut sources = SourceDatabase::default();
        let id = sources
            .set("shadow.kgr", text.clone(), SourceLayer::Base)
            .unwrap();
        let snapshot = snapshot(&mut SemanticDb::default(), &sources);
        let offset = text.find("value: ").unwrap() + "value: ".len();
        let file = snapshot.module(id).unwrap();
        assert!(
            file.analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .is_empty(),
            "{text}"
        );
        assert!(
            matches!(
                (FileQueries::new(file, &Default::default())
                    .unwrap()
                    .type_at(offset))
                .as_ref()
                .map(|ty| ty.kind()),
                Some(TyKind::Struct(_))
            ),
            "{text}"
        );
        assert_eq!(
            snapshot
                .queries()
                .definition_at(id, offset, &Default::default())
                .unwrap()
                .unwrap()
                .source_location()
                .unwrap()
                .file,
            id
        );
    }
    for binding in [
        "struct language {}",
        "use alloc::string::String as language;",
        "use absent::language;",
    ] {
        let text = format!(
            "use std::ops::{{RangeFull}};\n{binding} fn bad(value: language::RangeFull) {{}} fn good(value: RangeFull) {{}}"
        );
        let mut sources = SourceDatabase::default();
        let id = sources
            .set("namespace-shadow.kgr", text.clone(), SourceLayer::Base)
            .unwrap();
        let snapshot = SemanticDb::default()
            .snapshot(
                with_standard_sources(sources.snapshot()),
                &Default::default(),
            )
            .unwrap();
        let valid = text.rfind("RangeFull").unwrap();
        let declaration = snapshot
            .queries()
            .definition_at(id, valid, &Default::default())
            .unwrap()
            .unwrap();
        assert_source_spelling(
            &snapshot,
            &declaration,
            "kagari-core:///core/ops.kgr",
            "RangeFull",
        );
        let offset = text.find("value: ").unwrap() + "value: ".len();
        assert_eq!(
            FileQueries::new(snapshot.module(id).unwrap(), &Default::default())
                .unwrap()
                .type_at(offset),
            Some(Ty::error()),
            "{text}"
        );
        assert!(
            snapshot
                .module(id)
                .unwrap()
                .analyze(&Default::default())
                .unwrap()
                .clone()
                .into_codegen()
                .is_err()
        );
    }
}

#[test]
fn nested_namespace_types_keep_distinct_declaration_identities() {
    let mut sources = SourceDatabase::default();
    for name in ["left", "right", "facade", "main"] {
        sources
            .bind_module(name, ModuleIdentity::new("pkg", [name]).unwrap())
            .unwrap();
    }
    let left = sources
        .set("left", "pub struct Same {}".into(), SourceLayer::Base)
        .unwrap();
    let right = sources
        .set("right", "pub struct Same {}".into(), SourceLayer::Base)
        .unwrap();
    sources
        .set(
            "facade",
            "pub use pkg::left; pub use pkg::right;".into(),
            SourceLayer::Base,
        )
        .unwrap();
    let text = "use pkg::facade as library; fn inspect(a: library::left::Same, b: library::right::Same) {}";
    let id = sources.set("main", text.into(), SourceLayer::Base).unwrap();
    let snapshot = snapshot(&mut SemanticDb::default(), &sources);
    let file = snapshot.module(id).unwrap();
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        file.analyze(&Default::default()).unwrap().diagnostics()
    );
    let a = text.find("library::left::Same").unwrap() + "library::left::".len();
    let b = text.find("library::right::Same").unwrap() + "library::right::".len();
    assert_eq!(
        snapshot
            .queries()
            .definition_at(id, a, &Default::default())
            .unwrap()
            .unwrap()
            .source_location()
            .unwrap()
            .file,
        left
    );
    assert_eq!(
        snapshot
            .queries()
            .definition_at(id, b, &Default::default())
            .unwrap()
            .unwrap()
            .source_location()
            .unwrap()
            .file,
        right
    );
    assert!(matches!(
        (FileQueries::new(file, &Default::default())
            .unwrap()
            .type_at(a))
        .as_ref()
        .map(|ty| ty.kind()),
        Some(TyKind::Struct(_))
    ));
    assert!(matches!(
        (FileQueries::new(file, &Default::default())
            .unwrap()
            .type_at(b))
        .as_ref()
        .map(|ty| ty.kind()),
        Some(TyKind::Struct(_))
    ));
    assert_ne!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .type_at(a),
        FileQueries::new(file, &Default::default())
            .unwrap()
            .type_at(b)
    );
}

#[test]
fn annotation_navigation_uses_type_names_not_application_punctuation() {
    let text = "// 中文 😀\r\nstruct Point {} struct Holder<T> { val value: T } fn inspect(value: Holder<Point>) -> [Point] { [Point {}] }";
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("type-punctuation.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = snapshot(&mut SemanticDb::default(), &sources);
    let file = snapshot.module(id).unwrap();
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );

    let application = text.find("Holder<Point>").unwrap();
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .definition_at(application)
            .unwrap()
            .name,
        "Holder"
    );
    assert!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .definition_at(application + "Holder".len())
            .is_none()
    );
    let argument = application + "Holder<".len();
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .definition_at(argument)
            .unwrap()
            .name,
        "Point"
    );
    assert!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .definition_at(argument + "Point".len())
            .is_none()
    );
    let array = text.find("[Point]").unwrap();
    assert!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .definition_at(array)
            .is_none()
    );
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .definition_at(array + 1)
            .unwrap()
            .name,
        "Point"
    );
    assert!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .definition_at(array + "[Point".len())
            .is_none()
    );
}

#[test]
fn invalid_imported_application_retains_base_and_all_argument_facts() {
    let mut sources = SourceDatabase::default();
    for name in ["lib", "facade", "main"] {
        sources
            .bind_module(name, ModuleIdentity::new("pkg", [name]).unwrap())
            .unwrap();
    }
    let library = sources
        .set(
            "lib",
            "pub struct Map {} pub struct Point {}".into(),
            SourceLayer::Base,
        )
        .unwrap();
    sources
        .set(
            "facade",
            "pub use pkg::lib::Map; pub use pkg::lib::Point;".into(),
            SourceLayer::Base,
        )
        .unwrap();
    let text = "use pkg::facade::Map; use pkg::facade::Point; fn bad(x: Map<Missing, Point>) {} fn good(p: Point) -> Point { p }";
    let root = sources.set("main", text.into(), SourceLayer::Base).unwrap();
    let analysis = snapshot(&mut SemanticDb::default(), &sources);
    let file = analysis.module(root).unwrap();
    let start = text.find("Map<").unwrap();
    let base = FileQueries::new(file, &Default::default())
        .unwrap()
        .definition_at(start)
        .unwrap();
    assert_eq!(base.name, "Map");
    assert_eq!(base.source_location().unwrap().file, library);
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .type_at(start),
        Some(Ty::error())
    );
    assert!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .definition_at(text.find("Missing").unwrap())
            .is_none()
    );
    let argument = text.find(", Point>").unwrap() + 2;
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .definition_at(argument)
            .unwrap()
            .source_location()
            .unwrap()
            .file,
        library
    );
    assert!(matches!(
        (FileQueries::new(file, &Default::default())
            .unwrap()
            .type_at(argument))
        .as_ref()
        .map(|ty| ty.kind()),
        Some(TyKind::Struct(_))
    ));
    assert_eq!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .len(),
        1
    );
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .clone()
            .into_codegen()
            .is_err()
    );
}

#[test]
fn erroneous_applications_rebase_signature_targets_and_repair_without_stale_errors() {
    let text = "fn before() {} fn bad<T>(x: T<>) {}";
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("edit.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let old = snapshot(&mut db, &sources);
    let edit = text.replace("fn before() {}", "fn before() { val n = 1; }");
    sources
        .set("edit.kgr", edit.clone(), SourceLayer::Overlay)
        .unwrap();
    let changed = snapshot(&mut db, &sources);
    let file = changed.module(id).unwrap();
    let target = FileQueries::new(file, &Default::default())
        .unwrap()
        .definition_at(edit.find("T<>").unwrap())
        .unwrap();
    assert_eq!(
        target.source_location().unwrap().range.start,
        edit.find("bad<T").unwrap() + 4
    );
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .type_at(edit.find("T<>").unwrap()),
        Some(Ty::error())
    );
    let fresh = snapshot(&mut SemanticDb::default(), &sources);
    let diagnostics = file.analyze(&Default::default()).unwrap().diagnostics();
    assert!(!diagnostics.is_empty());
    assert_eq!(
        diagnostics,
        fresh
            .module(id)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
    );

    sources
        .set("edit.kgr", edit.replace("T<>", "T"), SourceLayer::Overlay)
        .unwrap();
    let fixed = snapshot(&mut db, &sources);
    assert!(
        fixed
            .module(id)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    assert_eq!(
        FileQueries::new(old.module(id).unwrap(), &Default::default())
            .unwrap()
            .type_at(text.find("T<>").unwrap()),
        Some(Ty::error())
    );
}
