use super::EditorWorkspace;
use crate::{AnalyzerQueries, query_tests::standard_documents, workspace::ContextAnalysis};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use kagari_core_source::{ALLOC_PACKAGE_ID, CORE_PACKAGE_ID, include_foundation, packaged_modules};
use kagari_hir::host_declarations::Evidence;
use kagari_package::{filesystem::FilesystemSources, project::ProjectInputs};
use kagari_sema::db::ProjectView;
use kagari_source::{
    declaration_tree::publish, diagnostic::DiagnosticKind, source_database::SourceDatabase,
};
use kagari_std_source::{LIBRARY, OUTPUT, STD_PACKAGE_ID};
use kagari_types::ty::TyKind;
use std::{
    env, fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    process,
    sync::Arc,
    time::Instant,
};

struct TestProject(PathBuf);

impl TestProject {
    fn new() -> Self {
        let temp = env::temp_dir();
        #[cfg(unix)]
        let temp = temp.canonicalize().expect("physical temp directory");
        for index in 0.. {
            let path = temp.join(format!(
                "kagari-declaration-imports-{}-{index}",
                process::id()
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create project fixture: {error}"),
            }
        }
        unreachable!()
    }
}

impl Drop for TestProject {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn disk_projection_reuses_all_unchanged_sources_in_a_200_file_project() {
    const AUTHORED_FILES: usize = 200;
    let project = TestProject::new();
    let root = &project.0;
    fs::write(
        root.join("Kagari.toml"),
        "[package]\nname = 'projection'\nversion = '1.0.0'\nroot = 'root.kgr'\n",
    )
    .unwrap();
    let mut declarations = String::new();
    for file in 1..AUTHORED_FILES {
        declarations.push_str(&format!("mod child_{file};\n"));
        fs::write(
            root.join(format!("child_{file}.kgr")),
            "pub fn value() -> i32 { 1 }\n",
        )
        .unwrap();
    }
    fs::write(root.join("root.kgr"), declarations).unwrap();
    let cancel = CancellationToken::default();
    let mut workspace = EditorWorkspace::from_disk(root, &cancel).unwrap();
    let leaf = root.join("child_1.kgr");
    let leaf = leaf.to_str().unwrap();
    let edited = workspace
        .open(leaf, "pub fn value() -> i32 { 1 }\n".into())
        .unwrap();
    let started = Instant::now();
    let cold = workspace.analyze(&cancel).unwrap();
    let cold_elapsed = started.elapsed();
    let first = workspace.analysis.source_cache_stats();
    workspace
        .change(leaf, "pub fn value() -> i32 { 2 }\n".into())
        .unwrap();
    let started = Instant::now();
    let warm = workspace.analyze(&cancel).unwrap();
    let warm_elapsed = started.elapsed();
    let second = workspace.analysis.source_cache_stats();

    let input = cold.physical_sources();
    let current = warm.physical_sources();
    let total = input.files().count();
    let physical = workspace.sources().snapshot();
    assert_eq!(physical.files().count(), AUTHORED_FILES);
    assert!(total > AUTHORED_FILES);
    assert_eq!(current.files().count(), total);
    assert_eq!(first.misses, total);
    assert_eq!(first.hits, 0);
    assert_eq!(first.evictions, 0);
    assert_eq!(second.misses - first.misses, 1);
    assert_eq!(second.hits - first.hits, total - 1);
    assert_eq!(second.evictions - first.evictions, 0);
    for old in input.files() {
        let new = current.file(old.id()).unwrap();
        assert_eq!(Arc::ptr_eq(old, new), old.id() != edited, "{}", old.name());
        if let Some(raw) = physical.file(old.id()) {
            assert_ne!(raw.module_identity(), new.module_identity());
        }
    }
    println!(
        "DiskProject projection and semantic preparation ({total} inputs): cold {cold_elapsed:?}, edited {warm_elapsed:?}, edited cache {}/{total} hits",
        total - 1
    );
}

#[test]
fn editor_stdlib_follows_the_published_prelude_across_rescans() {
    let project = TestProject::new();
    let root = &project.0;
    let caller_path = root.join("main.kgr");
    let caller = include_str!("../../../tests/fixtures/standard-disk.kgr");
    let call = caller.find("len()").unwrap();
    let manifest_path = root.join("Kagari.toml");
    let manifest = "declarations_dir = 'editor-api'\n\
        [package]\nname = 'client'\nversion = '1.0.0'\nroot = 'main.kgr'\n";
    fs::write(&caller_path, caller).unwrap();
    fs::write(&manifest_path, manifest).unwrap();
    let exports = root.join("editor-api");
    let prelude = LIBRARY.offered_preludes().next().unwrap().unwrap();
    let unrelated = ModuleIdentity::new("other-api", prelude.segments()).unwrap();
    let unrelated_text = include_str!("../../../tests/fixtures/native-number.kgr");
    let updated_text = include_str!("../../../tests/fixtures/native-number-updated.kgr");
    let prelude_text = standard_documents()
        .iter()
        .find(|file| file.module_identity() == &prelude)
        .unwrap()
        .text();
    let mut documents: Vec<_> = standard_documents()
        .iter()
        .filter(|file| file.module_identity() != &prelude)
        .map(|file| (file.module_identity().clone(), file.text().to_owned()))
        .collect();
    documents.push((unrelated.clone(), unrelated_text.into()));
    publish(&exports, documents.clone()).unwrap();
    let cancel = CancellationToken::default();
    let mut workspace = EditorWorkspace::from_disk(root, &cancel).unwrap();
    let caller_path = caller_path.to_str().unwrap();
    let draft = format!("{caller}// unsaved client text\n");
    let file = workspace.open(caller_path, draft.clone()).unwrap();
    let assert_missing_prelude_name = |snapshot: &ProjectView| {
        let diagnostics = snapshot
            .module(file)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics();
        assert!(
            diagnostics.iter().any(|diagnostic| matches!(
                &diagnostic.kind,
                DiagnosticKind::UnknownType { type_name, function_name, .. }
                    if type_name == "String" && function_name == "accept_label"
            )),
            "{diagnostics:?}"
        );
        assert!(snapshot.check_program(file, &cancel).is_err());
    };
    let without_prelude = workspace.analyze(&cancel).unwrap();
    let physical = without_prelude.physical_sources();
    let client = physical.file(file).unwrap().module_identity().package();
    let client_scope = physical.packages().scope(client).unwrap();
    let fingerprint = client_scope.selection_fingerprint.unwrap();
    assert!(client_scope.prelude.is_none());
    assert_eq!(&client_scope.dependency_aliases["std"], prelude.package());
    assert!(physical.module(&prelude).is_none());
    assert_eq!(physical.module(&unrelated).unwrap().text(), unrelated_text);
    assert_missing_prelude_name(&without_prelude);

    documents.push((prelude.clone(), prelude_text.into()));
    publish(&exports, documents.clone()).unwrap();
    assert!(workspace.refresh_watched_declarations(&cancel).unwrap());
    let snapshot = workspace.analyze(&cancel).unwrap();
    snapshot.check_program(file, &cancel).unwrap();
    let selected_scope = snapshot
        .physical_sources()
        .packages()
        .scope(client)
        .unwrap();
    assert_eq!(selected_scope.prelude.as_ref(), Some(&prelude));
    assert_eq!(selected_scope.selection_fingerprint, Some(fingerprint));
    for owner in [
        prelude.package(),
        unrelated.package(),
        packaged_modules()[0].module_identity().package(),
    ] {
        let scope = snapshot.physical_sources().packages().scope(owner).unwrap();
        assert!(scope.prelude.is_none(), "{owner:?}");
        assert!(!scope.dependency_aliases.contains_key("std"), "{owner:?}");
    }

    let target = snapshot
        .queries()
        .definition_at(file, call, &Default::default())
        .unwrap()
        .unwrap();
    let span = target.source_location().unwrap();
    let source = snapshot.source(span.file).unwrap();
    assert_eq!(source.name(), "kagari-core:///core/array.kgr");
    let range = source.local_range(span).unwrap();
    assert_eq!(&source.text()[range.start..range.end], "len");
    assert_eq!(
        snapshot
            .queries()
            .documentation_at(file, call, &Default::default())
            .unwrap()
            .unwrap()
            .declaration
            .id,
        target.id
    );

    let scratch = workspace.open("scratch.kgr", draft.clone()).unwrap();
    let contexts = workspace.analyze_files([scratch], &cancel).unwrap();
    assert!(contexts[0].selection.is_none());
    contexts[0]
        .snapshot
        .check_program(scratch, &cancel)
        .unwrap();

    let core = &packaged_modules()[0];
    let revision = workspace.sources().snapshot().revision();
    for (module, text) in [
        (core.module_identity().clone(), core.text()),
        (
            ModuleIdentity::new(CORE_PACKAGE_ID, ["extra"]).unwrap(),
            unrelated_text,
        ),
        (
            ModuleIdentity::new(ALLOC_PACKAGE_ID, ["extra"]).unwrap(),
            unrelated_text,
        ),
    ] {
        // An accepted replacement would also retire the published prelude.
        let mut rejected = documents.clone();
        rejected.retain(|(module, _)| module != &prelude);
        let error_message = format!(
            "export uses reserved bundled package {}",
            module.package().as_str()
        );
        rejected.push((module, text.into()));
        publish(&exports, rejected).unwrap();
        let error = workspace.refresh_declarations(&cancel).unwrap_err();
        assert!(error.contains(&error_message), "{error}");
        assert_eq!(workspace.sources().snapshot().revision(), revision);
        let retained = workspace.analyze(&cancel).unwrap();
        let retained_sources = retained.physical_sources();
        assert_eq!(
            retained_sources.module(&prelude).unwrap().text(),
            prelude_text
        );
        assert_eq!(
            retained_sources.packages().scope(client).unwrap(),
            selected_scope
        );
        retained.check_program(file, &cancel).unwrap();
    }
    publish(&exports, documents).unwrap();

    let prelude_file = snapshot
        .physical_sources()
        .module(&prelude)
        .unwrap()
        .clone();
    let prelude_draft = format!("{}\n// unsaved prelude text\n", prelude_file.text());
    assert_eq!(
        workspace
            .open(prelude_file.name(), prelude_draft.clone())
            .unwrap(),
        prelude_file.id()
    );
    fs::remove_file(prelude_file.name()).unwrap();
    let revision = workspace.sources().snapshot().revision();
    // Retiring the base is observable even though its open buffer still has the same bytes.
    assert!(workspace.refresh_watched_declarations(&cancel).unwrap());
    assert_eq!(workspace.sources().snapshot().revision(), revision);
    let contexts = workspace.analyze_files([file], &cancel).unwrap();
    let absent = &contexts[0].snapshot;
    let absent_sources = absent.physical_sources();
    assert!(
        absent_sources
            .packages()
            .scope(client)
            .unwrap()
            .prelude
            .is_none()
    );
    assert_eq!(
        absent.source(prelude_file.id()).unwrap().text(),
        prelude_draft
    );
    assert_missing_prelude_name(absent);

    let unrelated_file = absent_sources.module(&unrelated).unwrap();
    let evidence = Evidence::capture(unrelated_file, absent_sources.packages(), &cancel).unwrap();
    fs::write(unrelated_file.name(), evidence.header() + unrelated_text).unwrap();
    assert!(workspace.refresh_watched_declarations(&cancel).unwrap());
    let overlay = workspace
        .open(unrelated_file.name(), updated_text.into())
        .unwrap();
    fs::remove_file(unrelated_file.name()).unwrap();
    // An overlay remains visible while its published base is being replaced.
    // The invalid draft only blocks views that can reach this provider.
    let stale = workspace.refresh_watched_declarations(&cancel).unwrap_err();
    assert!(
        stale.contains("stale Host declaration other-api"),
        "{stale}"
    );
    assert_eq!(
        workspace.analyze_files([overlay], &cancel).err().unwrap(),
        stale
    );
    let current = workspace.analyze_files([file], &cancel).unwrap();
    assert_missing_prelude_name(&current[0].snapshot);

    fs::write(unrelated_file.name(), updated_text).unwrap();
    assert!(workspace.refresh_watched_declarations(&cancel).unwrap());
    workspace.close(unrelated_file.name()).unwrap();
    let partial = workspace.analyze(&cancel).unwrap();
    assert_eq!(
        partial.source(unrelated_file.id()).unwrap().text(),
        updated_text
    );
    assert!(
        partial
            .physical_sources()
            .packages()
            .scope(client)
            .unwrap()
            .prelude
            .is_none()
    );
    assert_missing_prelude_name(&partial);

    fs::write(prelude_file.name(), prelude_text).unwrap();
    // Republishing restores the prelude even when the effective source bytes are unchanged.
    let revision = workspace.sources().snapshot().revision();
    assert!(workspace.refresh_watched_declarations(&cancel).unwrap());
    assert_eq!(workspace.sources().snapshot().revision(), revision);
    let restored = workspace.analyze(&cancel).unwrap();
    restored.check_program(file, &cancel).unwrap();
    assert_eq!(restored.source(file).unwrap().text(), draft);
    assert_eq!(
        restored.source(prelude_file.id()).unwrap().text(),
        prelude_draft
    );
    assert_eq!(
        restored
            .queries()
            .definition_at(file, call, &Default::default())
            .unwrap(),
        Some(target.clone())
    );
    let contexts = workspace.analyze_files([file], &cancel).unwrap();
    contexts[0].snapshot.check_program(file, &cancel).unwrap();
    assert_eq!(
        ContextAnalysis::common_definition(&contexts, file, call, &Default::default()).unwrap(),
        Some(span)
    );
    assert!(!workspace.refresh_declarations(&cancel).unwrap());
    assert_eq!(
        snapshot
            .queries()
            .definition_at(file, call, &Default::default())
            .unwrap(),
        Some(target)
    );
}

#[test]
fn a_project_owned_export_path_does_not_select_the_standard_prelude() {
    let project = TestProject::new();
    let directory = project.0.join("editor-api");
    let prelude = LIBRARY.offered_preludes().next().unwrap().unwrap();
    let text = include_str!("../../../tests/fixtures/native-number.kgr");
    publish(&directory, vec![(prelude.clone(), text.into())]).unwrap();
    let root = "editor-api/kagari-std/prelude.kgr";
    fs::write(
        project.0.join("Kagari.toml"),
        format!(
            "declarations_dir = 'editor-api'\n[package]\nname = 'client'\nversion = '1.0.0'\nroot = '{root}'\n"
        ),
    )
    .unwrap();
    let cancel = CancellationToken::default();
    let mut workspace = EditorWorkspace::from_disk(&project.0, &cancel).unwrap();
    let file = workspace.sources().file_id(root).unwrap();
    let contexts = workspace.analyze_files([file], &cancel).unwrap();
    let [context] = contexts.as_slice() else {
        panic!("the shared path belongs to the local selection");
    };
    let package = context.selection.as_ref().unwrap().family.package_id();
    let source = context.snapshot.physical_sources();
    let local = source.file(file).unwrap();
    assert_eq!(local.text(), text);
    assert_eq!(local.module_identity().package(), &package);
    assert!(source.module(&prelude).is_none());
    assert!(source.packages().scope(&package).unwrap().prelude.is_none());
}

#[test]
fn disjoint_members_navigate_to_their_selected_rules() {
    let project = TestProject::new();
    let root = project.0.join("workspace");
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("Kagari.toml"),
        "[workspace]\nmembers = ['game', 'tools']\n",
    )
    .unwrap();
    let caller = "use rules::check;\npub fn run() { check(); }\n";
    let shared_path = project.0.join("rules.kgr");
    let shared = "use backend::verify;\npub fn check() { run(); }\nfn run() { verify(); }\n";
    fs::write(&shared_path, shared).unwrap();

    let members = [("game", 1), ("tools", 2)];
    for (member, version) in members {
        let rules = project.0.join(format!("v{version}"));
        fs::create_dir(&rules).unwrap();
        fs::write(rules.join("Kagari.toml"), format!("[package]\nname = 'rules'\nversion = '{version}.0.0'\nroot = '../rules.kgr'\n[dependencies]\nbackend = {{ path = 'backend' }}\n")).unwrap();
        let backend = rules.join("backend");
        fs::create_dir(&backend).unwrap();
        fs::write(
            backend.join("Kagari.toml"),
            format!("[package]\nname = 'backend'\nversion = '{version}.0.0'\nroot = 'lib.kgr'\n"),
        )
        .unwrap();
        fs::write(backend.join("lib.kgr"), "pub fn verify() {}\n").unwrap();
        let directory = root.join(member);
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join("Kagari.toml"), format!("[package]\nname = '{member}'\nversion = '1.0.0'\nroot = 'main.kgr'\n[dependencies]\nrules = {{ path = '../../v{version}', version = '={version}.0.0' }}\n")).unwrap();
        fs::write(directory.join("main.kgr"), caller).unwrap();
    }

    let cancel = CancellationToken::default();
    let volume = root.ancestors().last().unwrap();
    let inputs = FilesystemSources::new(volume).unwrap();
    let directory = root
        .strip_prefix(volume)
        .unwrap()
        .to_str()
        .unwrap()
        .replace('\\', "/");
    let compiler = ProjectInputs::load(&inputs, &directory, &Default::default(), &cancel).unwrap();
    let mut workspace = EditorWorkspace::from_disk(&root, &cancel).unwrap();
    let name = shared_path.to_str().unwrap();
    let id = workspace.sources().file_id(name).unwrap();
    let edited = format!("// unsaved\n{shared}");
    assert_eq!(workspace.open(name, edited.clone()).unwrap(), id);
    let overlay = workspace.sources().snapshot();
    let contexts = workspace.analyze_files([id], &cancel).unwrap();
    assert_eq!(contexts.len(), 2);
    assert_ne!(
        contexts[0].selection.as_ref().unwrap().family,
        contexts[1].selection.as_ref().unwrap().family
    );
    assert!(
        ContextAnalysis::common_definition(
            &contexts,
            id,
            edited.find("verify()").unwrap(),
            &Default::default()
        )
        .unwrap()
        .is_none()
    );
    let common = ContextAnalysis::common_definition(
        &contexts,
        id,
        edited.find("run()").unwrap(),
        &Default::default(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(common.file, id);
    assert_eq!(common.range.start, edited.rfind("run()").unwrap());
    assert_ne!(
        contexts[0]
            .snapshot
            .module(id)
            .unwrap()
            .declarations()
            .analysis_id(),
        contexts[1]
            .snapshot
            .module(id)
            .unwrap()
            .declarations()
            .analysis_id()
    );
    let definition_file = |snapshot: &ProjectView, file, offset| {
        snapshot
            .queries()
            .definition_at(file, offset, &Default::default())
            .unwrap()
            .unwrap()
            .source_location()
            .unwrap()
            .file
    };
    let mut selection_fingerprints = Vec::new();
    let mut sources = SourceDatabase::new(root.to_str().unwrap()).unwrap();
    for (member, version) in members {
        let program = &compiler.programs()[member];
        let packages = program.packages();
        let rules_selection = &packages[program.root()].dependencies()["rules"];
        assert_eq!(
            rules_selection.version.to_string(),
            format!("{version}.0.0")
        );
        let rules_package = rules_selection.family.package_id();
        let backend_package = packages[rules_selection].dependencies()["backend"]
            .family
            .package_id();
        let source = program.source_snapshot(&mut sources, &cancel).unwrap();
        let expected = source
            .packages()
            .scope(&rules_package)
            .unwrap()
            .selection_fingerprint
            .unwrap();
        selection_fingerprints.push(expected);
        let user = workspace
            .sources()
            .file_id(&format!("{member}/main.kgr"))
            .unwrap();
        let entries = workspace.analyze_files([user], &cancel).unwrap();
        let [entry] = entries.as_slice() else {
            panic!("member must have one selection")
        };
        entry.snapshot.check_program(user, &cancel).unwrap();
        let source = include_foundation(source, &cancel).unwrap();
        assert_eq!(
            entry.snapshot.physical_sources().packages(),
            source.packages()
        );
        assert_eq!(
            definition_file(&entry.snapshot, user, caller.find("check()").unwrap()),
            id
        );
        let direct = contexts
            .iter()
            .find(|context| context.selection.as_ref() == Some(rules_selection))
            .unwrap();
        for snapshot in [&entry.snapshot, &direct.snapshot] {
            let rules = snapshot.source(id).unwrap();
            assert_eq!(rules.module_identity().package(), &rules_package);
            let scope = snapshot
                .physical_sources()
                .packages()
                .scope(&rules_package)
                .unwrap();
            assert_eq!(scope.selection_fingerprint, Some(expected));
            assert_eq!(rules.text(), edited);
            assert_eq!(rules.revision(), overlay.file(id).unwrap().revision());
            let backend = snapshot
                .source(definition_file(
                    snapshot,
                    id,
                    edited.find("verify()").unwrap(),
                ))
                .unwrap();
            assert_eq!(backend.module_identity().package(), &backend_package);
            assert_eq!(
                Path::new(backend.name()),
                project.0.join(format!("v{version}/backend/lib.kgr"))
            );
        }
    }
    assert_ne!(selection_fingerprints[0], selection_fingerprints[1]);
    workspace.close(name).unwrap();
    for context in workspace.analyze_files([id], &cancel).unwrap() {
        assert_eq!(context.snapshot.source(id).unwrap().text(), shared);
    }
    for retained in contexts {
        assert_eq!(retained.snapshot.source(id).unwrap().text(), edited);
    }

    // Distinct owners can share physical text only in disjoint analysis contexts.
    let game = root.join("game/Kagari.toml");
    let manifest = fs::read_to_string(&game).unwrap();
    fs::write(game, format!("{manifest}tools = {{ path = '../tools' }}\n")).unwrap();
    let error = EditorWorkspace::from_disk(&root, &cancel)
        .err()
        .expect("one context cannot bind the shared file to both rules owners");
    assert!(
        error.contains("physical source shared by") && error.contains("in one analysis context"),
        "{error}"
    );
}

#[test]
fn project_scopes_generated_impl_imports_to_present_packages() {
    let project = TestProject::new();
    let directory = project.0.join("declarations");
    let manifest_path = project.0.join("Kagari.toml");
    let player = ModuleIdentity::new("acme/game%api", ["player"]).unwrap();
    let health = ModuleIdentity::new("health_api", ["traits"]).unwrap();
    let alias = health.package().as_str();
    let manifest = format!(
        "declarations_dir = 'declarations'\n\
         [package]\nname = 'project'\nversion = '1.0.0'\nroot = 'main.kgr'\n\
         [dependencies]\ngame = {{ host = '{}' }}\nrules = {{ host = '{}' }}\n",
        player.package().as_str(),
        health.package().as_str(),
    );
    let player_export = format!(
        "pub host struct Player;\n\
         impl __kagari_export_0::Health for Player {{\n    native fn hp(self) -> i32;\n}}\n\n\
         use {alias}::traits as __kagari_export_0;\n",
    );
    let exports = vec![
        (player.clone(), player_export.clone()),
        (
            health.clone(),
            "pub trait Health {\n    fn hp(self) -> i32;\n}\n".into(),
        ),
    ];
    publish(&directory, exports).unwrap();
    fs::write(&manifest_path, &manifest).unwrap();
    fs::write(project.0.join("main.kgr"), "use game::player::Player;\n").unwrap();
    let cancel = CancellationToken::default();
    let mut without_scope = EditorWorkspace::from_disk(&project.0, &cancel).unwrap();
    let denied = without_scope.analyze(&cancel).unwrap();
    let assert_denied = |snapshot: &ProjectView| {
        let player = snapshot.physical_sources().module(&player).unwrap().id();
        let diagnostics = snapshot
            .module(player)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics();
        assert!(
            diagnostics.iter().any(|diagnostic| matches!(
                &diagnostic.kind,
                DiagnosticKind::UnknownName { name } if name == "health_api::traits"
            )),
            "{diagnostics:?}"
        );
    };
    assert_denied(&denied);
    let user = without_scope.sources().file_id("main.kgr").unwrap();
    let authored = denied.source(user).unwrap().module_identity();
    fs::write(
        &manifest_path,
        format!(
            "{manifest}[declaration_imports.'{}']\n{alias} = '{}'\nauthored_only = '{}'\n\
             [declaration_imports.'{}']\ngame = '{}'\n",
            player.package().as_str(),
            health.package().as_str(),
            authored.package().as_str(),
            health.package().as_str(),
            player.package().as_str(),
        ),
    )
    .unwrap();

    let mut workspace = EditorWorkspace::from_disk(&project.0, &cancel).unwrap();
    let checked = workspace.analyze(&cancel).unwrap();
    let physical = checked.physical_sources();
    let scopes = physical.packages();
    assert_eq!(
        scopes.scope(authored.package()),
        denied
            .physical_sources()
            .packages()
            .scope(authored.package())
    );
    let generated_aliases = &scopes.scope(player.package()).unwrap().dependency_aliases;
    assert_eq!(generated_aliases.get(alias), Some(health.package()));
    assert!(!generated_aliases.contains_key("authored_only"));
    // Reciprocal export imports are valid lookup bindings, not acquisition edges.
    assert_eq!(
        &scopes.scope(health.package()).unwrap().dependency_aliases["game"],
        player.package()
    );
    let exported_player = physical.module(&player).unwrap();
    let evidence = Evidence::capture(exported_player, scopes, &cancel).unwrap();
    let supplied = [(player.clone(), evidence)];
    workspace
        .set_host_declarations(supplied.clone().into(), &cancel)
        .unwrap();
    // Identical text cannot validate against a missing provider alias.
    let error = without_scope
        .set_host_declarations(supplied.into(), &cancel)
        .unwrap_err();
    assert!(error.contains("stale Host declaration"), "{error}");
    assert_eq!(without_scope.analyze(&cancel).unwrap_err(), error);
    without_scope
        .set_host_declarations(Default::default(), &cancel)
        .unwrap();
    assert_denied(&without_scope.analyze(&cancel).unwrap());

    let player_file = exported_player.id();
    let health_file = physical.module(&health).unwrap();
    for package in [player.package(), health.package()] {
        assert!(
            physical
                .module(&ModuleIdentity::root(package.clone()))
                .is_none()
        );
    }
    let file = checked.module(player_file).unwrap();
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        file.analyze(&Default::default()).unwrap().diagnostics()
    );
    let facts = file.analyze(&Default::default()).unwrap().facts();
    let impl_id = facts
        .declarations
        .impl_identity(facts.lowered.module.headers.impls[0].id)
        .unwrap();
    let signature = facts.aggregates.implementation_signature(impl_id).unwrap();
    let trait_declaration = &signature.trait_type.declaration;
    assert_eq!(trait_declaration.module(), &health);
    assert_eq!(trait_declaration.name(), Some("Health"));
    assert!(matches!((signature.for_type).kind(), TyKind::Host(_)));

    assert_eq!(workspace.declaration_directory(), Some(directory.as_path()));
    fs::remove_dir_all(&directory).unwrap();
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert!(workspace.refresh_watched_declarations(&cancelled).is_err());
    let unchanged = workspace.analyze(&cancel).unwrap();
    assert_eq!(unchanged.revision(), checked.revision());
    assert_eq!(unchanged.physical_sources().packages(), scopes);

    let edited_health = format!("// unsaved\n{}", health_file.text());
    assert_eq!(
        workspace
            .open(health_file.name(), edited_health.clone())
            .unwrap(),
        health_file.id()
    );
    assert!(workspace.refresh_watched_declarations(&cancel).unwrap());
    let partial = workspace.analyze(&cancel).unwrap();
    let partial_sources = partial.physical_sources();
    assert!(partial_sources.module(&player).is_none());
    assert_eq!(
        partial_sources.module(&health).unwrap().text(),
        edited_health
    );
    let authored_aliases = &partial_sources
        .packages()
        .scope(authored.package())
        .unwrap()
        .dependency_aliases;
    assert!(!authored_aliases.contains_key("game"));
    assert_eq!(authored_aliases.get("rules"), Some(health.package()));

    publish(&directory, vec![(player.clone(), player_export)]).unwrap();
    assert!(workspace.refresh_watched_declarations(&cancel).unwrap());
    let overlaid = workspace.analyze(&cancel).unwrap();
    let player_file = overlaid.physical_sources().module(&player).unwrap().id();
    assert!(
        overlaid
            .module(player_file)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty()
    );
    workspace.close(health_file.name()).unwrap();
    let error = workspace
        .analyze(&cancel)
        .expect_err("closing the last dependency changes the effective scope");
    assert!(error.contains("stale Host declaration"), "{error}");
    workspace
        .set_host_declarations(Default::default(), &cancel)
        .unwrap();
    let refreshed = workspace.analyze(&cancel).unwrap();
    assert_denied(&refreshed);
    let refreshed_scopes = refreshed.physical_sources().packages();
    assert!(refreshed_scopes.scope(health.package()).is_none());
    assert!(
        !refreshed_scopes
            .scope(player.package())
            .unwrap()
            .dependency_aliases
            .contains_key(alias)
    );
    let authored_aliases = &refreshed_scopes
        .scope(authored.package())
        .unwrap()
        .dependency_aliases;
    assert_eq!(authored_aliases.get("game"), Some(player.package()));
    assert!(!authored_aliases.contains_key("rules"));
    assert_eq!(
        scopes
            .scope(player.package())
            .unwrap()
            .dependency_aliases
            .get(alias),
        Some(health.package())
    );
}

#[test]
fn io_only_export_preserves_explicit_std_binding_while_standard_contribution_offers_alias() {
    let project = TestProject::new();
    let root = &project.0;
    let app = root.join("app");
    let local_std = root.join("local-std");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::create_dir_all(local_std.join("src")).unwrap();
    fs::write(
        local_std.join("Kagari.toml"),
        "[package]\nname = 'local-std'\nversion = '1.0.0'\n",
    )
    .unwrap();
    let local_std_src = "pub fn local_answer() -> i32 { 42 }\n";
    let local_std_file = local_std.join("src/lib.kgr");
    fs::write(&local_std_file, local_std_src).unwrap();
    fs::write(
        app.join("Kagari.toml"),
        "declarations_dir = 'editor-api'\n\
         [package]\nname = 'app'\nversion = '1.0.0'\n\
         [dependencies]\nstd = { package = 'local-std', path = '../local-std' }\n",
    )
    .unwrap();
    let app_src = "pub fn main() -> i32 { std::local_answer() }\n";
    let app_file = app.join("src/lib.kgr");
    fs::write(&app_file, app_src).unwrap();
    let exports = app.join("editor-api");
    fs::create_dir_all(&exports).unwrap();

    let cancel = CancellationToken::default();
    let mut workspace = EditorWorkspace::from_disk(&app, &cancel).unwrap();
    let app_id = workspace
        .sources()
        .file_id(app_file.to_str().unwrap())
        .unwrap();
    let before = workspace.analyze(&cancel).unwrap();
    before.check_program(app_id, &cancel).unwrap();
    let app_pkg = before
        .physical_sources()
        .file(app_id)
        .unwrap()
        .module_identity()
        .package()
        .clone();
    let local_std_pkg = before
        .physical_sources()
        .packages()
        .scope(&app_pkg)
        .unwrap()
        .dependency_aliases["std"]
        .clone();
    assert_ne!(local_std_pkg, PackageId::new(STD_PACKAGE_ID));

    let io_docs: Vec<_> = OUTPUT
        .modules()
        .map(|(package, module)| (package.identity(module).unwrap(), module.text.to_owned()))
        .collect();
    publish(&exports, io_docs).unwrap();
    assert!(workspace.refresh_watched_declarations(&cancel).unwrap());

    let after_io = workspace.analyze(&cancel).unwrap();
    after_io.check_program(app_id, &cancel).unwrap();
    let scope = after_io
        .physical_sources()
        .packages()
        .scope(&app_pkg)
        .unwrap();
    assert_eq!(scope.dependency_aliases["std"], local_std_pkg);
    assert!(scope.prelude.is_none());

    // Without a local `std` binding, publishing an alias-providing standard contribution
    // offers `std` even when `std::prelude` is absent.
    let plain = TestProject::new();
    let plain_root = &plain.0;
    let plain_exports = plain_root.join("editor-api");
    fs::write(
        plain_root.join("Kagari.toml"),
        "declarations_dir = 'editor-api'\n\
         [package]\nname = 'plain'\nversion = '1.0.0'\nroot = 'main.kgr'\n",
    )
    .unwrap();
    let plain_src =
        "use std::option::Option;\npub fn id(value: Option<i32>) -> Option<i32> { value }\n";
    let plain_file = plain_root.join("main.kgr");
    fs::write(&plain_file, plain_src).unwrap();
    let option_module = LIBRARY
        .modules()
        .find(|(package, module)| package.id == STD_PACKAGE_ID && module.path == ["option"])
        .map(|(package, module)| (package.identity(module).unwrap(), module.text.to_owned()))
        .unwrap();
    publish(&plain_exports, vec![option_module]).unwrap();
    let mut plain_workspace = EditorWorkspace::from_disk(plain_root, &cancel).unwrap();
    let plain_id = plain_workspace
        .sources()
        .file_id(plain_file.to_str().unwrap())
        .unwrap();
    let plain_analysis = plain_workspace.analyze(&cancel).unwrap();
    plain_analysis.check_program(plain_id, &cancel).unwrap();
    let plain_pkg = plain_analysis
        .physical_sources()
        .file(plain_id)
        .unwrap()
        .module_identity()
        .package()
        .clone();
    let plain_scope = plain_analysis
        .physical_sources()
        .packages()
        .scope(&plain_pkg)
        .unwrap();
    assert_eq!(
        plain_scope.dependency_aliases["std"],
        PackageId::new(STD_PACKAGE_ID)
    );
    assert!(plain_scope.prelude.is_none());
}

#[test]
fn editor_refreshes_module_bindings_when_external_mod_declarations_change() {
    let project = TestProject::new();
    let root = &project.0;
    fs::write(
        root.join("Kagari.toml"),
        "[package]\nname = 'app'\nversion = '1.0.0'\nroot = 'main.kgr'\n",
    )
    .unwrap();
    let main_path = root.join("main.kgr");
    let child_path = root.join("child.kgr");
    fs::write(&main_path, "pub fn run() -> i32 { 0 }\n").unwrap();
    fs::write(&child_path, "pub fn answer() -> i32 { 1 }\n").unwrap();

    let cancel = CancellationToken::default();
    let mut workspace = EditorWorkspace::from_disk(root, &cancel).unwrap();
    let main_name = main_path.to_str().unwrap();
    let child_name = child_path.to_str().unwrap();
    let main_id = workspace.sources().file_id(main_name).unwrap();

    let child_draft = "pub fn answer() -> i32 { 42 } // unsaved child\n";
    let child_id = workspace.open(child_name, child_draft.into()).unwrap();
    let before = workspace.analyze_files([child_id], &cancel).unwrap();
    assert_eq!(before.len(), 1);
    assert!(before[0].selection.is_none());

    let main_with_mod = "mod child;\npub fn run() -> i32 { child::answer() }\n";
    let call_offset = main_with_mod.find("answer()").unwrap();
    assert_eq!(
        workspace.open(main_name, main_with_mod.into()).unwrap(),
        main_id
    );
    assert_eq!(workspace.sources().file_id(child_name), Some(child_id));

    let linked = workspace
        .analyze_files([main_id, child_id], &cancel)
        .unwrap();
    assert_eq!(linked.len(), 1);
    assert!(linked[0].selection.is_some());
    assert!(linked[0].files.contains(&main_id));
    assert!(linked[0].files.contains(&child_id));
    let retained = linked[0].snapshot.clone();
    retained.check_program(main_id, &cancel).unwrap();
    assert_eq!(retained.source(child_id).unwrap().text(), child_draft);
    let target = retained
        .queries()
        .definition_at(main_id, call_offset, &Default::default())
        .unwrap()
        .unwrap();
    let span = target.source_location().unwrap();
    assert_eq!(span.file, child_id);
    let range = retained
        .source(child_id)
        .unwrap()
        .local_range(span)
        .unwrap();
    assert_eq!(&child_draft[range.start..range.end], "answer");

    // Removing the declaration revokes ownership without changing FileId or open overlay.
    workspace
        .change(main_name, "pub fn run() -> i32 { 2 }\n".into())
        .unwrap();
    assert_eq!(workspace.sources().file_id(child_name), Some(child_id));
    let detached = workspace.analyze_files([child_id], &cancel).unwrap();
    assert_eq!(detached.len(), 1);
    assert!(detached[0].selection.is_none());
    assert_eq!(
        detached[0].snapshot.source(child_id).unwrap().text(),
        child_draft
    );

    // Re-adding restores ownership, and closing the unsaved root overlay revokes it again.
    workspace.change(main_name, main_with_mod.into()).unwrap();
    let relinked = workspace.analyze_files([child_id], &cancel).unwrap();
    assert_eq!(relinked.len(), 1);
    assert!(relinked[0].selection.is_some());

    workspace.close(main_name).unwrap();
    assert_eq!(workspace.sources().file_id(child_name), Some(child_id));
    let closed = workspace.analyze_files([child_id], &cancel).unwrap();
    assert_eq!(closed.len(), 1);
    assert!(closed[0].selection.is_none());
    assert_eq!(
        closed[0].snapshot.source(child_id).unwrap().text(),
        child_draft
    );
    assert_eq!(
        retained
            .queries()
            .definition_at(main_id, call_offset, &Default::default())
            .unwrap(),
        Some(target)
    );
}
