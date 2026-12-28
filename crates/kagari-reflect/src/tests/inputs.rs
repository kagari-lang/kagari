use crate::Declarations;
use kagari_base::cancellation::CancellationToken;
use kagari_package::{
    error::PackageError,
    filesystem::FilesystemSources,
    modules::VirtualSources,
    project::{ProjectInputs, ProjectOptions},
};
use kagari_sema::db::SemanticDb;
use kagari_source::source_database::SourceDatabase;
use std::{num::NonZeroUsize, path::Path, sync::Arc};

fn struct_names<'a>(selected: &Declarations<'a>) -> Vec<&'a str> {
    selected
        .structs()
        .map(|item| item.name().unwrap())
        .collect()
}

#[test]
fn package_capture_selects_siblings_and_preserves_earlier_views() {
    let cancel = CancellationToken::default();
    let normal = ProjectOptions::default();
    let tests = ProjectOptions {
        test: true,
        ..ProjectOptions::default()
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/inputs");
    let mut disk = FilesystemSources::new(&root).unwrap();
    disk.collect_parses();
    let mut sources = SourceDatabase::default();
    let mut db = SemanticDb::default();
    let mut capture = |options| {
        let inputs = ProjectInputs::load(&disk, "", options, &cancel).unwrap();
        let program = &inputs.programs()[""];
        let snapshot = program.source_snapshot(&mut sources, &cancel).unwrap();
        db.configure_batch(NonZeroUsize::MIN, disk.take_parses());
        let project = db.snapshot(snapshot, &cancel).unwrap();
        (project, program.root().family.package_id())
    };

    let (ordinary, package) = capture(&normal);
    let first = Declarations::for_package(&ordinary, &package, &cancel).unwrap();
    let expected = ["Root", "Record", "Hidden"];
    assert_eq!(struct_names(&first), expected);
    let modules = first.modules().collect::<Vec<_>>();
    assert_eq!(modules.len(), 3);
    assert!(modules[0].identity().is_root());
    assert!(modules[1].identity().path_eq(&["rows"]));
    assert!(modules[2].identity().path_eq(&["rows", "detail"]));
    assert!(Path::new(modules[1].source().name()).ends_with("src/rows.kgr"));
    assert_eq!(modules[2].source().origin_id(), modules[1].source().id());
    let hidden = modules[2].declarations().next().unwrap();
    assert_eq!(hidden.name(), Some("Hidden"));
    let span = hidden.span();
    assert_eq!(span.file, modules[1].source().id());
    assert_eq!(span.revision, modules[1].source().revision());
    assert_eq!(
        &modules[1].source().text()[span.range.start..span.range.end],
        "pub struct Hidden;"
    );

    let (testing, package) = capture(&tests);
    let selected = Declarations::for_package(&testing, &package, &cancel).unwrap();
    assert_eq!(
        struct_names(&selected),
        ["Root", "Suite", "Record", "TestRecord", "Hidden"]
    );
    assert_eq!(struct_names(&first), expected);
    assert!(ordinary.signature_reuse().is_none());
    assert!(testing.signature_reuse().is_none());

    // The virtual provider deliberately omits the test-only sibling.
    let files = [
        (
            "Kagari.toml",
            include_str!("../../tests/fixtures/inputs/Kagari.toml"),
        ),
        (
            "src/lib.kgr",
            include_str!("../../tests/fixtures/inputs/src/lib.kgr"),
        ),
        (
            "src/rows.kgr",
            include_str!("../../tests/fixtures/inputs/src/rows.kgr"),
        ),
    ];
    let mut tree = VirtualSources::new(
        files
            .into_iter()
            .map(|(path, text)| (path.to_owned(), Arc::from(text))),
        &cancel,
    )
    .unwrap()
    .with_source_id("reflect/inputs")
    .unwrap();
    tree.collect_parses();
    let inputs = ProjectInputs::load(&tree, "", &normal, &cancel).unwrap();
    let program = &inputs.programs()[""];
    let snapshot = program.source_snapshot(&mut sources, &cancel).unwrap();
    let parses = tree.take_parses();
    assert_eq!(parses.len(), 2, "one parse per physical input");
    db.configure_batch(NonZeroUsize::MIN, parses);
    let project = db.snapshot(snapshot, &cancel).unwrap();
    let package = program.root().family.package_id();
    let selected = Declarations::for_package(&project, &package, &cancel).unwrap();
    assert_eq!(struct_names(&selected), expected);
    assert_eq!(
        selected.modules().nth(1).unwrap().source().name(),
        "src/rows.kgr"
    );
    assert!(project.signature_reuse().is_none());

    let error = ProjectInputs::load(&tree, "", &tests, &cancel).unwrap_err();
    assert!(
        matches!(&error, PackageError::Input { origin, message, .. }
            if origin == "src/lib.kgr" && message.contains("missing module cases")),
        "{error}"
    );
}
