use super::*;
use crate::AnalyzerQueries;
use kagari_common::{
    identity::{ModuleIdentity, PackageId},
    span::Span,
};
use kagari_hir::imports::environment::ModuleScope;
use kagari_source::{
    declaration_tree::{DEFAULT_DIRECTORY, publish},
    package::PackageScope,
};
use std::{
    env, fs,
    path::PathBuf,
    process,
    sync::atomic::{AtomicU64, Ordering},
};

const USER_PATH: &str = "tests/fixtures/score.kgr";
const DISK: &str = include_str!("../../tests/fixtures/score.kgr");
const PROVIDER_PATH: &str = "/cache/simulation/api.kgr";
const NUMBER: &str = "pub native fn number() -> i32;\n";
const ADDED: &str = "pub native fn added() -> i32;\n";
const PROJECT_MANIFEST: &str = "[package]\nname = 'project'\nnamespace = 'tests/editor'\nversion = '1.0.0'\nroot = 'main.kgr'\n[dependencies]\ngame = { package = 'simulation', host = 'simulation' }\n";

fn provider_module() -> ModuleIdentity {
    ModuleIdentity {
        package: PackageId("simulation".into()),
        path: vec!["api".into()],
    }
}

fn export(text: &str) -> CapturedSource {
    CapturedSource {
        key: PROVIDER_PATH.into(),
        display_name: PROVIDER_PATH.into(),
        module: provider_module(),
        text: text.into(),
    }
}

fn imports(client: &ModuleIdentity, selection: &str) -> ImportEnvironment {
    let scope = ModuleScope {
        packages: PackageScope {
            dependencies: [("game".into(), PackageId("simulation".into()))].into(),
            selection: selection.into(),
        },
        ..Default::default()
    };
    ImportEnvironment {
        modules: [(client.clone(), scope)].into(),
    }
}

#[test]
fn unsaved_buffer_navigates_to_each_snapshots_own_export_then_close_restores_disk() {
    let sources = SourceDatabase::new(env!("CARGO_MANIFEST_DIR")).unwrap();
    let client = ModuleIdentity::single_file(sources.source_name(USER_PATH).unwrap());
    let mut workspace = EditorWorkspace::new(sources).unwrap();
    let cancel = CancellationToken::default();
    let first = export(NUMBER);
    let first_imports = imports(&client, "first");
    workspace
        .replace_generated(
            vec![first],
            ExportScopes {
                imports: first_imports.clone(),
                ..Default::default()
            },
            &cancel,
        )
        .unwrap();
    let user = workspace
        .open(USER_PATH, DISK.replace("score()", "draft()"))
        .unwrap();
    let edited = DISK.replace("score()", "unsaved_score()");
    workspace.change(USER_PATH, edited.clone()).unwrap();
    let provider = workspace.sources().file_id(PROVIDER_PATH).unwrap();
    let second = export(&format!("{ADDED}{NUMBER}"));
    let second_imports = imports(&client, "second");

    // Losing the paired scopes on a failed delivery would break `game::api` lookup.
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert!(matches!(
        workspace.replace_generated(vec![], ExportScopes::default(), &cancelled),
        Err(SourceDatabaseError::CaptureCancelled)
    ));
    let old = workspace.analyze(&cancel).unwrap();
    workspace
        .replace_generated(
            vec![second],
            ExportScopes {
                imports: second_imports.clone(),
                ..Default::default()
            },
            &cancel,
        )
        .unwrap();
    let new = workspace.analyze(&cancel).unwrap();
    workspace.close(USER_PATH).unwrap();
    assert_eq!(
        workspace.sources().snapshot().file(user).unwrap().text(),
        DISK
    );

    assert_ne!(
        old.source(provider).unwrap().revision(),
        new.source(provider).unwrap().revision()
    );
    for (snapshot, prefix, expected_imports) in [
        (&old, 0, first_imports),
        (&new, ADDED.len(), second_imports),
    ] {
        assert!(snapshot.inputs().native_modules().is_empty());
        assert_eq!(snapshot.inputs().import_environment(), &expected_imports);
        assert_eq!(snapshot.source(user).unwrap().text(), edited);
        snapshot.check_program(user, &cancel).unwrap();
        let target = snapshot
            .queries()
            .definition_at(user, edited.find("number()").unwrap())
            .unwrap();
        let generated = snapshot.source(provider).unwrap();
        let start = prefix + "pub native fn ".len();
        assert_eq!(generated.name(), PROVIDER_PATH);
        assert_eq!(
            target.source_location().unwrap(),
            generated
                .span(Span::new(start, start + "number".len()))
                .unwrap()
        );
    }
}

struct TestProject(PathBuf);

impl TestProject {
    fn new() -> Self {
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
fn explicit_project_refresh_failure_preserves_read_only_sources_and_dirty_overlay() {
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
        .definition_at(file, offset)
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
            .definition_at(file, offset)
            .unwrap()
            .source_location(),
        Some(location)
    );

    publish(&directory, Vec::new()).unwrap();
    assert!(workspace.refresh_declarations(&cancel).unwrap());
    assert_eq!(workspace.sources().file_id(&name), None);
    assert!(
        workspace
            .change(&name, "edited export".into())
            .unwrap_err()
            .contains("read-only")
    );
    workspace.close(&name).unwrap();
    assert_eq!(workspace.sources().file_id(&name), None);
    let refreshed = workspace.analyze(&cancel).unwrap();
    assert_eq!(refreshed.source(file).unwrap().text(), edited);
    assert!(refreshed.queries().definition_at(file, offset).is_none());
    assert!(
        refreshed
            .file(file)
            .unwrap()
            .result()
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.to_string().contains("game::api::number"))
    );
    assert_eq!(old.source(location.file).unwrap().name(), name);
    old.check_program(file, &cancel).unwrap();
}

#[test]
fn opening_before_the_watcher_validates_the_export_and_retains_context_snapshots() {
    let root = TestProject::new();
    fs::write(root.0.join("Kagari.toml"), PROJECT_MANIFEST).unwrap();
    fs::write(root.0.join("main.kgr"), DISK).unwrap();
    let cancel = CancellationToken::default();
    let mut workspace = EditorWorkspace::from_disk(&root.0, &cancel).unwrap();
    let user = workspace.sources().file_id("main.kgr").unwrap();
    let offset = DISK.find("number()").unwrap();
    let missing = workspace.analyze(&cancel).unwrap();
    assert!(missing.queries().definition_at(user, offset).is_none());

    let directory = root.0.join(DEFAULT_DIRECTORY);
    fs::create_dir_all(&directory).unwrap();
    let invalid = directory.join("%67ame.kgr");
    fs::write(&invalid, NUMBER).unwrap();
    let before = workspace.sources().snapshot().revision();
    let invalid_name = invalid.to_str().unwrap();
    assert!(
        workspace
            .open(invalid_name, NUMBER.into())
            .unwrap_err()
            .contains("noncanonical")
    );
    assert_eq!(workspace.sources().file_id(invalid_name), None);
    assert_eq!(workspace.sources().snapshot().revision(), before);
    fs::remove_file(invalid).unwrap();

    let name = directory.join("simulation/api.kgr");
    let name = name.to_str().unwrap();
    assert!(!workspace.contains_declaration_path(&format!("{DEFAULT_DIRECTORY}-sibling/api.kgr")));
    assert!(
        workspace
            .open(name, NUMBER.into())
            .unwrap_err()
            .contains("not in the declaration tree")
    );
    assert_eq!(workspace.sources().file_id(name), None);

    publish(&directory, vec![(provider_module(), NUMBER.into())]).unwrap();
    assert!(
        workspace
            .open(name, "edited".into())
            .unwrap_err()
            .contains("read-only")
    );
    // A rejected didOpen must not consume the change a pending watcher will report.
    assert_eq!(workspace.sources().snapshot().revision(), before);
    assert_eq!(workspace.sources().file_id(name), None);
    let opened = workspace.open(name, NUMBER.into()).unwrap();
    assert!(!workspace.is_editable_buffer(name));
    assert!(
        workspace
            .change(name, "edited".into())
            .unwrap_err()
            .contains("read-only")
    );
    let first = workspace.analyze_files([user], &cancel).unwrap();
    let old = ContextAnalysis::common_definition(&first, user, offset).unwrap();
    assert_eq!(old.file, opened);
    workspace.close(name).unwrap();

    // didOpen can also beat the watcher when the same physical file was rewritten.
    let updated = format!("{ADDED}{NUMBER}");
    fs::write(name, &updated).unwrap();
    assert_eq!(workspace.open(name, updated.clone()).unwrap(), opened);
    let current = workspace.analyze_files([user], &cancel).unwrap();
    let new = ContextAnalysis::common_definition(&current, user, offset).unwrap();
    assert_eq!(new.file, opened);
    assert_ne!(old.revision, new.revision);
    let file = current[0].snapshot.source(opened).unwrap();
    assert_eq!(file.module_identity(), &provider_module());
    assert_eq!(file.text(), updated);
    assert_eq!(first[0].snapshot.source(opened).unwrap().text(), NUMBER);
    assert!(missing.source(opened).is_none());
    assert!(!workspace.refresh_watched_declarations(&cancel).unwrap());

    workspace.close(name).unwrap();
    fs::write(name, ADDED).unwrap();
    assert!(
        workspace
            .open(name, "edited".into())
            .unwrap_err()
            .contains("read-only")
    );
    assert_eq!(
        workspace
            .sources()
            .snapshot()
            .file(opened)
            .unwrap()
            .revision(),
        new.revision
    );
    assert!(workspace.refresh_watched_declarations(&cancel).unwrap());
    let after_watch = workspace.analyze_files([user], &cancel).unwrap();
    assert!(
        after_watch[0]
            .snapshot
            .file(user)
            .unwrap()
            .result()
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.to_string().contains("game::api::number"))
    );
}
