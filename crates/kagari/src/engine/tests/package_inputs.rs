#![cfg(feature = "source")]

use crate::engine::tests::source_snapshots::standard_session;
use crate::{
    BytecodeArtifact,
    declaration_export::ModuleDecl,
    engine::{
        KagariEngine, packages::PackageBuildSet, source::CheckedModule,
        source_bindings::BindingError,
    },
    error::EmbeddingError,
    program::Program,
    update::Update,
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, DefinitionPath, DefinitionPathSegment, ModuleIdentity, PackageId,
        map::DefinitionContext, metadata::DefinitionMetadata,
    },
};
use kagari_package::{
    filesystem::FilesystemSources,
    host::HostPackage,
    identity::PackageFamily,
    input::InputTree,
    lock::ResolutionOptions,
    modules::VirtualSources,
    project::{ProjectInputs, ProjectOptions},
    snapshot::ProgramInputs,
    workspace::MemberSelection,
};
use kagari_runtime::{
    Runtime,
    error::RuntimeErrorKind,
    module::entry::ProgramEntry,
    native::{builder::ModuleBuilder, catalog::DeclarationCatalog},
    reload::ReloadValidationError,
};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source_database::{SourceDatabase, SourceLayer},
};
use std::{
    fs,
    path::PathBuf,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

fn files(base: i32) -> Vec<(&'static str, String)> {
    vec![
        ("Kagari.toml", "[workspace]\nmembers = ['app', 'other']".into()),
        (
            "app/Kagari.toml",
            "[package]\nname = 'app'\nversion = '1.0.0'\n[dependencies]\nrules = { path = '../rules' }".into(),
        ),
        (
            "app/src/lib.kgr",
            "pub fn answer() -> i32 { rules::value(()) }\npub use rules::plain as dependency;\nfn main() -> i32 { answer() }".into(),
        ),
        (
            "rules/Kagari.toml",
            "[package]\nname = 'rules'\nversion = '1.0.0'".into(),
        ),
        (
            "rules/src/lib.kgr",
            format!("const BASE: i32 = 42;\npub fn value<T>(ignored: T) -> i32 {{ BASE + {} }}\npub fn plain() -> i32 {{ 9 }}", base - 42),
        ),
        (
            "other/Kagari.toml",
            "[package]\nname = 'other'\nversion = '1.0.0'".into(),
        ),
        (
            "other/src/lib.kgr",
            "fn broken() -> i32 { true }".into(),
        ),
    ]
}

fn capture(input: &impl InputTree, member: &str) -> ProgramInputs {
    ProjectInputs::load(input, member, &Default::default(), &Default::default())
        .unwrap()
        .programs()[member]
        .clone()
}

fn virtual_inputs(
    files: Vec<(&str, String)>,
    source_id: &str,
    cancel: &CancellationToken,
) -> VirtualSources {
    VirtualSources::new(
        files
            .into_iter()
            .map(|(name, text)| (name.into(), Arc::from(text))),
        cancel,
    )
    .unwrap()
    .with_source_id(source_id)
    .unwrap()
}

fn roundtrip(
    engine: &KagariEngine,
    checked: &CheckedModule,
) -> DefinitionMetadata<BytecodeArtifact> {
    let artifact = engine.emit_artifact(checked, Default::default()).unwrap();
    let bytes = artifact.records().to_bytes(artifact.definitions()).unwrap();
    BytecodeArtifact::from_bytes(&bytes).unwrap()
}

fn prepare(engine: &KagariEngine, checked: &CheckedModule) -> Program {
    Program::from_artifact(
        roundtrip(engine, checked),
        &Default::default(),
        &Default::default(),
    )
    .unwrap()
}

#[test]
fn captured_packages_share_the_sdk_pipeline_and_select_current_calls() {
    let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/package-sdk")
        .join(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
                .to_string(),
        );
    for (name, text) in files(42) {
        let path = directory.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let disk = FilesystemSources::new(&directory).unwrap();
    let project =
        ProjectInputs::load(&disk, "app", &Default::default(), &Default::default()).unwrap();
    assert_eq!(project.programs().len(), 1);
    assert_eq!(project.graph().members().len(), 3);
    project
        .lockfile()
        .publish(
            &disk,
            &project.workspace().directory,
            Default::default(),
            &Default::default(),
        )
        .unwrap();
    let locked = ProjectOptions {
        resolution: ResolutionOptions {
            locked: true,
            offline: true,
        },
        ..Default::default()
    };
    let cancel = CancellationToken::default();
    let locked_project = ProjectInputs::load(&disk, "app", &locked, &cancel).unwrap();
    let disk_inputs = &locked_project.programs()["app"];
    assert_eq!(
        project.programs()["app"].fingerprint(),
        disk_inputs.fingerprint()
    );

    // Identical files acquired from distinct origins are not the same package.
    let sources = |files| virtual_inputs(files, "tests/package-sdk", &cancel);
    let project =
        ProjectInputs::load(&sources(files(42)), "app", &Default::default(), &cancel).unwrap();
    let inputs = &project.programs()["app"];
    assert_ne!(disk_inputs.root().family, inputs.root().family);
    assert_ne!(disk_inputs.fingerprint(), inputs.fingerprint());
    let engine = standard_session();
    let disk_checked = engine.compile_package(disk_inputs, &cancel).unwrap();
    assert_eq!(
        disk_checked.module_identity().package,
        disk_inputs.root().family.package_id()
    );
    let initial = PackageBuildSet::capture(&engine, &project, &cancel).unwrap();
    let original = engine.compile_package(inputs, &cancel).unwrap();
    let fingerprint = engine.package_fingerprint(inputs, &cancel).unwrap();
    assert_eq!(original.package_fingerprint(), Some(fingerprint.as_str()));
    assert_ne!(
        original.package_fingerprint(),
        disk_checked.package_fingerprint()
    );
    assert!(original.module_identity().path.is_empty());
    assert_eq!(
        original.package_inputs().unwrap().fingerprint(),
        inputs.fingerprint()
    );
    let snapshot = engine.source_snapshot();
    let root = snapshot.module(original.module_identity()).unwrap().clone();
    let unchanged = engine.compile_package(inputs, &cancel).unwrap();
    assert_eq!(
        original.package_fingerprint(),
        unchanged.package_fingerprint()
    );
    assert!(Arc::ptr_eq(
        engine
            .source_snapshot()
            .module(unchanged.module_identity())
            .unwrap(),
        &root
    ));

    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert!(matches!(
        engine.compile_package(inputs, &cancelled),
        Err(EmbeddingError::Cancelled)
    ));
    assert_eq!(engine.source_snapshot().revision(), snapshot.revision());

    let changed_project =
        ProjectInputs::load(&sources(files(43)), "app", &Default::default(), &cancel).unwrap();
    let next = PackageBuildSet::capture(&engine, &changed_project, &cancel).unwrap();
    let changes = next.changes_since(&initial);
    assert!(changes.removed.is_empty());
    assert_eq!(changes.rebuild, [inputs.root().family.clone()].into());
    let candidate = &next.programs()[changes.rebuild.first().unwrap()];
    let changed_inputs = candidate.sources();
    assert_ne!(inputs.fingerprint(), changed_inputs.fingerprint());
    let changed = engine.compile_package(changed_inputs, &cancel).unwrap();
    assert_eq!(changed.package_fingerprint(), Some(candidate.fingerprint()));
    assert_ne!(
        original.package_fingerprint(),
        changed.package_fingerprint()
    );
    // Constants remain acquisition inputs even though compatible publication
    // freezes their values. Keep invalidation and publication as separate checks.
    let mut constant_files = files(43);
    let rules = &mut constant_files
        .iter_mut()
        .find(|(name, _)| *name == "rules/src/lib.kgr")
        .unwrap()
        .1;
    assert_eq!(rules.matches("const BASE: i32 = 42;").count(), 1);
    *rules = rules.replace("const BASE: i32 = 42;", "const BASE: i32 = 43;");
    let constant_input = sources(constant_files);
    let constant_project =
        ProjectInputs::load(&constant_input, "app", &Default::default(), &cancel).unwrap();
    let constant_set = PackageBuildSet::capture(&engine, &constant_project, &cancel).unwrap();
    assert_eq!(
        constant_set.changes_since(&next).rebuild,
        [inputs.root().family.clone()].into()
    );
    let constant_changed = engine
        .compile_package(
            constant_set.programs()[&inputs.root().family].sources(),
            &cancel,
        )
        .unwrap();
    // Workspace membership does not check or expose another root's source bodies.
    let invalid = capture(&sources(files(43)), "other");
    assert!(matches!(
        engine.compile_package(&invalid, &cancel),
        Err(EmbeddingError::Diagnostics { .. })
    ));
    assert!(snapshot.module(original.module_identity()).is_some());

    // Retained results emit after the engine has moved to an unrelated root.
    // The runtime consumes decoded artifacts and never receives package inputs.
    let old_program = prepare(&engine, &original);
    let new_program = prepare(&engine, &changed);
    let constant_program = prepare(&engine, &constant_changed);
    let mut runtime = engine.runtime(Default::default());
    let loaded = runtime
        .load_program(&old_program, Default::default())
        .unwrap();
    let retained = runtime
        .bind_function::<(), i32>(&loaded.root(), "answer")
        .unwrap();
    assert_eq!(
        runtime
            .call_with_context(&retained, (), &Default::default())
            .unwrap(),
        42
    );
    assert_eq!(
        runtime
            .execute_typed::<(), i32>(&loaded, "dependency", (), &Default::default())
            .unwrap(),
        9
    );
    assert!(
        runtime
            .execute_typed::<(), i32>(&loaded, "rules::plain", (), &Default::default())
            .is_err()
    );
    let before = runtime.select_program(&loaded).unwrap().key();
    assert_eq!(
        runtime
            .program(&loaded)
            .map_err(ReloadValidationError::Runtime)
            .and_then(|base| base.prepare_replacement(&constant_program, &Default::default()))
            .and_then(|candidate| runtime.replace_program(&loaded, &candidate, Default::default()))
            .unwrap_err()
            .code(),
        "KG_RELOAD_DECLARATION_CONTRACT_MISMATCH"
    );
    assert_eq!(runtime.select_program(&loaded).unwrap().key(), before);
    assert_eq!(
        runtime
            .call_with_context(&retained, (), &Default::default())
            .unwrap(),
        42
    );
    runtime
        .program(&loaded)
        .map_err(ReloadValidationError::Runtime)
        .and_then(|base| base.prepare_replacement(&new_program, &Default::default()))
        .and_then(|candidate| runtime.replace_program(&loaded, &candidate, Default::default()))
        .unwrap();
    let reloaded = loaded.clone();
    runtime.collect_garbage().unwrap();
    assert_eq!(
        runtime
            .execute_typed::<(), i32>(&reloaded, ProgramEntry::Main, (), &Default::default())
            .unwrap(),
        43
    );
    assert_eq!(
        runtime
            .call_with_context(&retained, (), &Default::default())
            .unwrap(),
        43
    );
    // Changing only the generic implementation must rebuild its callers too;
    // signatures and the dependency constant are unchanged in this generation.
    let mut generic_files = files(43);
    let rules = &mut generic_files
        .iter_mut()
        .find(|(name, _)| *name == "rules/src/lib.kgr")
        .unwrap()
        .1;
    assert_eq!(rules.matches("{ BASE + 1 }").count(), 1);
    *rules = rules.replace("{ BASE + 1 }", "{ BASE + 2 }");
    let generic_input = sources(generic_files);
    let generic_project =
        ProjectInputs::load(&generic_input, "app", &Default::default(), &cancel).unwrap();
    let generic_set = PackageBuildSet::capture(&engine, &generic_project, &cancel).unwrap();
    let generic_changes = generic_set.changes_since(&next);
    assert_eq!(
        generic_changes.rebuild,
        [inputs.root().family.clone()].into()
    );
    let generic = engine
        .compile_package(
            generic_set.programs()[generic_changes.rebuild.first().unwrap()].sources(),
            &cancel,
        )
        .unwrap();
    let generic_program = prepare(&engine, &generic);
    runtime
        .program(&reloaded)
        .map_err(ReloadValidationError::Runtime)
        .and_then(|base| base.prepare_replacement(&generic_program, &Default::default()))
        .and_then(|candidate| runtime.replace_program(&reloaded, &candidate, Default::default()))
        .unwrap();
    let generic_loaded = reloaded.clone();
    assert_eq!(
        runtime
            .execute_typed::<(), i32>(&generic_loaded, "answer", (), &Default::default())
            .unwrap(),
        44
    );
    assert_eq!(
        runtime
            .call_with_context(&retained, (), &Default::default())
            .unwrap(),
        44
    );
    let configured = KagariEngine::default();
    configured.compile_package(inputs, &cancel).unwrap();
    let configured_fingerprint = configured.package_fingerprint(inputs, &cancel).unwrap();
    assert_ne!(
        fingerprint, configured_fingerprint,
        "provider changes invalidate even unchanged source"
    );
    assert_eq!(
        original.package_fingerprint(),
        Some(fingerprint.as_str()),
        "checked input identity is retained"
    );
    let isolated = configured.new_session(Default::default());
    assert_eq!(
        configured_fingerprint,
        isolated.package_fingerprint(inputs, &cancel).unwrap(),
        "fresh sessions preserve the provider selection"
    );
}

#[test]
fn detached_provider_dependency_and_independent_runtime_pin_require_the_exact_trait() {
    const ORIGINAL: &str =
        include_str!("../../../tests/fixtures/embedding/installation/trait-pin-original.kgr");
    const CHANGED: &str =
        include_str!("../../../tests/fixtures/embedding/installation/trait-pin-changed.kgr");
    const IMPORTER: &str =
        include_str!("../../../tests/fixtures/embedding/installation/trait-pin-importer.kgr");
    const CALLER: &str =
        include_str!("../../../tests/fixtures/embedding/installation/trait-pin-caller.kgr");
    let cancel = CancellationToken::default();
    let [app, importer, owner] = ["app", "host", "contracts"].map(|name| ModuleIdentity {
        package: PackageId(name.into()),
        path: vec![],
    });
    let alias = |name: &str, target: &ModuleIdentity| (name.into(), target.package.clone());
    let scopes = [
        (
            importer.package.clone(),
            PackageScope {
                dependency_aliases: [alias("contracts", &owner)].into(),
                ..Default::default()
            },
        ),
        (owner.package.clone(), PackageScope::default()),
    ];
    let configuration = |contract| {
        let declarations = [
            ModuleDecl::from_source(importer.clone(), IMPORTER).unwrap(),
            ModuleDecl::from_source(owner.clone(), contract).unwrap(),
        ];
        let mut builder = KagariEngine::builder().unwrap();
        builder
            .install_source_providers(
                &declarations,
                PackageEnvironment::new(scopes.clone().into()).unwrap(),
                vec![],
                Default::default(),
                &cancel,
            )
            .unwrap();
        builder.build().unwrap()
    };
    let check = |engine: &KagariEngine, name, text: &str| {
        engine.bind_module(name, app.clone()).unwrap();
        let root = engine
            .set_source(name, text.into(), SourceLayer::Base)
            .unwrap();
        let packages = PackageEnvironment::new(
            scopes
                .clone()
                .into_iter()
                .chain([(
                    app.package.clone(),
                    PackageScope {
                        dependency_aliases: [alias("host", &importer), alias("contracts", &owner)]
                            .into(),
                        ..Default::default()
                    },
                )])
                .collect(),
        )
        .unwrap();
        engine
            .compile_snapshot(
                engine.source_snapshot().with_packages(packages),
                root,
                &cancel,
            )
            .unwrap()
    };

    let (base, prepared, edit, catalog) = {
        let author = configuration(ORIGINAL);
        let owner_only = check(
            &author.new_session(Default::default()),
            "owner-only.kgr",
            "use contracts as _; fn main() -> i32 { 42 }",
        );
        let context = DefinitionContext::new().unwrap();
        let unselected = roundtrip(&author, &owner_only)
            .import_into(&context, &cancel)
            .unwrap()
            .into_records()
            .into_verified(&Default::default(), &context, &cancel)
            .unwrap();
        assert!(
            unselected
                .bytecode()
                .program()
                .modules
                .iter()
                .all(|module| module.identity != importer)
        );
        let catalog = DeclarationCatalog::default()
            .with_verified_modules(unselected.bytecode(), [&owner])
            .unwrap();

        let base = check(&author, "caller.kgr", CALLER);
        let prepared = author.prepare(&base, Default::default()).unwrap();
        let dependency = base.inputs().sources().module(&owner).unwrap();
        let mut edit = Update::new();
        edit.replace_file(dependency.name(), CHANGED);
        (base, prepared, edit, catalog)
    };
    let later = configuration(CHANGED);
    let changed = check(&later, "caller.kgr", CALLER);
    let later_program = prepare(&later, &changed);
    let old_program = prepare(&later, &base);
    assert!(matches!(prepared.prepare_update(edit),
        Err(EmbeddingError::ProviderBinding(error))
            if matches!(error.as_ref(), BindingError::CaptureMismatch(module) if module == &owner)));

    let path = DefinitionPath {
        module: owner.clone(),
        path: vec![DefinitionPathSegment {
            kind: DefinitionKind::Trait,
            name: "Probe".into(),
            occurrence: 0,
        }],
    };
    let bytecode = old_program.bytecode();
    let selected = bytecode
        .modules()
        .iter()
        .find(|module| module.identity == importer)
        .unwrap();
    let [reference] = selected.trait_references.as_slice() else {
        panic!("selected importer's ABI must retain its trait dependency without a trait call")
    };
    assert_eq!(
        bytecode
            .definitions()
            .resolve(reference.declaration)
            .unwrap()
            .to_path(),
        path
    );

    // The later product is valid without a pin. An independent Runtime pins the
    // importer's old public trait ABI; it never sees either engine's capture.
    let mut unpinned = Runtime::default();
    unpinned
        .load_program(&later_program, Default::default())
        .unwrap();

    let mut module = ModuleBuilder::new("host", &catalog).unwrap();
    module.reference_trait(&path).unwrap();
    let mut pinned = Runtime::default();
    module.finish().unwrap().install(&mut pinned).unwrap();
    let error = pinned
        .load_program(&later_program, Default::default())
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ModuleValidation);
    assert_eq!(
        error.to_string(),
        "module validation failed: reserved or native trait differs from its installed contract: Probe"
    );
    assert_eq!(pinned.modules().loaded_count(), 0);
    pinned
        .load_program(&old_program, Default::default())
        .unwrap();
}

#[test]
fn selected_root_changes_follow_transitive_inputs_and_provider_contracts() {
    let engine = standard_session();
    let cancel = CancellationToken::default();
    let sources = |files| virtual_inputs(files, "tests/package-build-set", &cancel);
    let capture = |files| {
        let input = sources(files);
        let project = ProjectInputs::load(
            &input,
            "",
            &ProjectOptions {
                selection: MemberSelection::Workspace,
                ..Default::default()
            },
            &cancel,
        )
        .unwrap();
        PackageBuildSet::capture(&engine, &project, &cancel).unwrap()
    };
    let initial = capture(files(42));
    let same = capture(files(42));
    assert!(same.changes_since(&initial).rebuild.is_empty());
    for (path, from, to, expected) in [
        (
            "rules/src/lib.kgr",
            "BASE + 0 }",
            "BASE + 1 }",
            vec!["app", "rules"],
        ),
        ("rules/src/lib.kgr", "{ 9 }", "{ 10 }", vec!["app", "rules"]),
        (
            "rules/src/lib.kgr",
            "BASE: i32 = 42",
            "BASE: i32 = 43",
            vec!["app", "rules"],
        ),
        ("rules/Kagari.toml", "1.0.0", "1.1.0", vec!["app", "rules"]),
        (
            "app/Kagari.toml",
            "rules = {",
            "renamed = { package = 'rules',",
            vec!["app"],
        ),
    ] {
        let mut input = files(42);
        let text = &mut input.iter_mut().find(|(name, _)| *name == path).unwrap().1;
        assert!(text.contains(from));
        *text = text.replace(from, to);
        let changes = capture(input).changes_since(&initial);
        let mut names = changes
            .rebuild
            .iter()
            .map(|family| family.name())
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(names, expected, "{path}: {from}");
        assert!(changes.removed.is_empty());
    }
    let mut reduced = files(42);
    reduced[0].1 = reduced[0].1.replace("['app', 'other']", "['app']");
    let changes = capture(reduced).changes_since(&initial);
    assert!(changes.rebuild.is_empty());
    assert_eq!(
        changes
            .removed
            .iter()
            .map(|family| family.name())
            .collect::<Vec<_>>(),
        ["other"]
    );
    engine.set_max_semantic_diagnostics(23);
    let changes = capture(files(42)).changes_since(&initial);
    assert_eq!(
        changes.rebuild.len(),
        3,
        "environment changes affect every selected root"
    );
    assert!(changes.removed.is_empty());
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    let project =
        ProjectInputs::load(&sources(files(42)), "app", &Default::default(), &cancel).unwrap();
    assert!(matches!(
        PackageBuildSet::capture(&engine, &project, &cancelled),
        Err(EmbeddingError::Cancelled)
    ));
}

#[test]
fn host_script_packages_do_not_receive_implicit_standard_defaults_across_entries() {
    let cancel = CancellationToken::default();
    let host_script =
        include_str!("../../../tests/fixtures/embedding/source-modules/explicit-prelude.kgr");
    let family = PackageFamily::host("tests/sdk/host-script", "host-script").unwrap();
    let host = HostPackage::new(
        family.clone(),
        "pin-1",
        "[package]\nname = 'host-script'\nversion = '1.0.0'\n",
        VirtualSources::new([("src/lib.kgr".into(), Arc::from(host_script))], &cancel).unwrap(),
        &cancel,
    )
    .unwrap();
    let host_id = family.package_id();
    let sources = virtual_inputs(
        vec![
            (
                "Kagari.toml",
                "[package]\nname = 'app'\nversion = '1.0.0'\n[dependencies]\nhost_dep = { package = 'host-script', host = 'host-script-key' }\n".into(),
            ),
            (
                "src/lib.kgr",
                "use host_dep::selected;\npub fn run() -> Option<i32> { selected() }\n".into(),
            ),
        ],
        "tests/host-script-recipients",
        &cancel,
    );
    let options = ProjectOptions {
        hosts: [("host-script-key".into(), Arc::new(host))].into(),
        ..Default::default()
    };
    let project = ProjectInputs::load(&sources, "", &options, &cancel).unwrap();
    let inputs = &project.programs()[""];
    let app_id = inputs.root().family.package_id();
    let recipients = inputs.default_import_recipients();
    assert!(recipients.contains(&app_id));
    assert!(!recipients.contains(&host_id));

    let engine = standard_session();
    let package_analysis = engine.analyze_package(inputs, &cancel).unwrap();
    let package_scopes = package_analysis.snapshot().physical_sources().packages();
    assert!(package_scopes.scope(&app_id).unwrap().prelude.is_some());
    assert!(
        package_scopes
            .scope(&app_id)
            .unwrap()
            .dependency_aliases
            .contains_key("std")
    );
    let host_scope = package_scopes.scope(&host_id).unwrap();
    assert!(host_scope.prelude.is_none());
    assert!(!host_scope.dependency_aliases.contains_key("std"));
    let Err(EmbeddingError::Diagnostics { diagnostics }) = package_analysis.check(&cancel) else {
        panic!("expected unresolved Option/Some in Host package via analyze_package");
    };
    assert!(
        diagnostics.iter().any(|d| d.message.contains("Option")),
        "{diagnostics:?}"
    );
    assert!(
        diagnostics.iter().any(|d| d.message.contains("Some")),
        "{diagnostics:?}"
    );

    let raw = inputs
        .source_snapshot(&mut SourceDatabase::default(), &cancel)
        .unwrap();
    let root_file = raw
        .module(&ModuleIdentity {
            package: app_id.clone(),
            path: vec![],
        })
        .unwrap()
        .id();
    let raw_analysis = engine.analyze(raw.clone(), &cancel).unwrap();
    let raw_host_scope = raw_analysis
        .physical_sources()
        .packages()
        .scope(&host_id)
        .unwrap();
    assert!(raw_host_scope.prelude.is_none());
    assert!(!raw_host_scope.dependency_aliases.contains_key("std"));
    assert!(raw_analysis.check_program(root_file, &cancel).is_err());

    let prepared = engine
        .prepare_snapshot(raw.clone(), &recipients, &cancel)
        .unwrap();
    let prepared_analysis = engine.analyze(prepared, &cancel).unwrap();
    let prepared_scopes = prepared_analysis.physical_sources().packages();
    assert!(prepared_scopes.scope(&app_id).unwrap().prelude.is_some());
    let prepared_host_scope = prepared_scopes.scope(&host_id).unwrap();
    assert!(prepared_host_scope.prelude.is_none());
    assert!(!prepared_host_scope.dependency_aliases.contains_key("std"));
    assert!(prepared_analysis.check_program(root_file, &cancel).is_err());

    let explicit = engine
        .prepare_snapshot(raw, [&app_id, &host_id], &cancel)
        .unwrap();
    engine
        .analyze(explicit, &cancel)
        .unwrap()
        .check_program(root_file, &cancel)
        .unwrap();
}
