use super::*;
use crate::AnalyzerQueries;
use kagari_base::{identity::ModuleIdentity, span::Span};
use kagari_source::{
    declaration_tree::{DEFAULT_DIRECTORY, publish},
    source_database::normalize_source_name,
};
use std::{
    env, fs,
    path::PathBuf,
    process,
    sync::atomic::{AtomicU64, Ordering},
};

const DISK: &str = include_str!("../../tests/fixtures/score.kgr");
const NUMBER: &str = include_str!("../../tests/fixtures/native-number.kgr");
const ADDED: &str = include_str!("../../tests/fixtures/native-added.kgr");
const UPDATED: &str = include_str!("../../tests/fixtures/native-number-updated.kgr");
const PROJECT_MANIFEST: &str = "[package]\nname = 'project'\nversion = '1.0.0'\nroot = 'main.kgr'\n[dependencies]\ngame = { package = 'simulation', host = 'simulation' }\n";

fn provider_module() -> ModuleIdentity {
    ModuleIdentity::new("simulation", ["api"]).unwrap()
}

#[test]
fn standalone_analysis_attaches_foundation_without_editing_the_workspace() {
    let cancel = CancellationToken::default();
    let mut workspace = EditorWorkspace::new(SourceDatabase::default()).unwrap();
    let text = "use core::cmp::Eq;\nfn items(values: Vec<String>) {}\n";
    let file = workspace.open("untitled:prelude.kgr", text.into()).unwrap();
    let before = workspace.sources().snapshot();
    let contexts = workspace.analyze_files([file], &cancel).unwrap();
    let [context] = contexts.as_slice() else {
        panic!("a standalone file has one context");
    };
    assert!(context.selection.is_none());
    context.snapshot.check_program(file, &cancel).unwrap();
    let target = ContextAnalysis::common_definition(
        &contexts,
        file,
        text.find("Eq").unwrap(),
        &Default::default(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        context.snapshot.source(target.file).unwrap().name(),
        "kagari-core:///core/cmp.kgr"
    );
    let sources = workspace.sources().snapshot();
    assert!(sources.file(target.file).is_none());
    assert_eq!(sources.file(file).unwrap().text(), text);
    assert_eq!(sources.revision(), before.revision());
}

#[test]
fn unsaved_buffer_navigates_to_each_snapshots_own_export_then_close_restores_disk() {
    let root = TestProject::new();
    fs::write(root.0.join("Kagari.toml"), PROJECT_MANIFEST).unwrap();
    fs::write(root.0.join("main.kgr"), DISK).unwrap();
    let directory = root.0.join(DEFAULT_DIRECTORY);
    publish(&directory, vec![(provider_module(), NUMBER.into())]).unwrap();
    let provider_path = directory.join("simulation/api.kgr");
    let provider_path = normalize_source_name(provider_path.to_str().unwrap()).unwrap();
    let cancel = CancellationToken::default();
    let mut workspace = EditorWorkspace::from_disk(&root.0, &cancel).unwrap();
    let user = workspace
        .open("main.kgr", DISK.replace("score()", "draft()"))
        .unwrap();
    let edited = DISK.replace("score()", "unsaved_score()");
    workspace.change("main.kgr", edited.clone()).unwrap();
    let provider = workspace.sources().file_id(&provider_path).unwrap();

    let old = workspace.analyze(&cancel).unwrap();
    publish(&directory, vec![(provider_module(), UPDATED.into())]).unwrap();
    assert!(workspace.refresh_declarations(&cancel).unwrap());
    let new = workspace.analyze(&cancel).unwrap();
    workspace.close("main.kgr").unwrap();
    assert_eq!(
        workspace.sources().snapshot().file(user).unwrap().text(),
        DISK
    );

    assert_ne!(
        old.source(provider).unwrap().revision(),
        new.source(provider).unwrap().revision()
    );
    assert_eq!(
        old.physical_sources().packages(),
        new.physical_sources().packages()
    );
    for (snapshot, expected) in [(&old, NUMBER), (&new, UPDATED)] {
        let client = snapshot.source(user).unwrap().module_identity();
        let packages = snapshot.physical_sources().packages();
        let scope = &packages.scopes()[client.package()];
        assert!(scope.selection_fingerprint.is_some());
        assert_eq!(
            &scope.dependency_aliases["game"],
            provider_module().package()
        );
        assert_eq!(snapshot.source(user).unwrap().text(), edited);
        snapshot.check_program(user, &cancel).unwrap();
        let target = snapshot
            .queries()
            .definition_at(user, edited.find("number()").unwrap(), &Default::default())
            .unwrap()
            .unwrap();
        let document = snapshot.source(provider).unwrap();
        let start = expected.find("number()").unwrap();
        assert_eq!(document.name(), provider_path);
        assert_eq!(document.text(), expected);
        assert_eq!(
            target.source_location(),
            document.span(Span::new(start, start + "number".len()))
        );
    }
}

pub(super) struct TestProject(pub(super) PathBuf);

impl TestProject {
    pub(super) fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let directory = env::temp_dir().join(format!(
                "kagari-analyzer-{}-{}",
                process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&directory) {
                Ok(()) => return Self(directory),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create project fixture: {error}"),
            }
        }
    }
}

impl Drop for TestProject {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn explicit_project_refresh_failure_preserves_inputs_and_retired_exports_keep_open_overlays() {
    let root = TestProject::new();
    fs::write(
        root.0.join("Kagari.toml"),
        format!("declarations_dir = 'api-output'\n{PROJECT_MANIFEST}"),
    )
    .unwrap();
    fs::write(root.0.join("main.kgr"), DISK).unwrap();
    let directory = root.0.join("api-output");
    let cancel = CancellationToken::default();
    match EditorWorkspace::from_disk(&root.0, &cancel) {
        Err(error) => assert!(error.contains("api-output") && error.contains("does not exist")),
        Ok(_) => panic!("explicit directory must exist"),
    }
    publish(&directory, vec![(provider_module(), NUMBER.into())]).unwrap();
    let mut workspace = EditorWorkspace::from_disk(&root.0, &cancel).unwrap();
    assert!(workspace.is_disk_project());
    let edited = format!("use core::cmp::Eq;\n{}", DISK.replace("score()", "draft()"));
    let file = workspace.open("main.kgr", edited.clone()).unwrap();
    let old = workspace.analyze(&cancel).unwrap();
    old.check_program(file, &cancel).unwrap();
    let offset = edited.find("number()").unwrap();
    let location = old
        .queries()
        .definition_at(file, offset, &Default::default())
        .unwrap()
        .unwrap()
        .source_location()
        .unwrap();
    let generated = old.source(location.file).unwrap();
    let name = generated.name().to_owned();
    assert_eq!(generated.text(), NUMBER);
    assert_eq!(fs::read_to_string(&name).unwrap(), NUMBER);
    assert_eq!(workspace.open(&name, NUMBER.into()).unwrap(), location.file);

    fs::remove_dir_all(&directory).unwrap();
    let revision = workspace.sources().snapshot().revision();
    assert!(
        workspace
            .refresh_declarations(&cancel)
            .unwrap_err()
            .contains("api-output")
    );
    assert_eq!(workspace.sources().snapshot().revision(), revision);
    let unchanged = workspace.analyze(&cancel).unwrap();
    assert_eq!(unchanged.source(file).unwrap().text(), edited);
    assert_eq!(
        unchanged
            .queries()
            .definition_at(file, offset, &Default::default())
            .unwrap()
            .unwrap()
            .source_location(),
        Some(location)
    );

    publish(&directory, Vec::new()).unwrap();
    assert!(!workspace.refresh_declarations(&cancel).unwrap());
    let draft = UPDATED.to_owned();
    workspace.change(&name, draft.clone()).unwrap();
    let retained_overlay = workspace.analyze(&cancel).unwrap();
    let target = retained_overlay
        .queries()
        .definition_at(file, offset, &Default::default())
        .unwrap()
        .unwrap()
        .source_location()
        .unwrap();
    assert_eq!(target.file, location.file);
    assert_eq!(target.range.start, location.range.start + ADDED.len() + 1);
    assert_eq!(retained_overlay.source(target.file).unwrap().text(), draft);
    workspace.close(&name).unwrap();
    assert_eq!(workspace.sources().file_id(&name), None);
    let refreshed = workspace.analyze(&cancel).unwrap();
    assert_eq!(refreshed.source(file).unwrap().text(), edited);
    assert!(
        refreshed
            .queries()
            .definition_at(file, offset, &Default::default())
            .unwrap()
            .is_none()
    );
    assert!(
        refreshed
            .module(file)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.to_string().contains("game::api::number"))
    );
    assert_eq!(old.source(location.file).unwrap().name(), name);
    old.check_program(file, &cancel).unwrap();
}

#[test]
fn discovery_binds_an_open_overlay_and_refresh_keeps_it_until_close() {
    let root = TestProject::new();
    fs::write(root.0.join("Kagari.toml"), PROJECT_MANIFEST).unwrap();
    fs::write(root.0.join("main.kgr"), DISK).unwrap();
    let cancel = CancellationToken::default();
    let mut workspace = EditorWorkspace::from_disk(&root.0, &cancel).unwrap();
    let user = workspace.sources().file_id("main.kgr").unwrap();
    let offset = DISK.find("number()").unwrap();
    let missing = workspace.analyze(&cancel).unwrap();
    assert!(
        missing
            .queries()
            .definition_at(user, offset, &Default::default())
            .unwrap()
            .is_none()
    );

    let directory = root.0.join(DEFAULT_DIRECTORY);
    fs::create_dir_all(&directory).unwrap();
    let invalid = directory.join("%67ame.kgr");
    fs::write(&invalid, NUMBER).unwrap();
    let before = workspace.sources().snapshot().revision();
    let invalid_name = invalid.to_str().unwrap();
    assert!(
        workspace
            .refresh_watched_declarations(&cancel)
            .unwrap_err()
            .contains("noncanonical")
    );
    assert_eq!(workspace.sources().file_id(invalid_name), None);
    assert_eq!(workspace.sources().snapshot().revision(), before);
    fs::remove_file(invalid).unwrap();

    let name = directory.join("simulation/api.kgr");
    let name = name.to_str().unwrap();
    assert!(!workspace.contains_declaration_path(&format!("{DEFAULT_DIRECTORY}-sibling/api.kgr")));
    publish(&directory, vec![(provider_module(), ADDED.into())]).unwrap();
    let opened = workspace.open(name, NUMBER.into()).unwrap();
    assert!(workspace.refresh_watched_declarations(&cancel).unwrap());
    assert_eq!(workspace.sources().file_id(name), Some(opened));
    let first = workspace.analyze_files([user], &cancel).unwrap();
    let old = ContextAnalysis::common_definition(&first, user, offset, &Default::default())
        .unwrap()
        .unwrap();
    assert_eq!(old.file, opened);
    let updated = UPDATED.to_owned();
    workspace.change(name, updated.clone()).unwrap();
    let current = workspace.analyze_files([user], &cancel).unwrap();
    let new = ContextAnalysis::common_definition(&current, user, offset, &Default::default())
        .unwrap()
        .unwrap();
    assert_eq!(new.file, opened);
    assert_ne!(old.revision, new.revision);
    let file = current[0].snapshot.source(opened).unwrap();
    assert_eq!(file.module_identity(), &provider_module());
    assert_eq!(file.text(), updated);
    assert_eq!(first[0].snapshot.source(opened).unwrap().text(), NUMBER);
    assert!(missing.source(opened).is_none());
    let disk = format!("{ADDED}// refreshed on disk\n");
    fs::write(name, &disk).unwrap();
    assert!(!workspace.refresh_watched_declarations(&cancel).unwrap());
    assert_eq!(
        workspace
            .sources()
            .snapshot()
            .file(opened)
            .unwrap()
            .revision(),
        new.revision
    );
    workspace.close(name).unwrap();
    assert_eq!(
        workspace.sources().snapshot().file(opened).unwrap().text(),
        disk
    );
    let after_watch = workspace.analyze_files([user], &cancel).unwrap();
    assert!(
        after_watch[0]
            .snapshot
            .module(user)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.to_string().contains("game::api::number"))
    );
}
