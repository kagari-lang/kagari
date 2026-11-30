#![cfg(feature = "source")]
use crate::{
    context::ExecutionContext,
    declaration_export::ModuleDecl,
    engine::{
        KagariEngine,
        source::CheckedModule,
        source_bindings::{NativeBindings, NativeTarget},
    },
    error::EmbeddingError,
    program::Program,
};
use kagari_common::identity::{ModuleIdentity, PackageId};
use kagari_runtime::{
    error::RuntimeErrorKind,
    module::entry::ProgramEntry,
    native::{
        binding::NativeResult, builder::ModuleBuilder, catalog::DeclarationCatalog,
        conversion::context::ConversionContext, declarations::FunctionDecl,
        installation::source::HostRegistrations, typed::NativeContext, types::Type,
    },
};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source::SourceFile,
    source_database::{
        SourceDatabase, SourceDatabaseError, SourceLayer, SourceNameError, SourceSnapshot,
    },
};
use kagari_syntax::parser::ParseLimits;
use std::{env, error::Error, fs, io, path::Path, process::Command, slice};

#[test]
fn constructors_do_not_install_implicit_library_providers() {
    let engines = [
        KagariEngine::default(),
        KagariEngine::new(Default::default()),
        KagariEngine::builder().unwrap().build().unwrap(),
    ];
    for engine in engines {
        let error = engine
            .compile_source(SourceFile::new(
                "memory://no-implicit-std.kgr",
                "fn main() { use std::task; }",
            ))
            .unwrap_err();
        assert!(matches!(error, EmbeddingError::Diagnostics { diagnostics }
            if diagnostics.iter().any(|diagnostic| diagnostic.message.contains("std"))));
        let artifact = engine
            .compile_to_artifact(
                SourceFile::new(
                    "memory://point.kgr",
                    include_str!(
                        "../../../tests/fixtures/embedding/installation/authored-point.kgr"
                    ),
                ),
                Default::default(),
            )
            .unwrap();
        let program =
            Program::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
        let context = ExecutionContext::default();
        let mut runtime = engine.runtime(context.clone());
        let loaded = runtime.load_program(&program, Default::default()).unwrap();
        let result = runtime
            .execute(&loaded, ProgramEntry::Main, &[], &context)
            .unwrap();
        assert_eq!(result.return_value.as_bool(), Some(true));
    }
}

pub(super) fn single_provider(bindings: NativeBindings<'_>) -> KagariEngine {
    let declaration = bindings.declaration();
    let packages = PackageEnvironment::new(
        [(
            declaration.identity().package.clone(),
            PackageScope::default(),
        )]
        .into(),
    )
    .unwrap();
    let mut builder = KagariEngine::builder().unwrap();
    builder
        .install_source_providers(
            slice::from_ref(declaration),
            packages,
            vec![bindings],
            HostRegistrations::default(),
            &Default::default(),
        )
        .unwrap();
    builder.build().unwrap()
}

pub(super) fn select_provider(
    snapshot: SourceSnapshot,
    caller: &PackageId,
    alias: &str,
    provider: &PackageId,
) -> SourceSnapshot {
    let mut scopes = snapshot.packages().scopes().clone();
    scopes.entry(provider.clone()).or_default();
    scopes
        .entry(caller.clone())
        .or_default()
        .dependency_aliases
        .insert(alias.into(), provider.clone());
    snapshot.with_packages(PackageEnvironment::new(scopes).unwrap())
}

pub(super) fn check_with_provider(
    engine: &KagariEngine,
    name: &str,
    text: &str,
    alias: &str,
    provider: &PackageId,
) -> CheckedModule {
    let file = engine
        .set_source(name, text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = engine.source_snapshot();
    let caller = snapshot
        .file(file)
        .unwrap()
        .module_identity()
        .package
        .clone();
    let source = select_provider(snapshot, &caller, alias, provider);
    engine
        .compile_snapshot(source, file, &Default::default())
        .unwrap()
}

fn provider(declaration: &ModuleDecl, answer: i32) -> KagariEngine {
    let mut bindings = NativeBindings::new(declaration);
    bindings
        .bind(
            NativeTarget::Function { name: "read" },
            move |_: &mut NativeContext<'_>, (): ()| Ok(answer),
        )
        .unwrap();
    single_provider(bindings)
}

#[test]
fn sessions_retain_exact_providers_without_inheriting_source_or_query_settings() {
    // Equal module identities do not authorize sharing bindings across engines.
    let declaration = ModuleDecl::from_source(
        ModuleIdentity {
            package: PackageId("application".into()),
            path: vec!["answer".into()],
        },
        include_str!("../../../tests/fixtures/embedding/installation/session-provider.kgr"),
    )
    .unwrap();
    let first = provider(&declaration, 42);
    let second = provider(&declaration, 99);
    let stale = first
        .set_source(
            "memory://stale.kgr",
            "fn stale() {}".into(),
            SourceLayer::Base,
        )
        .unwrap();
    first.set_parse_limits(ParseLimits {
        max_nesting: 0,
        ..Default::default()
    });

    for (engine, answer) in [(&first, 42), (&second, 99)] {
        let session = engine.new_session(Default::default());
        assert_eq!(session.source_snapshot().files().count(), 0);
        let file = session
            .set_source(
                "memory://same.kgr",
                "use application::answer::read; fn main() -> i32 { read() }".into(),
                SourceLayer::Base,
            )
            .unwrap();
        let source = session.source_snapshot();
        let caller = &source.file(file).unwrap().module_identity().package;
        let source = select_provider(
            source.clone(),
            caller,
            "application",
            &declaration.identity().package,
        );
        let snapshot = session
            .analyze(source.clone(), &Default::default())
            .unwrap();
        assert!(snapshot.file(stale).is_none());
        assert!(snapshot.files().any(|file| {
            file.source().module_identity() == declaration.identity()
                && file.source().text() == declaration.text()
        }));
        let checked = session
            .compile_snapshot(source, file, &Default::default())
            .unwrap();
        let artifact = session.emit_artifact(&checked, Default::default()).unwrap();
        let program =
            Program::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
        let context = ExecutionContext::default();
        let mut runtime = session.runtime(context.clone());
        let loaded = runtime.load_program(&program, Default::default()).unwrap();
        let result = runtime
            .execute(&loaded, ProgramEntry::Main, &[], &context)
            .unwrap();
        assert_eq!(result.return_value.as_i32().unwrap(), answer);
    }
    // Forking did not mutate the parent's parser configuration or source database.
    assert_eq!(first.source_snapshot().files().count(), 1);
    assert!(
        first
            .compile_to_artifact(
                SourceFile::new("limited.kgr", "fn main() {}"),
                Default::default()
            )
            .is_err()
    );
}

#[test]
fn explicit_source_root_preserves_names_capture_and_fresh_sessions() {
    let mut builder = KagariEngine::builder().unwrap();
    builder
        .source_root("/host-owned/../virtual-project")
        .unwrap();
    for invalid in ["relative", "memory://root"] {
        assert!(matches!(
            builder.source_root(invalid),
            Err(EmbeddingError::SourceDatabase {
                error: SourceDatabaseError::RootRequiresAbsolutePath,
            })
        ));
    }
    assert!(matches!(
        builder.source_root("file:relative"),
        Err(EmbeddingError::SourceDatabase {
            error: SourceDatabaseError::Name(SourceNameError::FileUriRequiresAbsolutePath),
        })
    ));
    let engine = builder.build().unwrap();
    let id = engine
        .set_source("src/../main.kgr", "fn main() {}".into(), SourceLayer::Base)
        .unwrap();
    let captured = engine.source_snapshot();
    assert_eq!(
        captured.file(id).unwrap().name(),
        "/virtual-project/main.kgr"
    );
    assert_eq!(
        engine
            .set_source(
                "/virtual-project/main.kgr",
                "fn main() { missing; }".into(),
                SourceLayer::Overlay
            )
            .unwrap(),
        id
    );
    assert_eq!(captured.file(id).unwrap().text(), "fn main() {}");
    engine
        .compile_snapshot(captured, id, &Default::default())
        .unwrap();
    assert!(
        engine
            .compile_snapshot(engine.source_snapshot(), id, &Default::default())
            .is_err()
    );

    let session = engine.new_session(Default::default());
    assert_eq!(session.source_snapshot().files().count(), 0);
    let virtual_name = "MEMORY://Host/../Main%2F?Version=One#Part";
    session
        .compile_to_artifact(
            SourceFile::new(virtual_name, "fn main() -> i32 { 42 }"),
            Default::default(),
        )
        .unwrap();
    let snapshot = session.source_snapshot();
    assert_eq!(
        snapshot.files().next().unwrap().name(),
        "memory://Host/../Main%2F?Version=One#Part"
    );
    let relative = session
        .set_source("other.kgr", "fn other() {}".into(), SourceLayer::Base)
        .unwrap();
    assert_eq!(
        session.source_snapshot().file(relative).unwrap().name(),
        "/virtual-project/other.kgr"
    );
    assert_eq!(engine.source_snapshot().files().count(), 1);
}

#[test]
fn load_source_preserves_the_filesystem_error() {
    let engine = KagariEngine::default();
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml/missing.kgr");
    let expected = fs::read_to_string(&path).unwrap_err();
    let error = engine.load_source(path.to_str().unwrap()).unwrap_err();
    let EmbeddingError::SourceDatabase {
        error: SourceDatabaseError::ReadFile { path, .. },
    } = &error
    else {
        panic!("expected source database read error, got {error:?}");
    };
    assert_eq!(error.code(), "KG_SOURCE_INPUT");
    assert_eq!(error.to_string(), format!("{path}: {expected}"));
    let io_error = error
        .source()
        .and_then(Error::source)
        .and_then(|source| source.downcast_ref::<io::Error>())
        .unwrap();
    assert_eq!(io_error.raw_os_error(), expected.raw_os_error());
}

#[test]
fn native_source_root_is_captured_before_working_directory_changes() {
    const CHILD: &str = "KAGARI_SOURCE_ROOT_TEST_CHILD";
    if env::var_os(CHILD).is_none() {
        let status = Command::new(env::current_exe().unwrap())
            .args(["--exact", "engine::tests::engine_sessions::native_source_root_is_captured_before_working_directory_changes"])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    // Only the isolated child changes cwd; parallel tests retain their environment.
    let sources = SourceDatabase::default();
    let engine = KagariEngine::default();
    let previous = env::current_dir().unwrap();
    env::set_current_dir(previous.parent().unwrap()).unwrap();
    let session = engine.new_session(Default::default());
    for owner in [&engine, &session] {
        let id = owner
            .set_source("captured.kgr", "fn main() {}".into(), SourceLayer::Base)
            .unwrap();
        assert_eq!(
            owner.source_snapshot().file(id).unwrap().name(),
            sources.source_name("captured.kgr").unwrap()
        );
        owner
            .compile_snapshot(owner.source_snapshot(), id, &Default::default())
            .unwrap();
    }
}

// This installs an extra provider into only one already-created Runtime. The
// authored route seals providers before Runtime creation and cannot model that step.
#[test]
fn runtimes_from_one_installation_have_independent_native_state_and_heap_owners() {
    let engine = KagariEngine::default();
    let mut first = engine.runtime(Default::default());
    let mut second = engine.runtime(Default::default());
    let mut module =
        ModuleBuilder::new("application::api", &DeclarationCatalog::default()).unwrap();
    let answer = module
        .define_function(FunctionDecl::new("answer").returns(Type::i32()))
        .unwrap();
    module
        .bind(answer, |_: &mut NativeContext<'_>, (): ()| Ok(42_i32))
        .unwrap();
    module.finish().unwrap().install(&mut first).unwrap();
    let declaration = ModuleDecl::from_source(
        ModuleIdentity {
            package: PackageId("application".into()),
            path: vec!["api".into()],
        },
        include_str!("../../../tests/fixtures/embedding/registration-sources/answer-provider.kgr"),
    )
    .unwrap();
    let mut bindings = NativeBindings::new(&declaration);
    bindings
        .bind(
            NativeTarget::Function { name: "answer" },
            |_: &mut NativeContext<'_>, (): ()| -> NativeResult<i32> {
                panic!("the source producer's callback must not run in the independent Runtime")
            },
        )
        .unwrap();
    let author = single_provider(bindings);
    let checked = check_with_provider(
        &author,
        "memory://local.kgr",
        include_str!("../../../tests/fixtures/embedding/registration-sources/answer.kgr"),
        "application",
        &declaration.identity().package,
    );
    let artifact = author.emit_artifact(&checked, Default::default()).unwrap();
    let program =
        Program::from_artifact(artifact, &Default::default(), &Default::default()).unwrap();
    let owner = first.load_program(&program, Default::default()).unwrap();
    let context = ExecutionContext::default();
    assert_eq!(
        first
            .execute_typed::<_, i32>(&owner, ProgramEntry::Main, (), &context)
            .unwrap(),
        42
    );
    assert!(second.load_program(&program, Default::default()).is_err());
    let selected = first.select_program(&owner).unwrap();
    let rooted = ConversionContext::new(&mut first, &selected)
        .unwrap()
        .encode("owned".to_owned())
        .unwrap();
    let error = second
        .with_host_scope(|scope| scope.import(&rooted).map(|_| ()))
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ModuleValidation);
    assert!(!second.is_quarantined());
    let observed = ConversionContext::new(&mut first, &selected)
        .unwrap()
        .decode::<String>(&rooted)
        .unwrap();
    assert_eq!(observed, "owned");
}
