use super::{
    CommittedProjectGraph, DeclarationScan, DiscoveredGraphDelta, OpenDocuments, ProjectContext,
    discover_project,
};
#[cfg(windows)]
use crate::workspace::physical::acquire_move;
use crate::{AnalyzerQueries, workspace::tests::TestProject};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_package::{identity::PackageSelection, modules::ModuleDeclarations};
use kagari_sema::db::SemanticDb;
use kagari_source::{
    declaration_tree::{DEFAULT_DIRECTORY, publish},
    source::SourceFile,
    source_database::{SourceDatabase, SourceLayer},
};
use std::{collections::BTreeMap, fs, path::Path, slice, sync::Arc};

const CALLER: &str = include_str!("../../../tests/fixtures/score.kgr");
const NUMBER: &str = include_str!("../../../tests/fixtures/native-number.kgr");
const UPDATED: &str = include_str!("../../../tests/fixtures/native-number-updated.kgr");
const INLINE_PARENT: &str = include_str!("../../../tests/fixtures/lsp/graph-inline-parent.kgr");

fn capture(
    root: &Path,
    overlays: &BTreeMap<String, Arc<SourceFile>>,
    previous: Option<&CommittedProjectGraph>,
) -> Result<DiscoveredGraphDelta, String> {
    discover_project(
        root,
        OpenDocuments {
            paths: &overlays.keys().cloned().collect::<Vec<_>>(),
            overlays,
        },
        previous,
        DeclarationScan::RequireConfigured,
        &mut Default::default(),
        |_| {},
        &CancellationToken::default(),
    )
    .map_err(|error| error.message)
}

fn set_overlay(
    sources: &mut SourceDatabase,
    overlays: &mut BTreeMap<String, Arc<SourceFile>>,
    path: &Path,
    text: &str,
) {
    let key = sources.source_name(path.to_str().unwrap()).unwrap();
    let file = sources
        .set(&key, text.into(), SourceLayer::Overlay)
        .unwrap();
    overlays.insert(key, sources.snapshot().file(file).unwrap().clone());
}

fn package(root: &Path, name: &str, dependencies: &str, text: &str) {
    fs::create_dir_all(root).unwrap();
    fs::write(
        root.join("Kagari.toml"),
        format!("[package]\nname = '{name}'\nversion = '1.0.0'\nroot = 'main.kgr'\n{dependencies}"),
    )
    .unwrap();
    fs::write(root.join("main.kgr"), text).unwrap();
}

fn selection<'a>(graph: &'a CommittedProjectGraph, name: &str) -> &'a PackageSelection {
    graph
        .selections()
        .find(|selection| selection.family.name() == name)
        .unwrap()
}

#[cfg(windows)]
#[test]
fn rootless_drive_parent_remains_absolute() {
    let graph = discover_project(
        Path::new("C:/"),
        OpenDocuments {
            paths: &[],
            overlays: &BTreeMap::new(),
        },
        None,
        DeclarationScan::Rootless,
        &mut Default::default(),
        |_| panic!("a rootless scan must not acquire a manifest project"),
        &CancellationToken::default(),
    )
    .unwrap();
    assert_eq!(graph.root(), Path::new("c:/"));
}

#[test]
fn root_manifest_routes_before_the_first_successful_read() {
    let project = TestProject::new();
    let root = &project.0;
    let sources = SourceDatabase::new(root.to_str().unwrap()).unwrap();
    let name = sources.source_name("Kagari.toml").unwrap();
    let absent = capture(root, &BTreeMap::new(), None).unwrap();
    assert!(absent.observes(&name));
    fs::write(root.join("Kagari.toml"), "[package").unwrap();
    let failure = discover_project(
        root,
        OpenDocuments {
            paths: &[],
            overlays: &BTreeMap::new(),
        },
        None,
        DeclarationScan::RequireConfigured,
        &mut Default::default(),
        |_| {},
        &CancellationToken::default(),
    )
    .err()
    .unwrap();
    assert!(failure.message.contains("Kagari.toml"), "{failure:?}");
    assert!(failure.routes_manifest(&name));
    assert!(!failure.routes_manifest(&sources.source_name("unread/Kagari.toml").unwrap()));
}

#[cfg(windows)]
#[test]
fn windows_overlay_binds_the_reserved_root_and_restores_the_observed_base() {
    let project = TestProject::new();
    let root = &project.0;
    package(root, "app", "", NUMBER);
    let requested = root.join("main.kgr");
    let opened = root.join("Main.kgr");
    assert_eq!(
        requested.canonicalize().unwrap(),
        opened.canonicalize().unwrap()
    );
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::new(root.to_str().unwrap()).unwrap();
    let mut overlays = BTreeMap::new();
    set_overlay(&mut sources, &mut overlays, &opened, UPDATED);
    let id = sources.file_id("Main.kgr").unwrap();
    let graph = capture(root, &overlays, None)
        .unwrap()
        .commit(&mut sources, &cancel)
        .unwrap();
    assert_eq!(graph.bound_files().collect::<Vec<_>>(), [id]);
    assert_eq!(sources.file_id("main.kgr"), None);
    assert!(graph.contains_path(requested.to_str().unwrap()));
    let third = sources.source_name("MAIN.kgr").unwrap();
    assert!(graph.routes_path(&third));
    assert!(!graph.contains_path(&third));
    let snapshot = sources.snapshot();
    let file = snapshot.file(id).unwrap();
    assert_eq!(file.text(), UPDATED);
    assert!(graph.reuses_overlay(
        file,
        Some(&ModuleDeclarations::inspect(file, &cancel).unwrap())
    ));
    fs::write(&requested, "").unwrap();
    let next = capture(root, &overlays, Some(&graph))
        .unwrap()
        .commit(&mut sources, &cancel)
        .unwrap();
    assert_eq!(sources.physical_base("Main.kgr"), Some(""));
    sources.close_overlay("Main.kgr").unwrap();
    assert_eq!(sources.snapshot().file(id).unwrap().text(), "");
    let closed = capture(root, &BTreeMap::new(), Some(&next))
        .unwrap()
        .commit(&mut sources, &cancel)
        .unwrap();
    assert!(closed.owners(id).is_empty());
    assert!(!closed.contains_path(opened.to_str().unwrap()));
    assert_eq!(
        closed.bound_files().collect::<Vec<_>>(),
        [sources.file_id("main.kgr").unwrap()]
    );
}

#[cfg(windows)]
#[test]
fn windows_reparse_parent_cannot_prove_an_overlay_binding() {
    let project = TestProject::new();
    let root = &project.0;
    let directory = root.join("source");
    package(&directory, "app", "", NUMBER);
    let link = root.join("junction");
    let junction = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(&directory)
        .output()
        .unwrap();
    assert!(junction.status.success(), "{junction:?}");
    let mut sources = SourceDatabase::new(root.to_str().unwrap()).unwrap();
    let mut overlays = BTreeMap::new();
    set_overlay(
        &mut sources,
        &mut overlays,
        &root.join("JUNCTION/main.kgr"),
        UPDATED,
    );
    let error = capture(&link, &overlays, None)
        .err()
        .expect("must not follow an ambiguous case alias");
    assert!(error.contains("reparse point"), "{error}");
    assert!(sources.file_id("junction/main.kgr").is_none());
}

#[cfg(windows)]
#[test]
fn windows_case_sensitive_entries_and_hard_links_are_not_overlay_aliases() {
    let project = TestProject::new();
    let root = &project.0;
    let status = std::process::Command::new("fsutil")
        .args(["file", "setCaseSensitiveInfo"])
        .arg(root)
        .arg("enable")
        .output()
        .unwrap();
    if !status.status.success() {
        eprintln!("case-sensitive directory unavailable: {status:?}");
        return;
    }
    package(root, "app", "", NUMBER);
    let other = root.join("Main.kgr");
    assert!(!other.exists());
    fs::write(&other, NUMBER).unwrap();
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::new(root.to_str().unwrap()).unwrap();
    let mut overlays = BTreeMap::new();
    set_overlay(&mut sources, &mut overlays, &other, UPDATED);
    let main = root.join("main.kgr");
    let old = sources.source_name("main.kgr").unwrap();
    let vacant = sources.source_name("MAIN.kgr").unwrap();
    for hard_link in [false, true] {
        if hard_link {
            fs::remove_file(&other).unwrap();
            fs::hard_link(&main, &other).unwrap();
        }
        let graph = capture(root, &overlays, None)
            .unwrap()
            .commit(&mut sources, &cancel)
            .unwrap();
        let disk = sources.file_id("main.kgr").unwrap();
        let open = sources.file_id("Main.kgr").unwrap();
        assert_eq!(graph.bound_files().collect::<Vec<_>>(), [disk]);
        assert!(graph.owners(open).is_empty());
        assert_eq!(sources.snapshot().file(disk).unwrap().text(), NUMBER);
        assert_eq!(sources.snapshot().file(open).unwrap().text(), UPDATED);
        // Both other spellings exist. Neither occupies the third spelling
        // in this directory, even when they refer to the same file object.
        assert_eq!(
            acquire_move(
                Path::new(&old),
                Path::new(&vacant),
                &sources.snapshot(),
                &[Arc::new(graph)],
                [open].into_iter(),
                &cancel,
            )
            .unwrap(),
            Some(disk)
        );
    }
    fs::remove_file(&main).unwrap();
    fs::remove_file(&other).unwrap();
    let missing = capture(root, &overlays, None)
        .unwrap()
        .commit(&mut sources, &cancel)
        .unwrap();
    assert!(
        missing
            .owners(sources.file_id("Main.kgr").unwrap())
            .is_empty()
    );
    assert!(
        sources
            .snapshot()
            .file(sources.file_id("main.kgr").unwrap())
            .is_none()
    );
}

#[test]
fn overlay_inspection_matches_frozen_discovery_and_tracks_inline_lookup_paths() {
    let project = TestProject::new();
    let root = &project.0;
    package(root, "app", "", INLINE_PARENT);
    let main = root.join("main.kgr");
    let left = root.join("left/child.kgr");
    let right = root.join("right/child.kgr");
    let alternate = root.join("right/child/mod.kgr");
    fs::create_dir_all(left.parent().unwrap()).unwrap();
    fs::create_dir_all(alternate.parent().unwrap()).unwrap();
    fs::write(&left, NUMBER).unwrap();
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::new(root.to_str().unwrap()).unwrap();
    let mut overlays = BTreeMap::new();
    let committed = capture(root, &overlays, None)
        .unwrap()
        .commit(&mut sources, &cancel)
        .unwrap();
    let main_id = sources.file_id("main.kgr").unwrap();
    let left_id = sources.file_id("left/child.kgr").unwrap();
    let project = |graph: &CommittedProjectGraph, sources: &SourceDatabase| {
        graph
            .project_inputs(
                &sources.snapshot(),
                ProjectContext::Package(selection(graph, "app")),
                &cancel,
            )
            .unwrap()
    };
    let previous = project(&committed, &sources);
    let reuses_overlay = |graph: &CommittedProjectGraph, sources: &SourceDatabase, id| {
        let snapshot = sources.snapshot();
        let file = snapshot.file(id).unwrap();
        let parsed = ModuleDeclarations::inspect(file, &cancel).unwrap();
        graph.reuses_overlay(file, Some(&parsed))
    };

    // Changing offsets, and recovery in a leaf, preserve all physical bindings.
    set_overlay(
        &mut sources,
        &mut overlays,
        &main,
        &format!("\n{INLINE_PARENT}"),
    );
    set_overlay(&mut sources, &mut overlays, &left, "fn incomplete(");
    assert!(reuses_overlay(&committed, &sources, main_id));
    assert!(reuses_overlay(&committed, &sources, left_id));
    let cold = capture(root, &overlays, None)
        .unwrap()
        .commit(&mut sources, &cancel)
        .unwrap();
    let physical = sources.snapshot();
    let projected = previous
        .with_projected_edits(physical.revision(), overlays.values())
        .unwrap();
    assert!(
        projected
            .changed_projection(project(&cold, &sources))
            .is_none()
    );
    assert_eq!(committed.owners(left_id), cold.owners(left_id));
    assert!(
        projected
            .file(left_id)
            .unwrap()
            .module_identity()
            .path_eq(&["left", "child"])
    );
    assert_eq!(projected.file(left_id).unwrap().text(), "fn incomplete(");

    // Recovery at the parent removes the child; moving its declaration changes
    // both candidate paths even though the final segment stays identical.
    let broken = INLINE_PARENT.trim_end_matches(['\n', '\r', '}']);
    let moved = INLINE_PARENT
        .replace("    mod child;\n", "")
        .replace("mod right {}", "mod right { mod child; }");
    for text in [broken, &moved] {
        set_overlay(&mut sources, &mut overlays, &main, text);
        assert!(!reuses_overlay(&committed, &sources, main_id));
    }
    let missing = capture(root, &overlays, None)
        .unwrap()
        .commit(&mut sources, &cancel)
        .unwrap();
    assert!(missing.contains_path(right.to_str().unwrap()));
    assert!(missing.contains_path(alternate.to_str().unwrap()));
    let alternate_case = sources.source_name("RIGHT/Child/MOD.kgr").unwrap();
    assert_eq!(missing.routes_path(&alternate_case), cfg!(windows));
    assert!(!missing.contains_path(&alternate_case));
    assert!(missing.owners(left_id).is_empty());

    fs::write(&right, NUMBER).unwrap();
    let present = capture(root, &overlays, None)
        .unwrap()
        .commit(&mut sources, &cancel)
        .unwrap();
    let right_id = sources.file_id("right/child.kgr").unwrap();
    assert!(
        project(&present, &sources)
            .file(right_id)
            .unwrap()
            .module_identity()
            .path_eq(&["right", "child"])
    );
    fs::write(&alternate, NUMBER).unwrap();
    let ambiguous = capture(root, &overlays, None)
        .unwrap()
        .commit(&mut sources, &cancel)
        .unwrap();
    assert!(
        !ambiguous
            .owned_files(selection(&ambiguous, "app"))
            .unwrap()
            .any(|id| id == right_id)
    );

    // The ambiguous candidate stays unbound when the declaring overlay only grows.
    set_overlay(&mut sources, &mut overlays, &main, &format!("{moved}\n"));
    assert!(reuses_overlay(&ambiguous, &sources, main_id));
}

#[test]
fn discarded_discovery_does_not_register_children_and_commit_uses_live_overlays() {
    let project = TestProject::new();
    let root = &project.0;
    package(root, "app", "", "");
    let main = root.join("main.kgr");
    let scratch = root.join("scratch.kgr");
    let child = root.join("child.kgr");
    let child_name = child.to_str().unwrap();
    fs::write(&scratch, NUMBER).unwrap();
    fs::write(&child, NUMBER).unwrap();
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::new(root.to_str().unwrap()).unwrap();
    let mut overlays = BTreeMap::new();
    let initial = capture(root, &overlays, None)
        .unwrap()
        .commit(&mut sources, &cancel)
        .unwrap();
    let main_id = sources.file_id("main.kgr").unwrap();
    set_overlay(&mut sources, &mut overlays, &main, "mod child;\n");
    let stale = capture(root, &overlays, Some(&initial)).unwrap();
    set_overlay(&mut sources, &mut overlays, &main, "");
    let current = capture(root, &overlays, Some(&initial))
        .unwrap()
        .commit(&mut sources, &cancel)
        .unwrap();
    drop(stale); // The owner rejected the old DiscoveryId, so never calls commit.
    assert_eq!(sources.file_id(child_name), None);
    assert!(!current.contains_path(child_name));

    set_overlay(&mut sources, &mut overlays, &main, "mod child;\n");
    set_overlay(&mut sources, &mut overlays, &scratch, UPDATED);
    let before = sources.snapshot();
    fs::write(&child, [0xff]).unwrap();
    let error = capture(root, &overlays, Some(&current)).err().unwrap();
    assert!(error.contains("invalid utf-8"), "{error}");
    assert_eq!(sources.snapshot().revision(), before.revision());
    assert_eq!(sources.file_id(child_name), None);
    fs::write(&child, NUMBER).unwrap();

    let next = capture(root, &overlays, Some(&current)).unwrap();
    set_overlay(
        &mut sources,
        &mut overlays,
        &main,
        "mod child; // still linked\n",
    );
    let live = sources.snapshot();
    let next = next.commit(&mut sources, &cancel).unwrap();
    let child_id = sources.file_id(child_name).unwrap();
    let app = selection(&next, "app");
    assert_eq!(next.owners(child_id), slice::from_ref(app));
    let physical = sources.snapshot();
    assert!(Arc::ptr_eq(
        physical.file(main_id).unwrap(),
        live.file(main_id).unwrap()
    ));
    let view = next
        .project_inputs(&physical, ProjectContext::Package(app), &cancel)
        .unwrap();
    assert_eq!(
        view.file(child_id).unwrap().module_identity(),
        &ModuleIdentity::new(app.family.package_id(), ["child"]).unwrap()
    );
    assert_eq!(
        physical.file(child_id).unwrap().module_identity(),
        &ModuleIdentity::single_file(sources.source_name(child_name).unwrap())
    );
    let scratch_id = sources.file_id("scratch.kgr").unwrap();
    assert!(view.file(scratch_id).is_none());
    assert_eq!(physical.file(scratch_id).unwrap().text(), UPDATED);
    sources.close_overlay("scratch.kgr").unwrap();
    sources.close_overlay("main.kgr").unwrap();
    assert_eq!(sources.snapshot().file(scratch_id).unwrap().text(), NUMBER);
    assert_eq!(sources.snapshot().file(main_id).unwrap().text(), "");

    // Absence, not detachment alone, clears a base and does not free the physical ID.
    fs::remove_file(&child).unwrap();
    let removed = capture(root, &BTreeMap::new(), Some(&next))
        .unwrap()
        .commit(&mut sources, &cancel)
        .unwrap();
    assert!(removed.owners(child_id).is_empty());
    assert!(sources.snapshot().file(child_id).is_none());
    assert_eq!(sources.file_id(child_name), Some(child_id));
}

#[test]
fn shared_files_keep_one_id_but_exports_and_manifest_aliases_are_contextual() {
    let project = TestProject::new();
    let a = project.0.join("a");
    let b = project.0.join("b");
    let lib = project.0.join("lib");
    package(&lib, "shared", "", "");
    let dependencies = "[dependencies]\nlib = { package = 'shared', path = '../lib' }\ngame = { package = 'simulation', host = 'simulation' }\n";
    let provider = ModuleIdentity::new("simulation", ["api"]).unwrap();
    for (root, name, text) in [(&a, "a", NUMBER), (&b, "b", UPDATED)] {
        package(root, name, dependencies, CALLER);
        publish(
            &root.join(DEFAULT_DIRECTORY),
            vec![(provider.clone(), text.into())],
        )
        .unwrap();
    }
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::new(project.0.to_str().unwrap()).unwrap();
    let mut overlays = BTreeMap::new();
    set_overlay(&mut sources, &mut overlays, &a.join("loose.kgr"), "");
    set_overlay(&mut sources, &mut overlays, &b.join("loose.kgr"), "");
    let first = capture(&a, &overlays, None)
        .unwrap()
        .commit(&mut sources, &cancel)
        .unwrap();
    let second = capture(&b, &overlays, None)
        .unwrap()
        .commit(&mut sources, &cancel)
        .unwrap();
    let a_id = sources.file_id("a/main.kgr").unwrap();
    let b_id = sources.file_id("b/main.kgr").unwrap();
    let shared = sources.file_id("lib/main.kgr").unwrap();
    assert_eq!(first.owners(shared), second.owners(shared));
    assert_eq!(
        first.owners(shared),
        slice::from_ref(selection(&first, "shared"))
    );
    assert!(first.contains_manifest_path(lib.join("Kagari.toml").to_str().unwrap()));
    assert!(
        first.contains_declaration_path(
            a.join(DEFAULT_DIRECTORY)
                .join("not-yet-published.kgr")
                .to_str()
                .unwrap()
        )
    );
    let possible_alias = a
        .join(DEFAULT_DIRECTORY.to_ascii_uppercase())
        .join("not-yet-published.kgr");
    assert_eq!(
        first.contains_declaration_path(possible_alias.to_str().unwrap()),
        cfg!(any(windows, target_os = "macos"))
    );
    assert!(!first.contains_path(b.join("main.kgr").to_str().unwrap()));

    let physical = sources.snapshot();
    let a_selection = selection(&first, "a");
    let b_selection = selection(&second, "b");
    let a_context = first
        .project_inputs(&physical, ProjectContext::Package(a_selection), &cancel)
        .unwrap();
    let b_context = second
        .project_inputs(&physical, ProjectContext::Package(b_selection), &cancel)
        .unwrap();
    assert_eq!(
        first.owned_files(a_selection).unwrap().collect::<Vec<_>>(),
        [a_id]
    );
    assert_eq!(
        a_context.file(shared).unwrap().id(),
        b_context.file(shared).unwrap().id()
    );
    assert!(a_context.file(b_id).is_none());
    assert!(b_context.file(a_id).is_none());
    let a_export = a_context.module(&provider).unwrap();
    let b_export = b_context.module(&provider).unwrap();
    assert_eq!(a_export.text(), NUMBER);
    assert_eq!(b_export.text(), UPDATED);
    assert_ne!(a_export.id(), b_export.id());
    assert!(physical.module(&provider).is_none());

    let a_loose = sources.file_id("a/loose.kgr").unwrap();
    let b_loose = sources.file_id("b/loose.kgr").unwrap();
    let loose = first
        .project_inputs(
            &physical,
            ProjectContext::Loose(&[a_loose, b_loose, a_id].into()),
            &cancel,
        )
        .unwrap();
    assert!(loose.file(a_loose).is_some());
    for excluded in [a_id, b_loose, b_export.id(), shared] {
        assert!(loose.file(excluded).is_none());
    }
    assert_eq!(loose.module(&provider).unwrap().id(), a_export.id());

    let mut db = SemanticDb::new(sources.root()).unwrap();
    let offset = CALLER.find("number").unwrap();
    let target = db
        .snapshot(a_context.clone(), &cancel)
        .unwrap()
        .queries()
        .definition_at(a_id, offset, &cancel)
        .unwrap()
        .and_then(|target| target.source_location())
        .unwrap();
    assert_eq!(target.file, a_export.id());
    let manifest_path = a.join("Kagari.toml");
    let manifest = fs::read_to_string(&manifest_path)
        .unwrap()
        .replace("game =", "other =");
    fs::write(manifest_path, manifest).unwrap();
    let renamed = capture(&a, &overlays, Some(&first))
        .unwrap()
        .commit(&mut sources, &cancel)
        .unwrap();
    let current = sources.snapshot();
    assert_eq!(current.revision(), physical.revision());
    let changed = renamed
        .project_inputs(&current, ProjectContext::Package(a_selection), &cancel)
        .unwrap();
    let scope = changed
        .packages()
        .scope(&a_selection.family.package_id())
        .unwrap();
    assert_eq!(&scope.dependency_aliases["other"], provider.package());
    assert!(!scope.dependency_aliases.contains_key("game"));
    assert!(
        db.snapshot(changed, &cancel)
            .unwrap()
            .queries()
            .definition_at(a_id, offset, &cancel)
            .unwrap()
            .is_none()
    );
    let unchanged = second
        .project_inputs(&current, ProjectContext::Package(b_selection), &cancel)
        .unwrap();
    assert_eq!(unchanged.packages(), b_context.packages());
    assert_eq!(
        unchanged.module(&provider).unwrap().revision(),
        b_export.revision()
    );
}

#[test]
fn invalid_live_binding_rejects_the_whole_physical_batch() {
    let project = TestProject::new();
    package(&project.0, "app", "", "mod child;\n");
    fs::write(project.0.join("child.kgr"), NUMBER).unwrap();
    let mut sources = SourceDatabase::new(project.0.to_str().unwrap()).unwrap();
    let binding = ModuleIdentity::new("explicit", ["main"]).unwrap();
    let id = sources.bind_module("main.kgr", binding.clone()).unwrap();
    sources
        .set("main.kgr", UPDATED.into(), SourceLayer::Overlay)
        .unwrap();
    let before = sources.snapshot();
    let delta = capture(&project.0, &BTreeMap::new(), None).unwrap();
    let error = delta
        .commit(&mut sources, &CancellationToken::default())
        .err()
        .unwrap();
    assert!(error.message.contains("module identity"), "{error:?}");
    assert!(sources.file_id("child.kgr").is_none());
    let after = sources.snapshot();
    assert_eq!(after.revision(), before.revision());
    assert_eq!(after.file(id).unwrap().module_identity(), &binding);
    assert_eq!(after.file(id).unwrap().text(), UPDATED);
}
