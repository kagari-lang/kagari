use crate::file::FileQueries;
use crate::{
    AnalyzerQueries,
    query_tests::{definition_path, fixture_module, project_packages, set_fixture},
};
use kagari_base::{
    identity::{DefinitionKind, definition::DefinitionId},
    span::Span,
};
use kagari_sema::db::{ModuleView, SemanticDb};
use kagari_source::{
    diagnostic::DiagnosticKind,
    identity::FileId,
    source_database::{SourceDatabase, SourceLayer, SourceSnapshot},
};
use kagari_types::{scalar::BuiltinType, ty::Ty, visibility::Visibility};

const LEFT: &str = "exports/left.kgr";
const RIGHT: &str = "exports/right.kgr";
const ITEM: &str = include_str!("../../tests/fixtures/host-item.kgr");
const OTHER_ITEM: &str = include_str!("../../tests/fixtures/host-other-item.kgr");

fn insert_client(sources: &mut SourceDatabase, key: &str, text: &str) -> FileId {
    set_fixture(sources, key, fixture_module("pkg", &["root"]), text)
}

fn insert_left(sources: &mut SourceDatabase, text: &str) -> FileId {
    set_fixture(sources, LEFT, fixture_module("left", &[]), text)
}

fn insert_right(sources: &mut SourceDatabase, text: &str) -> FileId {
    set_fixture(sources, RIGHT, fixture_module("right", &[]), text)
}

fn inputs(sources: &SourceDatabase) -> SourceSnapshot {
    if sources.file_id(RIGHT).is_some() {
        project_packages(
            sources.snapshot(),
            &[
                ("pkg", "left", "left"),
                ("pkg", "right", "right"),
                ("left", "right", "right"),
            ],
        )
    } else {
        project_packages(sources.snapshot(), &[("pkg", "left", "left")])
    }
}

fn left_method(name: &str) -> DefinitionId {
    definition_path(
        fixture_module("left", &[]),
        &[(DefinitionKind::Impl, ""), (DefinitionKind::Method, name)],
    )
}

fn item_id(package: &str) -> DefinitionId {
    definition_path(
        fixture_module(package, &[]),
        &[(DefinitionKind::HostType, "Item")],
    )
}

fn assert_field_at(
    file: ModuleView<'_>,
    offset: usize,
    package: &str,
    name: &str,
    writeable: bool,
    ty: Ty,
) {
    let field = FileQueries::new(file, &Default::default())
        .unwrap()
        .field_at(offset)
        .unwrap();
    let expected = definition_path(
        fixture_module(package, &[]),
        &[
            (DefinitionKind::HostType, "Item"),
            (DefinitionKind::Field, name),
        ],
    );
    assert_eq!(field, expected);
    let actual = file
        .analyze(&Default::default())
        .unwrap()
        .facts()
        .aggregates
        .field(&field)
        .unwrap();
    assert_eq!(actual.owner, item_id(package));
    assert_eq!(actual.name, name);
    assert_eq!(actual.visibility, Visibility::Public);
    assert_eq!(actual.writeability.is_var(), writeable);
    assert_eq!(actual.ty, ty);
}

#[test]
fn field_reads_keep_offline_field_identity_after_neighbor_edits() {
    let mut sources = SourceDatabase::default();
    let text = include_str!("../../tests/fixtures/host-field-read-client.kgr");
    let root = insert_client(&mut sources, "read.kgr", text);
    const PROVIDER: &str = include_str!("../../tests/fixtures/host-score-read.kgr");
    let provider = insert_left(&mut sources, PROVIDER);
    let mut db = SemanticDb::default();

    let old = db.snapshot(inputs(&sources), &Default::default()).unwrap();
    let old_file = old.module(root).unwrap();
    assert!(
        old_file
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    let changed = text.replace("    1\n", "    10 + 20\n");
    sources
        .set("read.kgr", changed.clone(), SourceLayer::Base)
        .unwrap();
    let new = db.snapshot(inputs(&sources), &Default::default()).unwrap();
    let new_file = new.module(root).unwrap();
    let field_start = PROVIDER.find("score:").unwrap();
    for (snapshot, file, source) in [(&old, old_file, text), (&new, new_file, changed.as_str())] {
        let start = source.find("score").unwrap();
        assert_field_at(
            file,
            start,
            "left",
            "score",
            false,
            Ty::builtin(BuiltinType::I32),
        );
        assert_eq!(
            FileQueries::new(file, &Default::default())
                .unwrap()
                .field_at(start - 1),
            None
        );
        assert_eq!(
            FileQueries::new(file, &Default::default())
                .unwrap()
                .field_at(start + "score".len()),
            None
        );
        let docs = snapshot
            .queries()
            .documentation_at(root, start, &Default::default())
            .unwrap()
            .unwrap();
        assert_eq!(docs.documentation, "Offline score documentation");
        assert_eq!(
            docs.declaration.source_location(),
            snapshot
                .source(provider)
                .unwrap()
                .span(Span::new(field_start, field_start + "score".len()))
        );
    }
    new.check_program(root, &Default::default()).unwrap();
    let incomplete = "fn bad() { left::make(). } fn good() -> i32 { 7 }";
    sources
        .set("read.kgr", incomplete.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = db.snapshot(inputs(&sources), &Default::default()).unwrap();
    let file = snapshot.module(root).unwrap();
    assert!(
        !file
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .type_at(incomplete.find("left::make()").unwrap()),
        Some(Ty::host(item_id("left")))
    );
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .type_at(incomplete.rfind('7').unwrap()),
        Some(Ty::builtin(BuiltinType::I32))
    );
}

mod explicit_method;
mod queries;

#[test]
fn field_write_navigation_survives_neighbor_edits_and_immutable_field_diagnostics() {
    let mut sources = SourceDatabase::default();
    let text = include_str!("../../tests/fixtures/host-field-write-client.kgr");
    let root = insert_client(&mut sources, "write.kgr", text);
    insert_left(
        &mut sources,
        include_str!("../../tests/fixtures/host-score-write.kgr"),
    );
    let mut db = SemanticDb::default();

    let old = db.snapshot(inputs(&sources), &Default::default()).unwrap();
    old.check_program(root, &Default::default()).unwrap();
    let write_start = text.find("target.score").unwrap();
    let old_file = old.module(root).unwrap();
    assert_eq!(
        FileQueries::new(old_file, &Default::default())
            .unwrap()
            .field_at(write_start),
        None
    );
    assert_eq!(
        FileQueries::new(old_file, &Default::default())
            .unwrap()
            .field_at(write_start + "target".len()),
        None
    );
    let scalar = Ty::builtin(BuiltinType::I32);
    assert_field_at(
        old_file,
        write_start + "target.".len(),
        "left",
        "score",
        true,
        scalar.clone(),
    );
    let changed = text.replace("    1\n", "    10 + 20\n");
    sources
        .set("write.kgr", changed.clone(), SourceLayer::Base)
        .unwrap();
    let new = db.snapshot(inputs(&sources), &Default::default()).unwrap();
    let file = new.module(root).unwrap();

    assert_field_at(
        file,
        changed.find("score").unwrap(),
        "left",
        "score",
        true,
        scalar.clone(),
    );
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .field_at(changed.find("neighbor").unwrap()),
        None
    );
    new.check_program(root, &Default::default()).unwrap();
    sources
        .set(
            LEFT,
            include_str!("../../tests/fixtures/host-score-readonly.kgr").into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let readonly = db.snapshot(inputs(&sources), &Default::default()).unwrap();
    let diagnostics = readonly
        .module(root)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .diagnostics();
    let [diagnostic] = diagnostics else {
        panic!("expected one immutable field diagnostic, got {diagnostics:?}");
    };
    assert_eq!(
        diagnostic.kind,
        DiagnosticKind::InvalidAssignmentTarget {
            reason: "`val` field `score` cannot be assigned".into(),
        }
    );
    let span = diagnostic.span.unwrap();
    assert_eq!(&changed[span.start..span.end], "target.score");
    assert!(readonly.check_program(root, &Default::default()).is_err());
    assert_field_at(
        readonly.module(root).unwrap(),
        changed.find("score").unwrap(),
        "left",
        "score",
        false,
        scalar.clone(),
    );
    assert_field_at(
        old_file,
        text.find("score").unwrap(),
        "left",
        "score",
        true,
        scalar,
    );
}

#[test]
fn source_and_host_field_chains_navigate_each_declared_member() {
    let text = include_str!("../../tests/fixtures/host-field-chain-client.kgr");
    let mut sources = SourceDatabase::default();
    let root = insert_client(&mut sources, "chain.kgr", text);
    insert_left(
        &mut sources,
        include_str!("../../tests/fixtures/host-related.kgr"),
    );
    insert_right(
        &mut sources,
        include_str!("../../tests/fixtures/host-count.kgr"),
    );
    let snapshot = SemanticDb::default()
        .snapshot(inputs(&sources), &Default::default())
        .unwrap();
    let file = snapshot.module(root).unwrap();
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        file.analyze(&Default::default()).unwrap().diagnostics()
    );
    snapshot.check_program(root, &Default::default()).unwrap();
    let queries = FileQueries::new(file, &Default::default()).unwrap();
    for member in ["host", "direct"] {
        let chain = format!("value.inner.{member}.related.count");
        let read = text.find(&chain).unwrap();
        let write = text.rfind(&chain).unwrap();
        assert_ne!(read, write);
        for start in [read, write] {
            assert_eq!(queries.field_at(start), None);
            for name in ["inner", member] {
                let offset = start + chain.find(name).unwrap();
                let target = queries.definition_at(offset).unwrap();
                let location = target.source_location().unwrap();
                let declaration = text.find(&format!("{name}: ")).unwrap();
                assert_eq!(
                    location,
                    file.source()
                        .span(Span::new(declaration, declaration + name.len()))
                        .unwrap()
                );
                assert_eq!(queries.field_at(offset - 1), None);
            }
            for (package, name, ty) in [
                ("left", "related", Ty::host(item_id("right"))),
                ("right", "count", Ty::builtin(BuiltinType::I32)),
            ] {
                let offset = start + chain.find(name).unwrap();
                assert_field_at(file, offset, package, name, true, ty);
                assert_eq!(queries.field_at(offset - 1), None);
                assert_eq!(queries.field_at(offset + name.len()), None);
            }
        }
    }
}
