use super::EditorWorkspace;
use crate::{AnalyzerQueries, workspace::ContextAnalysis};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use kagari_hir::{analysis::AnalysisSnapshot, types::TypeId};
use kagari_package::{
    filesystem::FilesystemSources, identity::PackageFamily, project::ProjectInputs,
};
use kagari_source::{
    declaration_tree::publish, diagnostic::DiagnosticKind, source_database::SourceDatabase,
};
use std::{
    env, fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    process,
};

struct TestProject(PathBuf);

impl TestProject {
    fn new() -> Self {
        for index in 0.. {
            let path = env::temp_dir().join(format!(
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
fn disjoint_members_navigate_to_their_selected_rules() {
    let project = TestProject::new();
    let root = project.0.join("workspace");
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("Kagari.toml"),
        "[workspace]\nnamespace = 'tests/ws'\nmembers = ['game', 'tools']\n",
    )
    .unwrap();
    let caller = "use rules::check;\npub fn run() { check(); }\n";
    let shared_path = project.0.join("rules.kgr");
    let shared = "use backend::verify;\npub fn check() { run(); }\nfn run() { verify(); }\n";
    fs::write(&shared_path, shared).unwrap();
    let rules_family = PackageFamily::new("tests/rules", "", "rules")
        .unwrap()
        .package_id();
    let backend_family = PackageFamily::new("tests/backend", "", "backend")
        .unwrap()
        .package_id();
    let members = [("game", 1), ("tools", 2)];
    for (member, version) in members {
        let rules = project.0.join(format!("v{version}"));
        fs::create_dir(&rules).unwrap();
        fs::write(rules.join("Kagari.toml"), format!("[package]\nname = 'rules'\nnamespace = 'tests/rules'\nversion = '{version}.0.0'\nroot = '../rules.kgr'\n[dependencies]\nbackend = {{ path = 'backend' }}\n")).unwrap();
        let backend = rules.join("backend");
        fs::create_dir(&backend).unwrap();
        fs::write(backend.join("Kagari.toml"), format!("[package]\nname = 'backend'\nnamespace = 'tests/backend'\nversion = '{version}.0.0'\nroot = 'lib.kgr'\n")).unwrap();
        fs::write(backend.join("lib.kgr"), "pub fn verify() {}\n").unwrap();
        let directory = root.join(member);
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join("Kagari.toml"), format!("[package]\nname = '{member}'\nversion = '1.0.0'\nroot = 'main.kgr'\n[dependencies]\nrules = {{ path = '../../v{version}', version = '{version}' }}\n")).unwrap();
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
    assert!(
        ContextAnalysis::common_definition(&contexts, id, edited.find("verify()").unwrap())
            .is_none()
    );
    let common =
        ContextAnalysis::common_definition(&contexts, id, edited.find("run()").unwrap()).unwrap();
    assert_eq!(common.file, id);
    assert_eq!(common.range.start, edited.rfind("run()").unwrap());
    assert_ne!(
        contexts[0].snapshot.file(id).unwrap().definitions().id(),
        contexts[1].snapshot.file(id).unwrap().definitions().id()
    );
    let definition_file = |snapshot: &AnalysisSnapshot, file, offset| {
        snapshot
            .queries()
            .definition_at(file, offset)
            .unwrap()
            .source_location()
            .unwrap()
            .file
    };
    let mut selection_fingerprints = Vec::new();
    let mut sources = SourceDatabase::new(root.to_str().unwrap()).unwrap();
    for (member, version) in members {
        let source = compiler.programs()[member]
            .source_snapshot(&mut sources, &cancel)
            .unwrap();
        let expected = source
            .packages()
            .scope(&rules_family)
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
        assert_eq!(
            definition_file(&entry.snapshot, user, caller.find("check()").unwrap()),
            id
        );
        let direct = contexts
            .iter()
            .find(|context| context.selection.as_ref().unwrap().version.major == version)
            .unwrap();
        for snapshot in [&entry.snapshot, &direct.snapshot] {
            let rules = snapshot.source(id).unwrap();
            assert_eq!(rules.module_identity().package, rules_family);
            let scope = &snapshot.inputs().import_environment().modules[rules.module_identity()];
            assert_eq!(scope.packages.selection_fingerprint, Some(expected));
            assert_eq!(rules.text(), edited);
            assert_eq!(rules.revision(), overlay.file(id).unwrap().revision());
            let backend = snapshot
                .source(definition_file(
                    snapshot,
                    id,
                    edited.find("verify()").unwrap(),
                ))
                .unwrap();
            assert_eq!(backend.module_identity().package, backend_family);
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

    // Joining the previously disjoint closures must fail even without a source import.
    let game = root.join("game/Kagari.toml");
    let manifest = fs::read_to_string(&game).unwrap();
    fs::write(game, format!("{manifest}tools = {{ path = '../tools' }}\n")).unwrap();
    let error = EditorWorkspace::from_disk(&root, &cancel)
        .err()
        .expect("conflicting rules versions");
    assert!(
        error.contains("conflicting selections of rules")
            && error.contains("1.0.0")
            && error.contains("2.0.0"),
        "{error}"
    );
}

#[test]
fn project_scopes_generated_impl_imports_to_present_packages() {
    let project = TestProject::new();
    let directory = project.0.join("declarations");
    let manifest_path = project.0.join("Kagari.toml");
    let player = ModuleIdentity {
        package: PackageId("acme/game%api".into()),
        path: vec!["player".into()],
    };
    let health = ModuleIdentity {
        package: PackageId("health_api".into()),
        path: vec!["traits".into()],
    };
    let alias = &health.package.0;
    let manifest = format!(
        "declarations_dir = 'declarations'\n\
         [package]\nname = 'project'\nnamespace = 'tests/editor'\nversion = '1.0.0'\nroot = 'main.kgr'\n\
         [dependencies]\ngame = {{ host = '{}' }}\nrules = {{ host = '{}' }}\n",
        player.package.0, health.package.0,
    );
    let player_export = format!(
        "pub native host type Player;\n\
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
    let assert_denied = |snapshot: &AnalysisSnapshot| {
        let player = snapshot.physical_sources().module(&player).unwrap().id();
        let diagnostics = snapshot.file(player).unwrap().result().diagnostics();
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
            "{manifest}[declaration_imports.'{}']\n{alias} = '{}'\nauthored_only = '{}'\n",
            player.package.0, health.package.0, authored.package.0,
        ),
    )
    .unwrap();

    let mut workspace = EditorWorkspace::from_disk(&project.0, &cancel).unwrap();
    let checked = workspace.analyze(&cancel).unwrap();
    let scopes = checked.inputs().import_environment();
    assert_eq!(
        scopes.modules[authored],
        denied.inputs().import_environment().modules[authored]
    );
    let generated_aliases = &scopes.modules[&player].packages.dependency_aliases;
    assert_eq!(generated_aliases.get(alias), Some(&health.package));
    assert!(!generated_aliases.contains_key("authored_only"));
    assert!(!scopes.modules.contains_key(&health));
    let player_file = checked.physical_sources().module(&player).unwrap().id();
    let file = checked.file(player_file).unwrap();
    assert!(
        file.result().diagnostics().is_empty(),
        "{:?}",
        file.result().diagnostics()
    );
    let facts = file.result().facts();
    let impl_id = facts
        .declarations
        .impl_identity(facts.lowered.module.impls[0].id)
        .unwrap();
    let signature = facts.aggregates.implementation_signature(impl_id).unwrap();
    let trait_declaration = file
        .definitions()
        .resolve(signature.trait_type.declaration)
        .unwrap();
    assert_eq!(trait_declaration.module(), &health);
    assert_eq!(trait_declaration.last().unwrap().name, "Health");
    assert!(matches!(signature.for_type, TypeId::Host(_)));

    assert_eq!(workspace.declaration_directory(), Some(directory.as_path()));
    fs::remove_dir_all(&directory).unwrap();
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert!(workspace.refresh_watched_declarations(&cancelled).is_err());
    let unchanged = workspace.analyze(&cancel).unwrap();
    assert_eq!(unchanged.revision(), checked.revision());
    assert_eq!(unchanged.inputs().import_environment(), scopes);

    assert!(workspace.refresh_watched_declarations(&cancel).unwrap());
    let empty = workspace.analyze(&cancel).unwrap();
    assert!(empty.physical_sources().module(&player).is_none());
    assert!(
        !empty.inputs().import_environment().modules[authored]
            .packages
            .dependency_aliases
            .contains_key("game")
    );

    publish(&directory, vec![(player.clone(), player_export)]).unwrap();
    assert!(workspace.refresh_watched_declarations(&cancel).unwrap());
    let refreshed = workspace.analyze(&cancel).unwrap();
    assert_denied(&refreshed);
    let refreshed_scopes = refreshed.inputs().import_environment();
    assert!(!refreshed_scopes.modules.contains_key(&player));
    let authored_aliases = &refreshed_scopes.modules[authored]
        .packages
        .dependency_aliases;
    assert_eq!(authored_aliases.get("game"), Some(&player.package));
    assert!(!authored_aliases.contains_key("rules"));
}
