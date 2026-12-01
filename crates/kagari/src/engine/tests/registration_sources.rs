#![cfg(feature = "source")]
use super::{
    engine_sessions::{check_with_provider, select_provider, single_provider},
    source_snapshots::standard_session,
};
use crate::{
    context::ExecutionContext,
    declaration_export::{ModuleDecl as SourceModuleDecl, export_declarations},
    engine::{
        KagariEngine,
        source_bindings::{NativeBindings, NativeTarget},
    },
    error::EmbeddingError,
    program::Program,
};
use kagari_analyzer::{AnalyzerQueries, workspace::EditorWorkspace};
use kagari_common::identity::{ModuleIdentity, PackageId};
use kagari_hir::{analysis::AnalysisSnapshot, declarations::DeclarationId};
use kagari_runtime::{module::entry::ProgramEntry, native::typed::NativeContext};
use kagari_source::{
    declaration_tree::DEFAULT_DIRECTORY,
    identity::FileId,
    package::{PackageEnvironment, PackageScope},
    source_database::{SourceDatabaseError, SourceLayer, normalize_source_name},
};
use kagari_stdlib::namespaces;
use std::{
    fs,
    path::{Path, PathBuf},
    process, slice,
    sync::atomic::{AtomicU64, Ordering},
};

const DOC: &str = "# Registered API\n\nParagraph with [a link](https://example.com).\n\n- First item\n- Second item\n\n```kgr\nfn sample() -> i32 { 42 }\n```\n\n中文 😀";

const ANSWER: &str =
    include_str!("../../../tests/fixtures/embedding/registration-sources/answer.kgr");

struct ExportProject {
    root: PathBuf,
}

impl ExportProject {
    fn new(text: &str, alias: &str, host: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let parent = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join("target/sdk-declaration-export/中文 project");
        fs::create_dir_all(&parent).unwrap();
        let root = parent.join(format!(
            "{}-{}",
            process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        let project = Self { root };
        fs::write(
            project.root.join("Kagari.toml"),
            format!(
                "[package]\nname = 'client'\nversion = '1.0.0'\nroot = 'src/lib.kgr'\n\n[dependencies]\n{alias} = {{ package = '{alias}', host = '{host}' }}\n"
            ),
        )
        .unwrap();
        fs::create_dir(project.root.join("src")).unwrap();
        fs::write(project.root.join("src/lib.kgr"), text).unwrap();
        project
    }

    fn declarations_dir(&self) -> PathBuf {
        self.root.join(DEFAULT_DIRECTORY)
    }

    fn analyze(&self) -> (AnalysisSnapshot, FileId) {
        let cancel = Default::default();
        let mut workspace = EditorWorkspace::from_disk(&self.root, &cancel).unwrap();
        let file = workspace
            .sources()
            .file_id(self.root.join("src/lib.kgr").to_str().unwrap())
            .unwrap();
        (workspace.analyze(&cancel).unwrap(), file)
    }
}

impl Drop for ExportProject {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn typed_authored_provider_exports_docs_to_distinct_files() {
    let provider =
        include_str!("../../../tests/fixtures/embedding/registration-sources/typed-provider.kgr");
    let sources = ["typed", "twin"].map(|name| {
        SourceModuleDecl::from_source(namespaces::module("application", name), provider).unwrap()
    });
    let text = include_str!("../../../tests/fixtures/embedding/registration-sources/typed.kgr");
    let project = ExportProject::new(text, "application", "application");
    let output = project.declarations_dir();
    export_declarations(&sources, &output).unwrap();
    let (snapshot, file) = project.analyze();
    snapshot.check_program(file, &Default::default()).unwrap();
    let doc = snapshot
        .queries()
        .documentation_at(file, text.rfind("duplicate(").unwrap())
        .unwrap();
    assert!(doc.documentation.starts_with(DOC));
    assert!(
        doc.documentation
            .contains("# Parameters\n\n## `text`\n\nInput text.\n\nUnicode is preserved.")
    );
    assert!(
        doc.documentation
            .contains("# Returns\n\nTwo independent strings.\n\n```kgr\nduplicate(\"雪\")\n```")
    );
    let target = snapshot
        .source(doc.declaration.source_location().unwrap().file)
        .unwrap();
    let twin = snapshot
        .queries()
        .definition_at(file, text.find("duplicate(").unwrap())
        .unwrap();
    let twin = snapshot
        .source(twin.source_location().unwrap().file)
        .unwrap();
    assert_eq!(
        target.module_identity(),
        &namespaces::module("application", "typed")
    );
    assert_eq!(
        twin.module_identity(),
        &namespaces::module("application", "twin")
    );
    assert_eq!(target.text(), twin.text());
    assert_ne!(target.id(), twin.id());
    assert_ne!(target.name(), twin.name());
    for (source, relative) in [
        (target, "application/typed.kgr"),
        (twin, "application/twin.kgr"),
    ] {
        let path = output.join(relative);
        assert_eq!(
            source.name(),
            normalize_source_name(path.to_str().unwrap()).unwrap()
        );
        assert_eq!(fs::read_to_string(path).unwrap(), source.text());
    }
    let module_doc = snapshot
        .declaration_snapshot()
        .queries()
        .module_documentation(target.module_identity())
        .unwrap();
    assert_eq!(
        module_doc.documentation,
        "# Text tools\n\nOwned Unicode text conversions."
    );
    assert_eq!(module_doc.location.file, target.id());
    let range = target
        .local_range(doc.declaration.source_location().unwrap())
        .unwrap();
    assert_eq!(&target.text()[range.start..range.end], "duplicate");

    let bindings = sources
        .iter()
        .map(|source| {
            let mut bindings = NativeBindings::new(source);
            bindings
                .bind(
                    NativeTarget::Function { name: "duplicate" },
                    |_: &mut NativeContext<'_>, (text,): (String,)| Ok((text.clone(), text)),
                )
                .unwrap();
            bindings
        })
        .collect();
    let package = sources[0].identity().package.clone();
    let packages =
        PackageEnvironment::new([(package.clone(), PackageScope::default())].into()).unwrap();
    let mut builder = KagariEngine::builder().unwrap();
    builder
        .install_source_providers(
            &sources,
            packages,
            bindings,
            Default::default(),
            &Default::default(),
        )
        .unwrap();
    let engine = builder.build().unwrap();
    let checked = check_with_provider(
        &engine,
        "memory://typed-run.kgr",
        text,
        "application",
        &package,
    );
    let artifact = engine.emit_artifact(&checked, Default::default()).unwrap();
    let program =
        Program::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
    let context = ExecutionContext::default();
    let mut runtime = engine.runtime(context.clone());
    let loaded = runtime.load_program(&program, Default::default()).unwrap();
    let result: (String, String) = runtime
        .execute_typed(&loaded, ProgramEntry::Main, (), &context)
        .unwrap();
    assert_eq!(result, ("雪".into(), "雪".into()));
}

#[test]
fn exported_native_reexport_navigates_to_authored_core() {
    let facade = ModuleIdentity {
        package: PackageId("host/application".into()),
        path: vec!["cmp".into()],
    };
    let text = include_str!("../../../tests/fixtures/embedding/registration-sources/facade.kgr");
    let provider =
        include_str!("../../../tests/fixtures/embedding/registration-sources/facade-provider.kgr");
    let declaration = SourceModuleDecl::from_source(facade, provider).unwrap();
    let engine = single_provider(NativeBindings::new(&declaration));
    check_with_provider(
        &engine,
        "memory://facade-client.kgr",
        text,
        "sdk",
        &declaration.identity().package,
    );

    let project = ExportProject::new(text, "sdk", "host/application");
    let output = project.declarations_dir();
    export_declarations(&[declaration], &output).unwrap();
    assert_eq!(
        fs::read_to_string(output.join("host%2fapplication/cmp.kgr")).unwrap(),
        provider
    );
    let (snapshot, file) = project.analyze();
    snapshot.check_program(file, &Default::default()).unwrap();
    let declaration = snapshot
        .queries()
        .definition_at(file, text.rfind("Comparable").unwrap())
        .unwrap();
    let location = declaration.source_location().unwrap();
    let source = snapshot.source(location.file).unwrap();
    assert_eq!(source.name(), "kagari-core:///core/cmp.kgr");
    assert_eq!(
        &source.text()[location.range.start..location.range.end],
        "PartialEq"
    );
}

#[test]
fn callback_package_reexports_through_its_own_dependency_name() {
    let inventory = ModuleIdentity {
        package: PackageId("opaque/inventory@1".into()),
        path: vec!["api".into()],
    };
    let shop = namespaces::module("shop", "api");
    let inventory_source = include_str!(
        "../../../tests/fixtures/embedding/registration-sources/inventory-provider.kgr"
    );
    let shop_source =
        include_str!("../../../tests/fixtures/embedding/registration-sources/shop-provider.kgr");
    let declarations = [
        SourceModuleDecl::from_source(inventory.clone(), inventory_source).unwrap(),
        SourceModuleDecl::from_source(shop.clone(), shop_source).unwrap(),
    ];
    let bindings = || answer_binding(&declarations[1]);
    let scopes = |shop_scope| {
        PackageEnvironment::new(
            [
                (inventory.package.clone(), PackageScope::default()),
                (shop.package.clone(), shop_scope),
            ]
            .into(),
        )
        .unwrap()
    };
    let mut builder = KagariEngine::builder().unwrap();
    // Source publication copies authored bytes without editorial or runtime dependencies.
    let project = ExportProject::new("", "shop", "shop");
    let output = project.declarations_dir();
    export_declarations(&declarations[1..], &output).unwrap();
    assert_eq!(
        fs::read_to_string(output.join("shop/api.kgr")).unwrap(),
        shop_source
    );

    let error = builder
        .install_source_providers(
            &declarations,
            scopes(PackageScope {
                dependency_aliases: [("warehouse".into(), inventory.package.clone())].into(),
                ..Default::default()
            }),
            vec![bindings()],
            Default::default(),
            &Default::default(),
        )
        .unwrap_err();
    assert!(
        matches!(error, EmbeddingError::ProviderBinding(_)) && error.to_string().contains("items"),
        "{error:?}"
    );
    let packages = scopes(PackageScope {
        dependency_aliases: [("items".into(), inventory.package.clone())].into(),
        ..Default::default()
    });
    builder
        .install_source_providers(
            &declarations,
            packages.clone(),
            vec![bindings()],
            Default::default(),
            &Default::default(),
        )
        .unwrap();
    let engine = builder.build().unwrap().new_session(Default::default());
    let file = engine
        .set_source(
            "memory://shop-client.kgr",
            include_str!("../../../tests/fixtures/embedding/registration-sources/shop.kgr").into(),
            SourceLayer::Base,
        )
        .unwrap();
    let snapshot = engine.source_snapshot();
    let caller = snapshot
        .file(file)
        .unwrap()
        .module_identity()
        .package
        .clone();
    let source = select_provider(
        snapshot.with_packages(packages),
        &caller,
        "shop",
        &shop.package,
    );
    let checked = engine
        .compile_snapshot(source, file, &Default::default())
        .unwrap();
    let program = engine.prepare(&checked, Default::default()).unwrap();
    let context = ExecutionContext::default();
    let mut runtime = engine.runtime(context.clone());
    let loaded = runtime
        .load_program(program.program(), Default::default())
        .unwrap();
    assert_eq!(
        runtime
            .execute_typed::<_, i32>(&loaded, ProgramEntry::Main, (), &context)
            .unwrap(),
        42
    );
}

#[test]
fn importer_resolves_its_selected_package_when_the_document_arrives() {
    let engine = KagariEngine::default();
    let [app, support, rules] = ["app", "support", "rules-v1"].map(|name| ModuleIdentity {
        package: PackageId(name.into()),
        path: vec![],
    });
    let insert = |name, owner, text: &str| {
        engine.bind_module(name, owner).unwrap();
        engine
            .set_source(name, text.into(), SourceLayer::Base)
            .unwrap()
    };
    let root = insert(
        "memory://deferred-caller.kgr",
        app.clone(),
        include_str!("../../../tests/fixtures/embedding/registration-sources/deferred-caller.kgr"),
    );
    let importer = insert(
        "memory://deferred-importer.kgr",
        support.clone(),
        include_str!(
            "../../../tests/fixtures/embedding/registration-sources/deferred-importer.kgr"
        ),
    );
    let alias = |name: &str, target: &ModuleIdentity| PackageScope {
        dependency_aliases: [(name.into(), target.package.clone())].into(),
        ..Default::default()
    };
    let packages = PackageEnvironment::new(
        [
            (app.package, alias("selected", &support)),
            (support.package, alias("rules", &rules)),
            (rules.package.clone(), PackageScope::default()),
        ]
        .into(),
    )
    .unwrap();
    let missing = engine.source_snapshot().with_packages(packages.clone());
    let cancel = Default::default();
    let assert_missing = || {
        let error = engine
            .compile_snapshot(missing.clone(), root, &cancel)
            .unwrap_err();
        assert!(
            matches!(&error, EmbeddingError::Diagnostics { diagnostics }
            if diagnostics.iter().any(|diagnostic| diagnostic.message.contains("rules")
                && diagnostic.span.is_some_and(|span| span.file == importer))),
            "{error:?}"
        );
    };
    assert_missing();
    insert(
        "memory://deferred-rules.kgr",
        rules,
        include_str!("../../../tests/fixtures/embedding/registration-sources/deferred-rules.kgr"),
    );
    let checked = engine
        .compile_snapshot(
            engine.source_snapshot().with_packages(packages),
            root,
            &cancel,
        )
        .unwrap();
    assert_missing();
    let program = engine.prepare(&checked, Default::default()).unwrap();
    let mut runtime = engine.runtime(ExecutionContext::default());
    let loaded = runtime
        .load_program(program.program(), Default::default())
        .unwrap();
    assert_eq!(
        runtime
            .execute_typed::<(), i32>(&loaded, ProgramEntry::Main, (), &Default::default())
            .unwrap(),
        42
    );
}

#[test]
fn task_navigation_uses_canonical_authored_members_and_docs() {
    let engine = standard_session();
    let text = include_str!("../../../tests/fixtures/embedding/registration-sources/tasks.kgr");
    let file = engine
        .set_source("memory://tasks.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = engine
        .analyze(
            engine
                .prepare_session_snapshot(&Default::default())
                .unwrap(),
            &Default::default(),
        )
        .unwrap();
    snapshot.check_program(file, &Default::default()).unwrap();
    let owner = namespaces::module("core", "task");
    for (name, occurrence, expected_docs, signature) in [
        (
            "cancel",
            "cancel(",
            "Request cooperative cancellation",
            "native fn cancel(self)",
        ),
        (
            "spawn",
            "spawn(",
            "Admit a zero-argument factory",
            "native fn spawn<T>",
        ),
        (
            "Task",
            "Task<i32>",
            "A scope-owned execution handle",
            "native type Task<T>",
        ),
        (
            "TaskScope",
            "TaskScope",
            "A host-created capability",
            "native type TaskScope",
        ),
        (
            "SpawnError",
            "SpawnError",
            "A failed Task admission",
            "enum SpawnError",
        ),
    ] {
        let documentation = snapshot
            .queries()
            .documentation_at(file, text.find(occurrence).unwrap())
            .unwrap();
        let DeclarationId::Definition(actual) = documentation.declaration.id else {
            panic!("canonical declaration for {name}");
        };
        let actual = snapshot.definitions().resolve(actual).unwrap();
        assert_eq!(actual.module(), &owner);
        assert_eq!(actual.last().unwrap().name, name);
        let location = documentation.declaration.source_location().unwrap();
        let source = snapshot.source(location.file).unwrap();
        assert_eq!(source.module_identity(), &owner);
        let range = source.local_range(location).unwrap();
        assert_eq!(&source.text()[range.start..range.end], name);
        assert!(documentation.documentation.starts_with(expected_docs));
        let written = documentation.written_signature;
        assert!(written.contains(signature), "{name}: {written}");
    }
    let future = snapshot
        .queries()
        .documentation_at(file, text.find("Future").unwrap())
        .unwrap();
    let DeclarationId::Definition(id) = future.declaration.id else {
        panic!("canonical Future declaration")
    };
    let identity = snapshot.definitions().resolve(id).unwrap();
    assert_eq!(identity.module(), &namespaces::module("core", "future"));
    let location = future.declaration.source_location().unwrap();
    let source = snapshot.source(location.file).unwrap();
    assert_eq!(source.name(), "kagari-core:///core/future.kgr");
    let range = source.local_range(location).unwrap();
    assert_eq!(&source.text()[range.start..range.end], "Future");
    assert!(!future.documentation.is_empty());
}

const ANSWER_PROVIDER: &str =
    include_str!("../../../tests/fixtures/embedding/registration-sources/answer-provider.kgr");

fn answer_binding(declaration: &SourceModuleDecl) -> NativeBindings<'_> {
    let mut bindings = NativeBindings::new(declaration);
    bindings
        .bind(
            NativeTarget::Function { name: "answer" },
            |_: &mut NativeContext<'_>, (): ()| Ok(42i32),
        )
        .unwrap();
    bindings
}

#[test]
fn authored_documentation_edits_preserve_artifact_binding() {
    let owner = namespaces::module("application", "api");
    let before = SourceModuleDecl::from_source(owner.clone(), ANSWER_PROVIDER).unwrap();
    let edited = ANSWER_PROVIDER.replace(
        "The answer supplied by the host.",
        "The answer configured for this installation.",
    );
    assert_ne!(edited, ANSWER_PROVIDER);
    let after = SourceModuleDecl::from_source(owner.clone(), &edited).unwrap();
    let original = single_provider(answer_binding(&before));
    let changed = single_provider(answer_binding(&after));
    let checked = check_with_provider(
        &original,
        "memory://doc-compat.kgr",
        ANSWER,
        "application",
        &owner.package,
    );
    let artifact = original
        .emit_artifact(&checked, Default::default())
        .unwrap();
    let program =
        Program::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
    let context = ExecutionContext::default();
    let mut runtime = changed.runtime(context.clone());
    let loaded = runtime.load_program(&program, Default::default()).unwrap();
    let result: i32 = runtime
        .execute_typed(&loaded, ProgramEntry::Main, (), &context)
        .unwrap();
    assert_eq!(result, 42);
}

#[test]
fn failed_authored_provider_batch_is_atomic() {
    let owner = namespaces::module("application", "api");
    let declaration = SourceModuleDecl::from_source(owner.clone(), ANSWER_PROVIDER).unwrap();
    let packages =
        PackageEnvironment::new([(owner.package.clone(), PackageScope::default())].into()).unwrap();
    let mut builder = KagariEngine::builder().unwrap();
    let duplicate = [declaration.clone(), declaration.clone()];
    let error = builder
        .install_source_providers(
            &duplicate,
            packages.clone(),
            vec![answer_binding(&duplicate[0])],
            Default::default(),
            &Default::default(),
        )
        .unwrap_err();
    assert!(matches!(
        error,
        EmbeddingError::SourceDatabase {
            error: SourceDatabaseError::DuplicateCapturedSource
        }
    ));
    builder
        .install_source_providers(
            slice::from_ref(&declaration),
            packages,
            vec![answer_binding(&declaration)],
            Default::default(),
            &Default::default(),
        )
        .unwrap();
    let engine = builder.build().unwrap();
    let checked = check_with_provider(
        &engine,
        "memory://atomic.kgr",
        ANSWER,
        "application",
        &owner.package,
    );
    engine.prepare(&checked, Default::default()).unwrap();
}
