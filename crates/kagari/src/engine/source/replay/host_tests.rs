use super::{ArtifactOptions, SourceState, exports};
use crate::{
    ArtifactInput, Engine, EngineBuilder, Error, PackageInput,
    advanced::{
        CancellationToken,
        package::{
            HostSourcePackage, PackageFamily, ProjectInputs, ProjectOptions, VirtualSources,
        },
    },
};
use kagari_analyzer::workspace::EditorWorkspace;
#[cfg(feature = "stdlib")]
use kagari_package::filesystem::FilesystemSources;
use kagari_source::declaration_tree::profile;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

const APP: &str = include_str!("../../../../tests/fixtures/sdk/host/app.kgr");
const KUI: &str = include_str!("../../../../tests/fixtures/sdk/host/kui.kgr");
const RULES: &str = include_str!("../../../../tests/fixtures/sdk/host/rules.kgr");
const MANIFEST: &str =
    "[package]\nname='app'\nversion='1.0.0'\n[dependencies]\nkui={host='ui'}\nrules={host='rules'}";
const FILE: &str = "src/lib.kgr";

fn family(name: &str) -> PackageFamily {
    PackageFamily::host("sdk", name).unwrap()
}

fn options() -> ProjectOptions {
    catalog(None)
}

fn catalog(prefix: Option<&str>) -> ProjectOptions {
    let mut options = ProjectOptions::default();
    let cancel = CancellationToken::default();
    for (key, name, body) in [("ui", "kui", KUI), ("rules", "rules", RULES)] {
        let mut sources = VirtualSources::new([(FILE.into(), body.into())], &cancel).unwrap();
        if let Some(prefix) = prefix {
            sources = sources.with_display_prefix(prefix).unwrap();
        }
        let package = HostSourcePackage::new(
            family(name),
            "v1",
            &format!("[package]\nname='{name}'\nversion='1.0.0'"),
            sources,
            &cancel,
        )
        .unwrap();
        options.hosts.insert(key.into(), Arc::new(package));
    }
    options
}

fn capture(body: &str, options: &ProjectOptions) -> ProjectInputs {
    labelled(body, options, "net://app/")
}

fn labelled(body: &str, options: &ProjectOptions, prefix: &str) -> ProjectInputs {
    let cancel = CancellationToken::default();
    let tree = VirtualSources::new(
        [
            ("Kagari.toml".into(), MANIFEST.into()),
            (FILE.into(), body.into()),
        ],
        &cancel,
    )
    .unwrap()
    .with_display_prefix(prefix)
    .unwrap()
    .with_source_id("app")
    .unwrap();
    ProjectInputs::load(&tree, "", options, &cancel).unwrap()
}

fn builder() -> EngineBuilder {
    Engine::builder()
        .module("kui_native", |module| module.func("points", || 39_i32))
        .unwrap()
}

fn scoped() -> EngineBuilder {
    builder().with_provider_import(family("kui"), "api", "kui_native")
}

fn scratch() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .join("target")
        .join(format!("sdk-inputs-{}", fastrand::u64(..)))
}

#[test]
fn captured_paths_are_project_relative_and_cache_free() -> crate::Result<()> {
    let cache = scratch();
    let engine = scoped().with_compile_cache_dir(&cache).build()?;
    // All three labels coincide, even after host defaults become distinct.
    let mut options = catalog(Some("net://app/"));
    let project = capture(APP, &options);
    assert!(
        project.programs()[""]
            .packages()
            .values()
            .all(|package| package.tree().files[FILE].origin == "net://app/src/lib.kgr")
    );
    let input = PackageInput::captured(&project.programs()[""]);
    let program = engine.compile_package(input.clone())?;
    let score = program.bind::<(), i32>("score")?;
    let mut actor = program.actor();
    assert_eq!(actor.call(score, ())?, 42);
    program.reload_files([(FILE, APP.replace("+ 1", "+ 4"))])?;
    assert_eq!(actor.call(score, ())?, 45);
    assert!(program.reload_files([("ui/src/lib.kgr", KUI)]).is_err());
    // Only the root is editable. Reject the second item before asking for a third.
    let excess = [(FILE, APP), (FILE, APP)]
        .into_iter()
        .chain(std::iter::once_with(|| {
            panic!("read past the project edit bound")
        }));
    assert!(
        matches!(program.reload_files(excess), Err(Error::Preparation(error))
        if error.to_string().contains("more replacements than editable physical documents"))
    );
    assert!(matches!(
        program.reload_changed(),
        Err(Error::Configuration(_))
    ));
    assert!(matches!(
        program.reload_package(),
        Err(Error::Configuration(_))
    ));
    assert!(matches!(
        program.reload_package_from("missing"),
        Err(Error::Configuration(_))
    ));
    assert_eq!(actor.call(score, ())?, 45);
    let packages = engine.export_package(input.clone())?;
    assert_eq!(packages.len(), 3);
    let deps = packages[1..]
        .iter()
        .map(|p| p.bytes.as_slice())
        .collect::<Vec<_>>();
    let artifact = ArtifactInput::bytes(&packages[0].bytes).with_dependencies(&deps);
    let loaded = engine.load(artifact)?;
    assert_eq!(
        loaded.actor().call(loaded.bind::<(), i32>("score")?, ())?,
        42
    );
    assert!(engine.export_app(input.clone()).is_err());
    assert!(engine.compile_tests(input).is_err());
    options.test = true;
    let tests = capture(APP, &options);
    let input = PackageInput::captured(&tests.programs()[""]);
    assert!(engine.compile_package(input.clone()).is_err());
    assert!(engine.export_package(input.clone()).is_err());
    assert!(engine.export_app(input.clone()).is_err());
    engine.compile_tests(input)?.cases().next().unwrap().run()?;
    assert!(!cache.exists());
    Ok(())
}

#[test]
fn provider_edges_are_scoped_validated_and_part_of_cache_identity() -> crate::Result<()> {
    let project = capture(APP, &options());
    let input = PackageInput::captured(&project.programs()[""]);
    for (alias, provider) in [
        ("bad-alias", "kui_native"),
        ("api", "unknown"),
        ("api", "kui_native"),
        ("core", "kui_native"),
    ] {
        assert!(
            scoped()
                .with_provider_import(family("kui"), alias, provider)
                .build()
                .is_err()
        );
    }
    let authorized = scoped().build()?;
    let shared = builder().build()?;
    let providers = &shared.0.providers;
    let original = *providers.fingerprint();
    let configured = Arc::clone(providers).with_imports(
        vec![(family("kui"), "api".into(), "kui_native".into())],
        &CancellationToken::default(),
    )?;
    assert_eq!(
        configured.fingerprint(),
        authorized.0.providers.fingerprint()
    );
    assert_eq!(providers.fingerprint(), &original);
    assert!(providers.library_defaults().scoped.is_empty());
    for other in [
        builder(),
        builder().with_provider_import(
            PackageFamily::host("other", "kui").unwrap(),
            "api",
            "kui_native",
        ),
        builder().with_provider_import(family("rules"), "api", "kui_native"),
    ] {
        let other = other.build()?;
        assert_ne!(
            other.0.providers.fingerprint(),
            authorized.0.providers.fingerprint()
        );
        assert!(other.compile_package(input.clone()).is_err());
    }
    let conflict = scoped()
        .with_provider_import(
            project.programs()[""].root().family.clone(),
            "rules",
            "kui_native",
        )
        .build()?;
    assert!(
        conflict
            .compile_package(input)
            .err()
            .unwrap()
            .to_string()
            .contains("rules")
    );
    Ok(())
}

#[test]
fn disk_catalog_survives_a_cache_hit_edits_polling_and_staging() -> crate::Result<()> {
    let engine = scoped().with_compile_cache().build()?;
    let directory = scratch();
    let staged = directory.join("next");
    for dir in [&directory, &staged] {
        fs::create_dir_all(dir.join("src"))?;
        fs::write(dir.join("Kagari.toml"), MANIFEST)?;
        fs::write(dir.join(FILE), APP)?;
    }
    let mut options = options();
    options.module_limits.max_file_bytes = APP.len();
    let input = PackageInput::disk(&directory).with_options(&options);
    let cold = engine.compile_package(input.clone())?;
    assert!(matches!(
        cold.into_replay_parts().1,
        Some(SourceState::Checked(_))
    ));
    let hit = engine.compile_package(input.clone())?;
    assert!(matches!(
        hit.into_replay_parts().1,
        Some(SourceState::Captured(_))
    ));
    let live = engine.compile_package(input.clone())?;
    assert!(matches!(
        live.reload_inputs(&capture(APP, &options).programs()[""]),
        Err(Error::Configuration(_))
    ));
    let score = live.bind::<(), i32>("score")?;
    let mut actor = live.actor();
    assert_eq!(actor.call(score, ())?, 42);
    live.reload_files([(FILE, APP.replace("+ 1", "+ 3"))])?;
    assert_eq!(actor.call(score, ())?, 44);
    assert!(!live.reload_changed()?);
    fs::write(directory.join(FILE), APP.replace("+ 1", "+ 5"))?;
    assert!(live.reload_changed()?);
    assert_eq!(actor.call(score, ())?, 46);
    live.reload_package_from(staged.join("Kagari.toml"))?;
    assert_eq!(actor.call(score, ())?, 42);
    fs::write(staged.join(FILE), format!("{APP} "))?;
    assert!(live.reload_package().is_err());
    assert_eq!(actor.call(score, ())?, 42);
    fs::write(staged.join(FILE), APP.replace("+ 1", "+ 6"))?;
    live.reload_package()?;
    assert_eq!(actor.call(score, ())?, 47);
    engine.compile_tests(input)?.cases().next().unwrap().run()?;
    fs::remove_dir_all(directory)?;
    Ok(())
}

#[test]
fn display_labels_survive_diagnostics_and_retained_source_only() -> crate::Result<()> {
    let cancel = CancellationToken::default();
    let options = options();
    let engine = scoped().build()?;
    let project = capture(APP, &options);
    let inputs = &project.programs()[""];
    let other = labelled(APP, &options, "net://other");
    let next = &other.programs()[""];
    assert_eq!(inputs.root(), next.root());
    assert_eq!(inputs.fingerprint(), next.fingerprint());
    let session = engine.source_session(Some("/"))?;
    let checked = session.compile_package(inputs, &cancel)?;
    let artifact = exports::export(
        &checked,
        ArtifactOptions {
            retain_source: true,
            ..Default::default()
        },
    )?;
    let docs = &artifact.source_package().unwrap().documents;
    assert!(
        docs.iter()
            .any(|doc| doc.uri == "net://app/src/lib.kgr" && doc.text == APP)
    );
    assert!(
        docs.iter()
            .any(|doc| doc.uri.starts_with("host://packages/") && doc.text == KUI)
    );
    let program = engine.compile_package(PackageInput::captured(inputs))?;
    for (input, uri) in [
        (inputs, "net://app/src/lib.kgr"),
        (next, "net://other/src/lib.kgr"),
    ] {
        program.reload_inputs(input)?;
        let error = program
            .reload_files([(FILE, APP.replace("+ 1", "+ false"))])
            .unwrap_err();
        let report = error.diagnostics().unwrap();
        let span = report.records()[0].span.unwrap();
        assert_eq!(report.source(span).unwrap().name(), uri);
    }
    let mut invalid = options.clone();
    let package = HostSourcePackage::new(
        family("rules"),
        "v1",
        "[package]\nname='rules'\nversion='1.0.0'",
        VirtualSources::new(
            [
                (FILE.into(), RULES.into()),
                ("unused.kgr".into(), "".into()),
            ],
            &cancel,
        )
        .unwrap(),
        &cancel,
    )
    .unwrap();
    invalid.hosts.insert("rules".into(), Arc::new(package));
    let rejected = program
        .reload_inputs(&capture(APP, &invalid).programs()[""])
        .unwrap_err();
    assert!(
        rejected
            .to_string()
            .contains("conflicting immutable host revision")
    );
    assert_eq!(
        program
            .actor()
            .call(program.bind::<(), i32>("score")?, ())?,
        42
    );
    Ok(())
}

#[test]
fn published_package_edges_match_compilation_and_refresh_as_one_generation() -> crate::Result<()> {
    let directory = scratch();
    fs::create_dir_all(directory.join("src"))?;
    let file = directory.join(FILE);
    fs::write(directory.join("Kagari.toml"), MANIFEST)?;
    fs::write(&file, APP)?;
    let dir = directory.join("target/kagari/declarations");
    let cancel = CancellationToken::default();
    let engine = scoped().build()?;
    let options = options();
    let project = capture(APP, &options);
    let program = engine.compile_package(PackageInput::captured(&project.programs()[""]))?;
    assert_eq!(
        program
            .actor()
            .call(program.bind::<(), i32>("score")?, ())?,
        42
    );
    engine.export_package_declarations(&project, "", &dir, &cancel)?;
    let mut editor = EditorWorkspace::from_disk(&directory, &cancel).unwrap();
    let id = editor.open(file.to_str().unwrap(), APP.to_owned()).unwrap();
    let original = editor.analyze(&cancel).unwrap();
    original.check_program(id, &cancel).unwrap();
    let snapshot = original.physical_sources();
    let scopes = snapshot.packages();
    let app = snapshot.file(id).unwrap().module_identity().package();
    let kui = family("kui").package_id();
    assert_eq!(
        scopes.scope(app).unwrap().dependency_aliases.get("kui"),
        Some(&kui)
    );
    assert_eq!(
        scopes
            .scope(&kui)
            .unwrap()
            .dependency_aliases
            .get("api")
            .unwrap()
            .as_str(),
        "kui_native"
    );
    assert!(
        !scopes
            .scope(&family("rules").package_id())
            .unwrap()
            .dependency_aliases
            .contains_key("api")
    );
    let stopped = CancellationToken::default();
    stopped.cancel();
    assert!(matches!(
        engine.export_package_declarations(&project, "", &dir, &stopped),
        Err(Error::Cancelled)
    ));
    assert!(
        engine
            .export_package_declarations(&project, "missing", &dir, &cancel)
            .is_err()
    );
    assert!(!editor.refresh_declarations(&cancel).unwrap());
    let settings = profile::path(&dir);
    let text = fs::read_to_string(&settings)?;
    fs::write(&settings, text.replace("api =", "missing ="))?;
    assert!(editor.refresh_declarations(&cancel).is_err());
    editor
        .analyze(&cancel)
        .unwrap()
        .check_program(id, &cancel)
        .unwrap();
    builder()
        .build()?
        .export_package_declarations(&project, "", &dir, &cancel)?;
    assert!(editor.refresh_declarations(&cancel).unwrap());
    assert!(
        editor
            .analyze(&cancel)
            .unwrap()
            .check_program(id, &cancel)
            .is_err()
    );
    original.check_program(id, &cancel).unwrap();
    fs::remove_dir_all(directory)?;
    Ok(())
}

#[cfg(feature = "stdlib")]
#[test]
fn disk_declarations_keep_std_and_native_imports_in_their_own_scopes() -> crate::Result<()> {
    let directory = scratch();
    fs::create_dir_all(directory.join("src"))?;
    let file = directory.join(FILE);
    fs::write(directory.join("Kagari.toml"), MANIFEST)?;
    fs::write(&file, APP)?;
    let cancel = CancellationToken::default();
    let disk = FilesystemSources::new(&directory).unwrap();
    let project = ProjectInputs::load(&disk, "", &options(), &cancel).unwrap();
    let inputs = &project.programs()[""];
    let root = &inputs.root().family;
    let engine = scoped()
        .with_stdlib()
        .with_provider_import(root.clone(), "app_api", "kui_native")
        .build()?;
    let program = engine.compile_package(PackageInput::captured(inputs))?;
    assert_eq!(
        program
            .actor()
            .call(program.bind::<(), i32>("score")?, ())?,
        42
    );
    let dir = directory.join("target/kagari/declarations");
    engine.export_package_declarations(&project, "", &dir, &cancel)?;
    let mut modules = profile::capture(&dir, true).unwrap().modules.unwrap();
    modules.sort();
    assert_eq!(
        modules,
        ["collections", "debug", "io", "json", "math", "random"]
    );
    let mut editor = EditorWorkspace::from_disk(&directory, &cancel).unwrap();
    let id = editor.open(file.to_str().unwrap(), APP.to_owned()).unwrap();
    let view = editor.analyze(&cancel).unwrap();
    view.check_program(id, &cancel).unwrap();
    let snapshot = view.physical_sources();
    let scopes = snapshot.packages();
    let app = scopes.scope(&root.package_id()).unwrap();
    assert!(app.prelude.is_some());
    assert_eq!(
        app.dependency_aliases.get("std").unwrap().as_str(),
        "kagari-std"
    );
    assert_eq!(
        app.dependency_aliases.get("app_api").unwrap().as_str(),
        "kui_native"
    );
    let kui = scopes.scope(&family("kui").package_id()).unwrap();
    assert!(kui.prelude.is_none());
    assert!(!kui.dependency_aliases.contains_key("std"));
    assert!(!kui.dependency_aliases.contains_key("app_api"));
    assert_eq!(
        kui.dependency_aliases.get("api").unwrap().as_str(),
        "kui_native"
    );
    fs::remove_dir_all(directory)?;
    Ok(())
}
