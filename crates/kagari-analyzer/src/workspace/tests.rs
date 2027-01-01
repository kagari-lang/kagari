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
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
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
            let temp = env::temp_dir();
            #[cfg(unix)]
            let temp = temp.canonicalize().expect("physical temp directory");
            let directory = temp.join(format!(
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

#[test]
fn standalone_publications_preserve_overlays_and_isolate_queries() {
    use crate::ide::{hover::hover_at, signature::signature_help_at};
    const PLUGIN: &str = include_str!("../../tests/fixtures/lsp/standalone-plugin.kgr");
    const APP: &str = include_str!("../../tests/fixtures/lsp/standalone-app.kgr");
    let project = TestProject::new();
    let cancel = CancellationToken::default();
    let export = |name: &str, result: &str| {
        let dir = project.0.join(name).join(".kagari-host/declarations");
        let owner = ModuleIdentity::new("app", Vec::<String>::new()).unwrap();
        profile::publish(
            &dir,
            vec![(
                owner,
                APP.replace("-> i32", &format!("-> {result}"))
                    .replace("value: i32", &format!("value: {result}")),
            )],
            &[],
            None,
        )
        .unwrap();
        dir
    };
    let a = export("a", "i32");
    let b = export("b", "bool");
    let mut editor = EditorWorkspace::from_disk(&project.0, &cancel).unwrap();
    let left = editor.open("a/plugin.kgr", PLUGIN.into()).unwrap();
    let right = editor
        .open("b/plugin.kgr", PLUGIN.replace("i32", "bool"))
        .unwrap();
    let contexts = editor.analyze_files([left, right], &cancel).unwrap();
    assert_eq!(contexts.len(), 2);
    assert!(editor.analyze(&cancel).is_err());
    for (id, dir, ty) in [(left, &a, "i32"), (right, &b, "bool")] {
        let view = &contexts
            .iter()
            .find(|c| c.files.contains(&id))
            .unwrap()
            .snapshot;
        view.check_program(id, &cancel).unwrap();
        let snapshot = view.physical_sources();
        let scope = snapshot
            .packages()
            .scope(snapshot.file(id).unwrap().module_identity().package())
            .unwrap();
        assert_eq!(scope.dependency_aliases["app"].as_str(), "app");
        assert!(scope.prelude.is_none() && !scope.dependency_aliases.contains_key("std"));
        let text = view.source(id).unwrap().text();
        let call = text.find("read(42)").unwrap();
        let target = ContextAnalysis::common_definition(&contexts, id, call, &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(
            view.source(target.file).unwrap().name(),
            normalize_source_name(dir.join("app.kgr").to_str().unwrap()).unwrap()
        );
        let hover = hover_at(view, id, call, &cancel).unwrap().unwrap();
        assert!(hover.markdown.contains(&format!("-> {ty}")));
        let help = signature_help_at(view, id, call + 5, &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(help.label, format!("fn read(index: i32) -> {ty}"));
        let list = view
            .queries()
            .completion(id, 11, None, Default::default(), &cancel)
            .unwrap()
            .unwrap();
        assert!(
            list.candidates.iter().any(|item| item.label == "read"
                && item.origin.is_some_and(|site| site.file == target.file))
        );
    }
    assert!(
        editor
            .open(a.join("app.kgr").to_str().unwrap(), "forged".into())
            .is_err()
    );
    let sibling = editor.open("a/sibling.kgr", String::new()).unwrap();
    fs::remove_file(profile::path(&a)).unwrap();
    assert!(editor.refresh_declarations(&cancel).unwrap());
    let failure = editor.analyze_files([left, right], &cancel).err().unwrap();
    assert!(failure.contains("std-profile.toml"), "{failure}");
    editor.analyze_files([right], &cancel).unwrap()[0]
        .snapshot
        .check_program(right, &cancel)
        .unwrap();
    let diagnostics = editor
        .file_diagnostics([left, sibling, right], &cancel)
        .unwrap();
    assert_eq!(diagnostics.len(), 3);
    let [left_reason, sibling_reason] = [left, sibling].map(|file| {
        let [diagnostic] = diagnostics[&file].as_slice() else {
            panic!("expected one publication error for {file:?}");
        };
        assert_eq!(diagnostic.kind.code(), "E0407");
        let DiagnosticKind::UnavailableHostDeclarations { reason } = &diagnostic.kind else {
            panic!("unexpected diagnostic: {diagnostic:?}");
        };
        assert_eq!(&**reason, failure);
        reason
    });
    assert!(Arc::ptr_eq(left_reason, sibling_reason));
    assert!(diagnostics[&right].is_empty());

    editor
        .change(
            "b/plugin.kgr",
            PLUGIN.replace("i32", "bool").replace("read(42)", "read()"),
        )
        .unwrap();
    let batch = editor.file_diagnostics([left, right], &cancel).unwrap();
    assert_eq!(batch.len(), 2);
    assert_eq!(batch[&left], diagnostics[&left]);
    assert!(
        matches!(
            batch[&right].as_slice(),
            [Diagnostic {
                kind: DiagnosticKind::CallArityMismatch {
                    expected: 1,
                    found: 0,
                    ..
                },
                ..
            }]
        ),
        "{:?}",
        batch[&right]
    );

    let cancelled = CancellationToken::default();
    cancelled.cancel();
    let error = editor.file_diagnostics([left], &cancelled).unwrap_err();
    assert!(error.contains("cancelled"), "{error}");

    export("a", "bool");
    editor.refresh_watched_declarations(&cancel).unwrap();
    let now = editor.analyze_files([left], &cancel).unwrap();
    assert_eq!(now[0].snapshot.source(left).unwrap().text(), PLUGIN);
    assert!(now[0].snapshot.check_program(left, &cancel).is_err());
    contexts
        .iter()
        .find(|c| c.files.contains(&left))
        .unwrap()
        .snapshot
        .check_program(left, &cancel)
        .unwrap();
}

#[test]
fn standalone_capture_shares_only_the_parent_search_until_refresh() {
    use super::standalone::{Bases, Standalone, WatchKind};

    let project = TestProject::new();
    let root = &project.0;
    let declarations = root.join(".kagari-host/declarations");
    profile::publish(&declarations, Vec::new(), &[], None).unwrap();
    let manifest = root.join("Kagari.toml");
    let first = root.join("first.kgr");
    let second = root.join("second.kgr");
    let invalid = root.join("directory.kgr");
    fs::create_dir(&invalid).unwrap();
    let names = [&first, &second, &invalid].map(|p| p.to_str().unwrap());
    let cancel = CancellationToken::default();
    // Change the search result between siblings without changing either source route.
    let changing = names.into_iter().inspect(|&name| {
        if name == names[1] {
            fs::write(&manifest, "").unwrap();
        }
    });
    let captured = Standalone::capture(changing, Some(root), &mut Bases::new(), &cancel).unwrap();
    for name in &names[..2] {
        assert_eq!(captured.selection(name), Some(declarations.as_path()));
        assert!(captured.can_read_base(name));
    }
    assert!(!captured.can_read_base(names[2]));
    assert!(matches!(
        captured.watches.get(&invalid),
        Some(WatchKind::Entry)
    ));
    assert!(captured.observes(&manifest));
    assert!(captured.observes(&profile::path(&declarations)));

    let refreshed =
        Standalone::capture(names.into_iter(), Some(root), &mut Bases::new(), &cancel).unwrap();
    assert_eq!(refreshed.selection(names[1]), None);
    assert!(!refreshed.can_read_base(names[2]));
}

#[test]
fn standalone_search_stops_at_folder_or_manifest_and_limits_depth() {
    let project = TestProject::new();
    let dir = project.0.join(".kagari-host/declarations");
    profile::publish(&dir, Vec::new(), &[], None).unwrap();
    let inner = project.0.join("inner");
    fs::create_dir(&inner).unwrap();
    let cancel = CancellationToken::default();
    let mut workspace = EditorWorkspace::from_disk(&inner, &cancel).unwrap();
    let file = workspace.open("draft.kgr", String::new()).unwrap();
    let standard = |editor: &mut EditorWorkspace, id| {
        let view = editor.analyze_files([id], &cancel).unwrap();
        let physical = view[0].snapshot.physical_sources();
        let owner = physical.file(id).unwrap().module_identity().package();
        physical
            .packages()
            .scope(owner)
            .is_some_and(|scope| scope.dependency_aliases.contains_key("std"))
    };
    assert!(standard(&mut workspace, file));
    let mut workspace = EditorWorkspace::from_disk(&project.0, &cancel).unwrap();
    let file = workspace.open("inner/draft.kgr", String::new()).unwrap();
    assert!(!standard(&mut workspace, file));
    assert!(workspace.contains_declaration_path(".kagari-host/declarations/app.kgr"));
    assert!(workspace.contains_declaration_path("inner/.kagari-host/std-profile.toml"));
    assert!(!workspace.contains_declaration_path("inner/Kagari.toml"));
    let remote = workspace
        .open("remote://editor/inner/draft.kgr", String::new())
        .unwrap();
    assert!(standard(&mut workspace, remote));
    let host = inner.join(".kagari-host");
    fs::write(&host, "not a publication").unwrap();
    assert!(workspace.refresh_declarations(&cancel).unwrap());
    assert!(workspace.analyze_files([file], &cancel).is_err());
    assert!(standard(&mut workspace, remote));
    fs::write(inner.join("Kagari.toml"), "[invalid").unwrap();
    assert!(workspace.refresh_declarations(&cancel).unwrap());
    assert!(standard(&mut workspace, file));
    let deep = workspace
        .open(&format!("{}draft.kgr", "d/".repeat(64)), String::new())
        .unwrap();
    let error = workspace.analyze_files([deep], &cancel).err().unwrap();
    assert!(error.contains("exceeds 64 ancestors"), "{error}");
    let last = workspace
        .open(&format!("{}draft.kgr", "d/".repeat(63)), String::new())
        .unwrap();
    assert!(!standard(&mut workspace, last));
}

#[cfg(any(unix, windows))]
#[test]
fn standalone_rejects_linked_publications_and_source_ancestors() {
    let project = TestProject::new();
    let cancel = CancellationToken::default();
    let outside = project.0.join("outside");
    profile::publish(&outside.join("declarations"), Vec::new(), &[], None).unwrap();
    for name in [".kagari-host", "redirect"] {
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, project.0.join(name)).unwrap();
        #[cfg(windows)]
        {
            let link = process::Command::new("cmd.exe")
                .args(["/D", "/C", "mklink", "/J", name, "outside"])
                .current_dir(&project.0)
                .output()
                .unwrap();
            assert!(link.status.success(), "{link:?}");
        }
    }
    let mut workspace = EditorWorkspace::from_disk(&project.0, &cancel).unwrap();
    let file = workspace.open("draft.kgr", String::new()).unwrap();
    let error = workspace.analyze_files([file], &cancel).err().unwrap();
    assert!(error.contains("links and reparse points"), "{error}");
    let error = workspace
        .open("redirect/draft.kgr", String::new())
        .unwrap_err();
    assert!(error.contains("links and reparse points"), "{error}");
}

#[test]
fn explicit_manifest_export_at_standalone_path_accepts_editor_overlays() {
    let root = TestProject::new();
    fs::write(
        root.0.join("Kagari.toml"),
        format!("declarations_dir = '.kagari-host/declarations'\n{PROJECT_MANIFEST}"),
    )
    .unwrap();
    fs::write(root.0.join("main.kgr"), DISK).unwrap();
    let directory = root.0.join(".kagari-host/declarations");
    publish(&directory, vec![(provider_module(), NUMBER.into())]).unwrap();
    let cancel = CancellationToken::default();
    let mut workspace = EditorWorkspace::from_disk(&root.0, &cancel).unwrap();
    let name = ".kagari-host/declarations/simulation/api.kgr";
    let id = workspace.open(name, UPDATED.into()).unwrap();
    workspace.refresh_declarations(&cancel).unwrap();
    assert_eq!(
        workspace
            .analyze(&cancel)
            .unwrap()
            .source(id)
            .unwrap()
            .text(),
        UPDATED
    );
    workspace.close(name).unwrap();
    assert_eq!(
        workspace
            .analyze(&cancel)
            .unwrap()
            .source(id)
            .unwrap()
            .text(),
        NUMBER
    );
}
