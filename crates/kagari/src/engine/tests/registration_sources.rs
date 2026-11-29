#![cfg(feature = "source")]
use crate::test_support::standard::standard_library;
use crate::{
    context::ExecutionContext,
    declaration_export::{ModuleDecl as SourceModuleDecl, export_declarations},
    engine::{KagariEngine, builder::KagariEngineBuilder},
    error::EmbeddingError,
    program::Program,
};
use kagari_analyzer::{AnalyzerQueries, workspace::EditorWorkspace};
use kagari_common::identity::{ModuleIdentity, PackageDependency, PackageId};
use kagari_hir::{
    analysis::AnalysisSnapshot,
    declarations::DeclarationId,
    imports::environment::{ImportEnvironment, ModuleScope},
    native::render::DeclarationExport,
};

use kagari_runtime::{
    error::RuntimeErrorKind,
    module::entry::ProgramEntry,
    native::{
        assembly::{ModuleDefinition, ModuleSetBuilder},
        binding::{Codec, NativeBinding, NativeResult},
        builder::ModuleBuilder,
        context::NativeCall,
        conversion::KagariType,
        declarations::FunctionDecl,
        module::{NativeModule, NativePackage},
        typed::NativeContext,
        types::Type,
    },
};
use kagari_source::{
    declaration_tree::DEFAULT_DIRECTORY,
    identity::FileId,
    source::SourceFile,
    source_database::{SourceLayer, normalize_source_name},
};
use kagari_stdlib::namespaces;
use kagari_types::{
    declaration::{
        TypeDefKind, VariantDef,
        module::ModuleDecl,
        names::{ExportName, NameNamespace},
        package::DeclarationPackage,
    },
    language::{self, Protocol},
    ty::Ty,
};
use std::{
    fs,
    path::{Path, PathBuf},
    process,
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
fn typed_registration_checks_structurally_and_exports_docs_to_distinct_files() {
    let mut declarations = Vec::new();
    let mut builder = KagariEngine::builder().unwrap();
    for owner in ["application::typed", "application::twin"] {
        let mut module = ModuleBuilder::new(owner, builder.declarations()).unwrap();
        module.documentation("# Text tools\n\nOwned Unicode text conversions.");
        let registered_function = module
            .define_function(
                FunctionDecl::new("duplicate")
                    .documentation(
                        DOC.to_owned()
                            + "\n\n# Parameters\n"
                            + "\n## `text`\n\n"
                            + "Input text.\n\nUnicode is preserved."
                            + "\n"
                            + "\n\n# Returns\n\n"
                            + "Two independent strings.\n\n```kgr\nduplicate(\"雪\")\n```",
                    )
                    .parameter(
                        "text",
                        <String>::kagari_type(module.declarations()).unwrap(),
                    )
                    .returns(<(String, String)>::kagari_type(module.declarations()).unwrap()),
            )
            .unwrap();
        module
            .bind(
                registered_function,
                |_: &mut NativeContext<'_>, (text,): (String,)| -> NativeResult<(String, String)> {
                    Ok((text.clone(), text))
                },
            )
            .unwrap();
        let module = module.finish().unwrap();
        declarations.push(module.to_declaration());
        builder.install(module).unwrap();
    }
    let engine = builder.build().unwrap();
    let text = include_str!("../../../tests/fixtures/embedding/registration-sources/typed.kgr");
    let project = ExportProject::new(text, "application", "application");
    let output = project.declarations_dir();
    let package = DeclarationPackage::new(
        declarations[0].records().identity.package.clone(),
        [],
        declarations.iter(),
    );
    let cancel = Default::default();
    let batch = DeclarationExport::assemble(&[package], &cancel).unwrap();
    let sources: Vec<_> = batch
        .modules()
        .map(|owner| {
            let rendered = batch.render(owner, &cancel).unwrap();
            SourceModuleDecl::from_source(owner.clone(), rendered.text).unwrap()
        })
        .collect();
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
    assert_eq!(module_doc.location.unwrap().file, target.id());
    let compiler = engine
        .declarations(engine.source_snapshot(), &Default::default())
        .unwrap();
    let owner = compiler
        .files()
        .find(|file| file.source().module_identity() == target.module_identity())
        .unwrap();
    assert!(owner.lowered().source_surface().is_none());
    let range = target
        .local_range(doc.declaration.source_location().unwrap())
        .unwrap();
    assert_eq!(&target.text()[range.start..range.end], "duplicate");

    let artifact = engine
        .compile_to_artifact(
            SourceFile::new("memory://typed-run.kgr", text),
            Default::default(),
        )
        .unwrap();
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
    let mut builder = KagariEngine::builder().unwrap();
    let target = language::identity(Protocol::PartialEq);
    let origin = builder
        .declarations()
        .authored_origin(&target.module)
        .unwrap();
    let mut set = ModuleSetBuilder::new(builder.declarations()).unwrap();
    let facade = ModuleIdentity {
        package: PackageId("host/application".into()),
        path: vec!["cmp".into()],
    };
    set.add(ModuleDefinition::new(facade.clone(), |module| {
        module.package_alias("application");
        module.export_path(
            ExportName::new(NameNamespace::Type, "Comparable"),
            language::identity(Protocol::PartialEq),
        )
    }))
    .unwrap();
    let modules = set.finish().unwrap().into_modules().unwrap();
    let declarations: Vec<_> = modules.iter().map(NativeModule::to_declaration).collect();
    builder.install_all(modules).unwrap();
    assert_eq!(
        builder.declarations().authored_origin(&target.module),
        Some(origin)
    );

    let mut scope = ModuleScope::default();
    scope
        .packages
        .dependency_aliases
        .insert("foundation".into(), target.module.package.clone());
    scope.dependencies.insert(target.module.clone());
    let client = ModuleIdentity::single_file("client");
    let rules = ModuleIdentity::single_file("rules");
    let mut client_scope = ModuleScope::default();
    client_scope
        .packages
        .dependency_aliases
        .insert("sdk".into(), facade.package.clone());
    client_scope
        .dependencies
        .extend([rules.clone(), facade.clone()]);
    builder.import_environment(ImportEnvironment {
        modules: [(facade.clone(), scope), (client.clone(), client_scope)].into(),
    });
    let engine = builder.build().unwrap();
    let name = "memory://facade-client.kgr";
    let text = include_str!("../../../tests/fixtures/embedding/registration-sources/facade.kgr");
    engine.bind_module(name, client.clone()).unwrap();
    let file = engine
        .set_source(name, text.into(), SourceLayer::Base)
        .unwrap();
    assert!(
        matches!(engine.declarations(engine.source_snapshot(), &Default::default()),
        Err(EmbeddingError::Source { message }) if message.contains(&format!("missing dependency {rules} of {client}")))
    );
    engine.bind_module("rules.kgr", rules).unwrap();
    engine
        .set_source("rules.kgr", String::new(), SourceLayer::Base)
        .unwrap();
    engine
        .compile_snapshot(engine.source_snapshot(), file, &Default::default())
        .unwrap();

    let project = ExportProject::new(text, "sdk", "host/application");
    let output = project.declarations_dir();
    let package = DeclarationPackage::new(facade.package.clone(), [], declarations.iter());
    let cancel = Default::default();
    let batch = DeclarationExport::assemble(&[package], &cancel).unwrap();
    let rendered = batch.render(&facade, &cancel).unwrap().text;
    assert!(
        rendered.contains("pub use core::cmp::PartialEq as Comparable;"),
        "{rendered}"
    );
    let source = SourceModuleDecl::from_source(facade, &rendered).unwrap();
    export_declarations(&[source], &output).unwrap();
    assert_eq!(
        fs::read_to_string(output.join("host%2fapplication/cmp.kgr")).unwrap(),
        rendered
    );
    let (snapshot, file) = project.analyze();
    snapshot.check_program(file, &Default::default()).unwrap();
    let declaration = snapshot
        .queries()
        .definition_at(file, text.rfind("Comparable").unwrap())
        .unwrap();
    let location = declaration.source_location().unwrap();
    let source = snapshot.source(location.file).unwrap();
    assert_eq!(source.name(), "kagari-core:///cmp.kgr");
    assert_eq!(
        &source.text()[location.range.start..location.range.end],
        "PartialEq"
    );
}

#[test]
fn callback_package_reexports_through_its_own_dependency_name() {
    let mut builder = KagariEngine::builder().unwrap();
    let inventory = ModuleIdentity {
        package: PackageId("opaque/inventory@1".into()),
        path: vec!["api".into()],
    };
    let shop = ModuleIdentity {
        package: PackageId("shop".into()),
        path: vec!["api".into()],
    };
    let mut set = ModuleSetBuilder::new(builder.declarations()).unwrap();
    set.add(
        ModuleDefinition::new(inventory.clone(), |module| {
            module.package_alias("warehouse");
            module.define_type("Token", TypeDefKind::Enum, 0, |ty, _| {
                ty.variants.push(VariantDef {
                    name: "Ready".into(),
                    payload: vec![],
                    reports_failure: false,
                    shape: Default::default(),
                });
                Ok(())
            })?;
            Ok(())
        })
        .with_type_header("Token", TypeDefKind::Enum, 0),
    )
    .unwrap();
    let owner = inventory.clone();
    set.add(ModuleDefinition::new(shop.clone(), move |module| {
        let token = module.reference_type(&owner, "Token")?;
        module.export(ExportName::new(NameNamespace::Type, "Item"), token.id())?;
        module.define_function(
            FunctionDecl::new("answer")
                .returns(Type::i32())
                .implementation_send(NativeBinding::new(
                    vec![],
                    Codec::Exact(Type::i32()),
                    |_| Ok(42_i32.into()),
                )),
        )?;
        Ok(())
    }))
    .unwrap();
    let modules = set.finish().unwrap().into_modules().unwrap();
    let packages = [
        (&inventory, vec![]),
        (
            &shop,
            vec![PackageDependency {
                name: "items".into(),
                target: inventory.package.clone(),
            }],
        ),
    ]
    .map(|(owner, dependencies)| NativePackage {
        id: owner.package.clone(),
        dependencies,
        modules: modules
            .iter()
            .filter(|m| m.declaration().identity == *owner)
            .cloned()
            .collect(),
    });
    let cancel = Default::default();
    let batch = DeclarationExport::assemble(
        &packages.each_ref().map(NativePackage::declarations),
        &cancel,
    )
    .unwrap();
    let rendered = batch.render(&shop, &cancel).unwrap().text;
    assert!(
        rendered.contains("pub use items::api::Token as Item;"),
        "{rendered}"
    );
    // Source publication does not need the `items` edge or the inventory provider.
    let project = ExportProject::new("", "shop", "shop");
    let output = project.declarations_dir();
    let source = SourceModuleDecl::from_source(shop.clone(), &rendered).unwrap();
    export_declarations(&[source], &output).unwrap();
    assert_eq!(
        fs::read_to_string(output.join("shop/api.kgr")).unwrap(),
        rendered
    );
    let mut unbound = packages.clone();
    unbound[1].dependencies.clear();
    let mut invalid = KagariEngine::builder().unwrap();
    invalid.install_packages(&unbound).unwrap();
    assert!(
        matches!(invalid.build(), Err(EmbeddingError::Source { message }) if message.contains("no package spelling") && message.contains("opaque/inventory@1"))
    );
    builder.install_packages(&packages).unwrap();
    let engine = builder.build().unwrap().new_session(Default::default());
    let checked = engine
        .declarations(engine.source_snapshot(), &Default::default())
        .unwrap();
    let scope = &checked.import_environment().modules[&shop];
    assert_eq!(
        scope.packages.dependency_aliases.get("items"),
        Some(&inventory.package)
    );
    assert!(!scope.packages.dependency_aliases.contains_key("warehouse"));
    let metadata = checked
        .native_modules()
        .iter()
        .find(|m| m.records().identity == shop)
        .unwrap();
    let view = checked
        .render_native_document(metadata, &Default::default())
        .unwrap();
    assert!(
        view.text.contains("pub use items::api::Token as Item;"),
        "{}",
        view.text
    );
    let source = SourceFile::new(
        "memory://shop-client.kgr",
        include_str!("../../../tests/fixtures/embedding/registration-sources/shop.kgr"),
    );
    let program = engine
        .compile_to_program(source, Default::default())
        .unwrap();
    let context = ExecutionContext::default();
    let mut runtime = engine.runtime(context.clone());
    let loaded = runtime.load_program(&program, Default::default()).unwrap();
    assert_eq!(
        runtime
            .execute_typed::<_, i32>(&loaded, ProgramEntry::Main, (), &context)
            .unwrap(),
        42
    );
}

#[test]
fn construction_rejects_invalid_bindings_of_present_importers() {
    let mut builder = KagariEngine::builder().unwrap();
    let owner = language::identity(Protocol::PartialEq).module;
    let mut invalid = ModuleScope::default();
    invalid
        .packages
        .dependency_aliases
        .insert("Self".into(), owner.package.clone());
    let pending = ModuleScope {
        dependencies: [ModuleIdentity::single_file("rules")].into(),
        ..Default::default()
    };
    builder.import_environment(ImportEnvironment {
        modules: [
            (ModuleIdentity::single_file("client"), pending),
            (owner, invalid),
        ]
        .into(),
    });
    let Err(EmbeddingError::Source { message }) = builder.build() else {
        panic!("expected a source error for the present importer's reserved alias");
    };
    assert_eq!(
        message,
        r#"NativeApi(DeclarationError("invalid package binding Self"))"#
    );
}

#[test]
fn registered_importers_wait_for_project_preludes_and_deferred_packages() {
    let mut builder = KagariEngine::builder().unwrap();
    let support = ModuleBuilder::new("support::api", builder.declarations())
        .unwrap()
        .finish()
        .unwrap();
    let app = application(&builder, DOC);
    let support_id = support.declaration().identity.clone();
    let app_id = app.declaration().identity.clone();
    let rules = ModuleIdentity::single_file("rules");
    let mut app_scope = ModuleScope::default();
    app_scope
        .packages
        .dependency_aliases
        .insert("selected".into(), support_id.package.clone());
    let support_scope = ModuleScope {
        preludes: [rules.clone()].into(),
        ..Default::default()
    };
    let imports = ImportEnvironment {
        modules: [(app_id, app_scope), (support_id.clone(), support_scope)].into(),
    };
    builder.install_all([app, support]).unwrap();
    builder.import_environment(imports.clone());
    let engine = builder.build().unwrap().new_session(Default::default());
    assert!(
        matches!(engine.declarations(engine.source_snapshot(), &Default::default()),
        Err(EmbeddingError::Source { message }) if message.contains(&format!("missing dependency {rules} of {support_id}")))
    );
    engine.bind_module("rules.kgr", rules).unwrap();
    engine
        .set_source("rules.kgr", String::new(), SourceLayer::Base)
        .unwrap();
    let snapshot = engine
        .declarations(engine.source_snapshot(), &Default::default())
        .unwrap();
    assert_eq!(snapshot.native_modules().len(), 2);
    for (owner, scope) in imports.modules {
        assert_eq!(
            snapshot.import_environment().modules.get(&owner),
            Some(&scope)
        );
    }
}

fn application(builder: &KagariEngineBuilder, doc: &str) -> NativeModule {
    let mut module = ModuleBuilder::new("application::api", builder.declarations()).unwrap();
    module.documentation(doc);

    let function = module
        .define_function(
            FunctionDecl::new("answer")
                .documentation(doc)
                .returns(Type::i32()),
        )
        .unwrap();
    module
        .bind(function, |_cx: &mut NativeCall<'_>| Ok(42i32))
        .unwrap();
    module.finish().unwrap()
}

#[test]
fn task_navigation_uses_canonical_authored_members_and_docs() {
    let engine = KagariEngine::with_native_modules(
        Default::default(),
        standard_library().modules().unwrap(),
    )
    .unwrap();
    let text = "fn stop(task: std::task::Task<i32>) { task.cancel(); } fn submit(scope: TaskScope) -> Result<Task<i32>, SpawnError> { scope.spawn(async || 42) } fn retain(future: Future<i32>) -> Future<i32> { future }";
    let file = engine
        .set_source("memory://tasks.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = engine
        .analyze(engine.source_snapshot(), &Default::default())
        .unwrap();
    snapshot.check_program(file, &Default::default()).unwrap();
    let declarations = standard_library().declarations().declarations();
    for (receiver_name, member) in [("Task", "cancel"), ("TaskScope", "spawn")] {
        let owner = declarations
            .iter()
            .find(|module| module.records().identity == namespaces::module("core", "task"))
            .unwrap();
        let (index, implementation) = owner
            .records()
            .implementations
            .iter()
            .enumerate()
            .find(|(_, implementation)| {
                let Ty::NativeObject(receiver) = &implementation.for_type else {
                    return false;
                };
                implementation.trait_type.is_none()
                    && owner
                        .definitions()
                        .resolve(receiver.declaration)
                        .unwrap()
                        .last()
                        .unwrap()
                        .name
                        == receiver_name
            })
            .unwrap();
        assert!(
            implementation
                .methods
                .iter()
                .any(|method| method.name == member)
        );
        let expected = ModuleDecl::method_id(
            owner
                .records()
                .implementation_id(index, owner.definitions())
                .unwrap(),
            member,
            owner.definitions(),
        )
        .unwrap();
        let documentation = snapshot
            .queries()
            .documentation_at(file, text.find(&format!("{member}(")).unwrap())
            .unwrap();
        let DeclarationId::Definition(actual) = documentation.declaration.id else {
            panic!("canonical method declaration")
        };
        let actual = snapshot.definitions().resolve(actual).unwrap();
        let identity = owner.definitions().resolve(expected).unwrap();
        assert_eq!(actual.module(), identity.module());
        assert_eq!(
            actual.segments().collect::<Vec<_>>(),
            identity.segments().collect::<Vec<_>>()
        );
        assert_eq!(
            documentation.documentation,
            owner.records().documentation[&expected]
        );
        assert!(documentation.declaration.source_location().is_none());
        assert!(documentation.written_signature.is_none());
    }
    let owner = declarations
        .iter()
        .find(|module| module.records().identity == namespaces::module("core", "task"))
        .unwrap();
    for name in ["Task", "TaskScope", "SpawnError"] {
        let ty = owner
            .records()
            .types
            .iter()
            .find(|ty| ty.name == name)
            .unwrap();
        let expected = owner
            .records()
            .definition(ty.kind.definition_kind(), name, owner.definitions())
            .unwrap();
        let offset = text
            .find(if name == "Task" { "Task<i32>" } else { name })
            .unwrap();
        let documentation = snapshot.queries().documentation_at(file, offset).unwrap();
        let DeclarationId::Definition(actual) = documentation.declaration.id else {
            panic!("canonical type declaration")
        };
        let actual = snapshot.definitions().resolve(actual).unwrap();
        let identity = owner.definitions().resolve(expected).unwrap();
        assert_eq!(actual.module(), identity.module());
        assert_eq!(
            actual.segments().collect::<Vec<_>>(),
            identity.segments().collect::<Vec<_>>()
        );
        assert_eq!(
            documentation.documentation,
            owner.records().documentation[&expected]
        );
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
    assert_eq!(source.name(), "kagari-core:///future.kgr");
    let range = source.local_range(location).unwrap();
    assert_eq!(&source.text()[range.start..range.end], "Future");
    assert!(!future.documentation.is_empty());
}

#[test]
fn registered_documentation_edits_preserve_artifact_binding() {
    let original = KagariEngine::builder().unwrap();
    let before = application(&original, DOC);
    let after = application(&original, "# Changed\n\nNew documentation.");
    let original = KagariEngine::with_native_modules(Default::default(), vec![before]).unwrap();
    let changed = KagariEngine::with_native_modules(Default::default(), vec![after]).unwrap();
    let artifact = original
        .compile_to_artifact(
            SourceFile::new("memory://doc-compat.kgr", ANSWER),
            Default::default(),
        )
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
fn failed_registration_batch_is_atomic() {
    let mut builder = KagariEngine::builder().unwrap();
    let module = application(&builder, DOC);
    let error = builder
        .install_all([module.clone(), module.clone()])
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ModuleValidation);
    assert!(
        error
            .to_string()
            .contains("duplicate native module identity")
    );
    builder.install(module).unwrap();
    let engine = builder.build().unwrap();
    engine
        .compile_source(SourceFile::new("memory://atomic.kgr", ANSWER))
        .unwrap();
}
