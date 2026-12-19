use super::{
    CommittedProjectGraph, DeclarationScan, DiscoveredGraphDelta, ProjectContext, discover_project,
};
use crate::{AnalyzerQueries, workspace::tests::TestProject};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_package::{
    identity::PackageSelection,
    modules::{ModuleDeclarations, ModuleLimits},
};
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
        overlays,
        previous,
        DeclarationScan::RequireConfigured,
        &CancellationToken::default(),
    )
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
    let overlay_growth = |graph: &CommittedProjectGraph, sources: &SourceDatabase, id| {
        let snapshot = sources.snapshot();
        let file = snapshot.file(id).unwrap();
        let parsed = ModuleDeclarations::inspect(file, &cancel).unwrap();
        graph.overlay_growth(file, Some(&parsed))
    };

    // Changing offsets, and recovery in a leaf, preserve all physical bindings.
    set_overlay(
        &mut sources,
        &mut overlays,
        &main,
        &format!("\n{INLINE_PARENT}"),
    );
    set_overlay(&mut sources, &mut overlays, &left, "fn incomplete(");
    let growth = overlay_growth(&committed, &sources, main_id).unwrap()
        + overlay_growth(&committed, &sources, left_id).unwrap();
    assert!(committed.fits_overlay_growth(growth));
    let cold = capture(root, &overlays, None)
        .unwrap()
        .commit(&mut sources, &cancel)
        .unwrap();
    let physical = sources.snapshot();
    let projected = previous
        .with_projected_edits(physical.revision(), overlays.values())
        .unwrap();
    assert!(projected.same_projected_inputs(&project(&cold, &sources)));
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
        assert_eq!(overlay_growth(&committed, &sources, main_id), None);
    }
    let missing = capture(root, &overlays, None)
        .unwrap()
        .commit(&mut sources, &cancel)
        .unwrap();
    assert!(missing.contains_path(right.to_str().unwrap()));
    assert!(missing.contains_path(alternate.to_str().unwrap()));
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

    // The existing per-file limit still rejects a topology-preserving overlay.
    let limit = ModuleLimits::default().max_file_bytes;
    let before = sources.snapshot();
    let declarations = ModuleDeclarations::inspect(before.file(main_id).unwrap(), &cancel).unwrap();
    let mut at_limit = moved;
    at_limit.push_str(&" ".repeat(limit - at_limit.len()));
    set_overlay(&mut sources, &mut overlays, &main, &at_limit);
    let snapshot = sources.snapshot();
    let file = snapshot.file(main_id).unwrap();
    assert!(
        ambiguous
            .overlay_growth(file, Some(&declarations))
            .is_some()
    );
    at_limit.push(' ');
    set_overlay(&mut sources, &mut overlays, &main, &at_limit);
    let snapshot = sources.snapshot();
    let file = snapshot.file(main_id).unwrap();
    assert_eq!(ambiguous.overlay_growth(file, Some(&declarations)), None);
    assert!(
        capture(root, &overlays, None)
            .err()
            .unwrap()
            .contains("source exceeds byte limit")
    );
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
    assert!(error.contains("module identity"), "{error}");
    assert!(sources.file_id("child.kgr").is_none());
    let after = sources.snapshot();
    assert_eq!(after.revision(), before.revision());
    assert_eq!(after.file(id).unwrap().module_identity(), &binding);
    assert_eq!(after.file(id).unwrap().text(), UPDATED);
}
