#[cfg(feature = "jit")]
use super::{JitMode, entry::run_actor, link, runtime_engine};
use super::{LinkError, artifact_groups, install, installation_options};
use crate::{Cli, CliError, args::DisassemblyMode, delivery::Delivery, disassembly, run_cli};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{
    artifact::{ArtifactKind, CompactArtifact, CompactArtifactError, encode_unverified},
    program::{
        CompactProgram, ModuleRef,
        contract::{Key, Layout, Native, ServiceRole, Shape, nominal},
    },
    verify::VerifiedCompactProgram,
    word::CompactOp,
};
use kagari_stdlib::selection::StdModule;
use kagari_types::{callable::Signature, scalar::BuiltinType, ty::Ty, visibility::Visibility};
use std::{
    ffi::OsStr,
    fs,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    process,
    sync::atomic::{AtomicUsize, Ordering},
};

const RETURNED_ERROR: &str = include_str!("../../tests/fixtures/compact-returned-error.kgr");
const SCALAR: &str = include_str!("../../tests/fixtures/scalar-main.kgr");

fn cli(args: &[&OsStr]) -> Result<i32, CliError> {
    let args = std::iter::once(OsStr::new("kg")).chain(args.iter().copied());
    run_cli(Cli::parse(args).unwrap())
}

struct Directory(PathBuf);

impl Directory {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let parent = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/cli-compact");
        fs::create_dir_all(&parent).unwrap();
        loop {
            let path = parent.join(format!(
                "{}-{}",
                process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create test directory: {error}"),
            }
        }
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn assert_groups(program: &VerifiedCompactProgram, expected: &[StdModule]) {
    let selected = artifact_groups(program);
    assert_eq!(selected.iter().collect::<Vec<_>>(), expected);
    let options = installation_options(selected);
    assert_eq!(options.output.is_some(), expected.contains(&StdModule::Io));
    #[cfg(feature = "full-stdlib")]
    assert_eq!(options.log.is_some(), expected.contains(&StdModule::Log));
}

fn build(dir: &Directory, text: &str) -> CompactArtifact {
    let source = dir.0.join("main.kgr");
    fs::write(&source, text).unwrap();
    cli(&["build".as_ref(), source.as_os_str()]).unwrap();
    fs::remove_file(&source).unwrap();
    let bytes = fs::read(source.with_extension("kbc")).unwrap();
    CompactArtifact::from_bytes(&bytes, &Default::default()).unwrap()
}

#[cfg(feature = "full-stdlib")]
#[test]
fn pure_std_images_supply_script_bodies_without_native_adapters() {
    let dir = Directory::new();
    let image = build(&dir, include_str!("../../tests/fixtures/std-in-memory.kgr"));
    assert_groups(image.program(), &[]);
    let path = dir.0.join("main.kbc");
    assert_eq!(cli(&["run".as_ref(), path.as_os_str()]).unwrap(), 42);
}

#[test]
fn artifact_groups_close_random_over_collections() {
    let dir = Directory::new();
    let random = build(&dir, include_str!("../../tests/fixtures/std-random.kgr"));
    let collections = StdModule::Collections.owners();
    assert!(
        !random
            .program()
            .program()
            .modules
            .iter()
            .flat_map(|m| &m.native_imports)
            .any(|import| collections.contains(import.instance.module()))
    );
    assert_groups(
        random.program(),
        &[StdModule::Collections, StdModule::Random],
    );
    let path = dir.0.join("main.kbc");
    assert_eq!(cli(&["run".as_ref(), path.as_os_str()]).unwrap(), 42);
}

// Keep the scalar entry untouched: root -> companion -> empty binding owner.
fn dormant(dir: &Directory, group: &str) -> CompactProgram {
    let scalar = build(dir, SCALAR);
    assert_groups(scalar.program(), &[]);
    let mut draft = scalar.program().program().clone();
    assert_eq!(draft.modules.len(), 1);
    let mut empty = draft.modules[0].clone();
    empty.exports.clear();
    empty.constants.clear();
    let mut provider = empty.clone();
    provider.realization_of = Some(empty.package().clone());
    provider.identity = ModuleIdentity::new("kagari-std", [group]).unwrap();
    let mut dependency = empty;
    dependency.identity = ModuleIdentity::new("adapter", ["bridge"]).unwrap();
    dependency.dependencies.push(ModuleRef::new(2));
    draft.modules[0].dependencies.push(ModuleRef::new(1));
    draft.modules.extend([dependency, provider]);
    draft
}

#[test]
fn artifact_groups_bind_dormant_contracts_not_module_names() {
    let dir = Directory::new();
    let cancel = CancellationToken::default();
    let mut draft = dormant(&dir, "math");
    assert_groups(
        &VerifiedCompactProgram::new(draft.clone(), &cancel).unwrap(),
        &[],
    );

    // No body calls gcd. Only the companion package retains its binding.
    let mut instance = draft.functions[0].identity.clone();
    let owner = DefinitionId::root(draft.modules[2].identity.clone()).unwrap();
    instance.declaration = owner.child(DefinitionKind::Function, "gcd", 0).unwrap();
    draft.modules[1].native_imports.push(Native {
        instance,
        access: Visibility::Public,
        signature: Signature {
            params: vec![Ty::builtin(BuiltinType::I64); 2],
            result: Ty::builtin(BuiltinType::U64),
        },
        receiver_access: None,
        callbacks: vec![],
        result_adapter: None,
    });
    let verified = VerifiedCompactProgram::new(draft.clone(), &cancel).unwrap();
    assert_groups(&verified, &[StdModule::Math]);
    let artifact = CompactArtifact::from_verified(verified, &cancel).unwrap();
    let packages = artifact.to_packages(&cancel).unwrap();
    assert_eq!(packages.len(), 2);
    let root = dir.0.join("main.kbc");
    let dep = dir.0.join("adapter.kbc");
    fs::write(&root, &packages[0].bytes).unwrap();
    fs::write(&dep, &packages[1].bytes).unwrap();
    assert_eq!(
        cli(&[
            "run".as_ref(),
            root.as_os_str(),
            "--dep".as_ref(),
            dep.as_os_str()
        ])
        .unwrap(),
        42
    );
    let app = dir.0.join("main.kapp");
    fs::write(&app, artifact.to_application_bytes(&cancel).unwrap()).unwrap();
    assert_eq!(cli(&["run".as_ref(), app.as_os_str()]).unwrap(), 42);
}

#[test]
fn artifact_groups_limit_storage_only_demand_to_cli_authority() {
    let cancel = CancellationToken::default();
    let mut draft = dormant(&Directory::new(), "log");
    let log = draft.modules[2].identity.clone();
    let owner = DefinitionId::root(log.clone()).unwrap();
    let id = owner
        .child(DefinitionKind::NativeType, "Opaque", 0)
        .unwrap();
    draft.modules[2].layouts.push(Layout {
        access: Visibility::Public,
        shape: Shape::Service {
            ty: Ty::native_object(nominal(&id, &[])),
            binding: Key {
                owner: log,
                symbol: "Opaque".into(),
                arguments: vec![],
            },
            role: ServiceRole::Traced,
        },
    });
    let storage = VerifiedCompactProgram::new(draft, &cancel).unwrap();
    #[cfg(feature = "full-stdlib")]
    assert_groups(&storage, &[StdModule::Log]);
    #[cfg(not(feature = "full-stdlib"))]
    assert_groups(&storage, &[]);
    // Even an authorized group cannot supply an invented storage binding.
    let engine = install(artifact_groups(&storage), &cancel).unwrap();
    assert!(
        matches!(engine.link(storage, &cancel), Err(LinkError::NativeStorage(actual)) if actual == id)
    );
}

#[test]
fn file_build_inspect_and_run_share_one_artifact_after_source_deletion() {
    let dir = Directory::new();
    let source = dir.0.join("main.kgr");
    let artifact = source.with_extension("kbc");
    fs::write(&source, RETURNED_ERROR).unwrap();
    cli(&[
        "build".as_ref(),
        source.as_os_str(),
        "--verify-export".as_ref(),
    ])
    .unwrap();
    let direct = cli(&["run".as_ref(), source.as_os_str()]).unwrap_err();
    let bytes = fs::read(&artifact).unwrap();
    assert_eq!(&bytes[..4], b"KBCE");
    assert_eq!(ArtifactKind::detect(&bytes).unwrap(), ArtifactKind::Package);
    let cancel = CancellationToken::default();
    let decoded = CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
    assert!(decoded.source_package().is_none());
    assert_groups(decoded.program(), &[StdModule::Io]);
    let mut draft = decoded.program().program().clone();
    let main = draft
        .functions
        .iter()
        .position(|body| body.identity.declaration.name() == Some("main"))
        .unwrap();
    let selector = format!("@{main}");
    fs::remove_file(&source).unwrap();

    cli(&[
        "inspect".as_ref(),
        artifact.as_os_str(),
        "--list-functions".as_ref(),
    ])
    .unwrap();
    let mode = DisassemblyMode::Function(selector);
    let mut selected = Vec::new();
    disassembly::run_with_writer(&artifact, &[], &mode, &mut selected).unwrap();
    let selected = String::from_utf8(selected).unwrap();
    assert!(selected.contains("format=2 validation=envelope+bytecode source=stripped"));
    let headers: Vec<_> = selected
        .lines()
        .filter(|line| line.starts_with("fn @"))
        .collect();
    assert_eq!(headers.len(), 1);
    assert!(headers[0].starts_with(&format!("fn @{main} ")) && headers[0].contains("main"));
    assert!(
        selected.contains("origin @"),
        "selected body missing: {selected}"
    );

    let encoded = cli(&["run".as_ref(), artifact.as_os_str()]).unwrap_err();
    for outcome in [encoded, direct] {
        assert!(matches!(outcome, CliError::Message { code: 1, .. }));
        assert_eq!(outcome.to_string(), "Result::Err: original");
    }
    assert_eq!(fs::read(&artifact).unwrap(), bytes);

    // Keep the envelope and selector valid, but break a different executable body.
    let helper = draft
        .functions
        .iter_mut()
        .find(|body| body.identity.declaration.name() == Some("fail"))
        .unwrap();
    helper.words[0] = CompactOp(u32::MAX);
    let invalid = encode_unverified(&draft, &cancel).unwrap();
    assert!(matches!(
        CompactArtifact::from_bytes(&invalid, &cancel),
        Err(CompactArtifactError::Verification(_))
    ));
    let kind = ArtifactKind::Package;
    assert!(Delivery::replay(&invalid, &[], kind, &Default::default(), &cancel).is_none());
    let cached = Delivery {
        root: invalid,
        dependencies: Vec::new(),
    };
    assert!(cached.verify(kind, NonZeroUsize::MIN, &cancel).is_err());
    fs::write(&artifact, cached.root).unwrap();
    let error = cli(&["run".as_ref(), artifact.as_os_str()]).unwrap_err();
    assert!(
        error.to_string().contains("cannot load Compact artifact"),
        "{error}"
    );
    let mut rejected = Vec::new();
    let error = disassembly::run_with_writer(&artifact, &[], &mode, &mut rejected).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("cannot inspect Compact artifact"),
        "{error}"
    );
    assert!(
        rejected.is_empty(),
        "verification must precede selected output"
    );
}

#[test]
fn inspect_resolves_imported_static_and_unused_initializer_without_source() {
    let dir = Directory::new();
    let source = dir.0.join("statics.kgr");
    let artifact = source.with_extension("kbc");
    fs::write(
        &source,
        include_str!("../../tests/fixtures/inspect-statics.kgr"),
    )
    .unwrap();
    cli(&["build".as_ref(), source.as_os_str()]).unwrap();
    fs::remove_file(&source).unwrap();
    let decoded =
        CompactArtifact::from_bytes(&fs::read(&artifact).unwrap(), &Default::default()).unwrap();
    let program = decoded.program().program();
    let root = program.root.index();
    let (imported_slot, imported) = program.modules[root]
        .statics
        .iter()
        .enumerate()
        .find(|(_, descriptor)| descriptor.contract.name == "state")
        .unwrap();
    let supplier = program
        .modules
        .iter()
        .position(|module| module.identity == imported.contract.supplier)
        .unwrap();
    assert_ne!(root, supplier);
    let main = program.entry.unwrap().index();
    let inspect = |index| {
        let mut output = Vec::new();
        let mode = DisassemblyMode::Function(format!("@{index}"));
        disassembly::run_with_writer(&artifact, &[], &mode, &mut output).unwrap();
        String::from_utf8(output).unwrap()
    };
    let output = inspect(main);
    let descriptor = output
        .lines()
        .find(|line| line.starts_with(&format!("  @{root}:static#{imported_slot} ")))
        .expect("selected main includes its imported static descriptor");
    assert!(descriptor.contains("::provider::state"), "{descriptor}");
    assert!(
        descriptor.contains("type=i32 bank=scalar visibility=pub mutable=true"),
        "{descriptor}"
    );
    assert!(
        descriptor.contains(&format!("supplier=@{supplier} ")),
        "{descriptor}"
    );
    assert!(
        descriptor.ends_with(&format!(
            "initializer=@{} state=runtime-only",
            imported.initializer.index()
        )),
        "{descriptor}"
    );
    assert_eq!(
        output
            .lines()
            .filter(|line| line.starts_with("fn @"))
            .count(),
        1
    );

    let unused = program.modules[supplier]
        .statics
        .iter()
        .find(|descriptor| descriptor.contract.name == "unused")
        .unwrap();
    let output = inspect(unused.initializer.index());
    assert!(output.contains("role=static-initializer"), "{output}");
    assert!(
        output.contains("bank=ref visibility=pub mutable=false"),
        "{output}"
    );
    assert!(output.contains("state=runtime-only"), "{output}");
    assert!(output.contains("::provider::unused"), "{output}");
    let layout = output
        .lines()
        .find(|line| {
            line.trim_start()
                .starts_with(&format!("@{supplier}:struct#"))
        })
        .expect("the initializer includes its referenced layout");
    assert!(layout.contains("::provider::Payload"), "{layout}");
}

#[test]
fn scalar_tail_trap_reports_elided_callers() {
    let dir = Directory::new();
    let source = dir.0.join("tail-trap.kgr");
    let text = include_str!("../../tests/fixtures/tail-trap.kgr");
    fs::write(&source, text).unwrap();
    let error = cli(&["run".as_ref(), source.as_os_str()]).unwrap_err();
    assert_eq!(error.exit_code(), 1);
    let trace = error.to_string();
    assert!(trace.contains("overflow"), "{trace}");
    assert!(trace.contains("::recurse (word PC "), "{trace}");
    let expression = "value + 1";
    let start = text.find(expression).unwrap();
    let end = start + expression.len();
    assert!(
        trace.contains(&format!("tail-trap.kgr at bytes {start}..{end}")),
        "{trace}"
    );
    assert!(trace.contains("[self-tail callers elided]"), "{trace}");

    // The explicit override wins even when the profile flag follows it.
    let checked = cli(&[
        "run".as_ref(),
        "--overflow-checks=on".as_ref(),
        "--release".as_ref(),
        source.as_os_str(),
    ])
    .unwrap_err();
    assert!(matches!(checked, CliError::Message { code: 1, .. }));
    assert_eq!(checked.to_string(), trace);
    assert_eq!(
        cli(&["run".as_ref(), "--release".as_ref(), source.as_os_str()]).unwrap(),
        i32::MIN
    );
}

#[test]
fn default_project_run_and_build_share_the_same_compact_delivery() {
    let dir = Directory::new();
    let manifest = dir.0.join("Kagari.toml");
    fs::write(&manifest, "[package]\nname = 'app'\nversion = '1.0.0'\n").unwrap();
    let source = dir.0.join("src/lib.kgr");
    fs::create_dir(source.parent().unwrap()).unwrap();
    fs::write(&source, SCALAR).unwrap();
    let products = dir.0.join("target/kagari/dev/deps");

    let status = cli(&[
        "run".as_ref(),
        "--manifest-path".as_ref(),
        manifest.as_os_str(),
    ])
    .unwrap();
    assert_eq!(status, 42);
    let lockfile = dir.0.join("Kagari.lock");
    let lock = fs::read(&lockfile).unwrap();
    let [published]: [_; 1] = fs::read_dir(&products)
        .unwrap()
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    let published = published.unwrap().path();
    let run_bytes = fs::read(&published).unwrap();
    CompactArtifact::from_bytes(&run_bytes, &CancellationToken::default()).unwrap();
    cli(&[
        "build".as_ref(),
        "--manifest-path".as_ref(),
        manifest.as_os_str(),
        "--locked".as_ref(),
    ])
    .unwrap();
    assert_eq!(fs::read(lockfile).unwrap(), lock);
    let [output]: [_; 1] = fs::read_dir(products)
        .unwrap()
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    let artifact = output.unwrap().path();
    assert_eq!(artifact, published);
    assert_eq!(fs::read(&artifact).unwrap(), run_bytes);
    assert_eq!(artifact.extension(), Some(OsStr::new("kbc")));
    assert!(fs::read(&artifact).unwrap().starts_with(b"KBCE"));
    fs::remove_dir_all(source.parent().unwrap()).unwrap();
    assert_eq!(cli(&["run".as_ref(), artifact.as_os_str()]).unwrap(), 42);

    // A correct printed result alone cannot detect a silently ignored mode.
    #[cfg(feature = "jit")]
    {
        let cancel = CancellationToken::default();
        let bytes = fs::read(artifact).unwrap();
        for mode in [JitMode::Off, JitMode::Eager, JitMode::Tiered] {
            let product = CompactArtifact::from_bytes(&bytes, &cancel)
                .unwrap()
                .into_parts()
                .0;
            let program = link(runtime_engine(&cancel).unwrap(), product, mode, &cancel).unwrap();
            assert_eq!(program.tiered_stats().is_some(), mode == JitMode::Tiered);
            let mut actor = program.runtime(Default::default());
            let stopped = CancellationToken::default();
            stopped.cancel();
            assert!(matches!(
                run_actor(&mut actor, &stopped),
                Err(CliError::Message { code: 1, message }) if message.starts_with("KG_RUNTIME_CANCELLED:")
            ));
            assert_eq!(
                run_actor(&mut actor, &cancel).unwrap().scalar::<i32>(),
                Some(42)
            );
            assert_eq!(actor.jit_entries(), u64::from(mode == JitMode::Eager));
        }
    }
}

#[test]
fn file_and_project_analysis_use_the_selected_compact_task_contract() {
    let dir = Directory::new();
    let manifest = dir.0.join("Kagari.toml");
    fs::write(
        &manifest,
        "[package]\nname = 'analysis'\nversion = '1.0.0'\n",
    )
    .unwrap();
    let source = dir.0.join("src/lib.kgr");
    fs::create_dir(source.parent().unwrap()).unwrap();
    fs::write(
        &source,
        include_str!("../../tests/fixtures/compact-analysis-task.kgr"),
    )
    .unwrap();

    for command in ["check", "lint"] {
        cli(&[command.as_ref(), source.as_os_str()]).unwrap();
        cli(&[
            command.as_ref(),
            "--manifest-path".as_ref(),
            manifest.as_os_str(),
        ])
        .unwrap();
    }
}

#[cfg(all(
    feature = "aot",
    target_arch = "x86_64",
    target_os = "windows",
    target_env = "msvc"
))]
#[test]
#[ignore = "requires lld-link (or KAGARI_AOT_LINKER)"]
fn aot_build_and_run_use_a_compact_bundle_without_source() {
    let dir = Directory::new();
    let source = dir.0.join("scalar.kgr");
    let bundle = dir.0.join("native");
    // The overflowing addition depends on the parameter of a separate body.
    fs::write(&source, include_str!("../../tests/fixtures/tail-trap.kgr")).unwrap();
    cli(&[
        "build".as_ref(),
        "--aot".as_ref(),
        "--release".as_ref(),
        source.as_os_str(),
        "-o".as_ref(),
        bundle.as_os_str(),
    ])
    .unwrap();
    let bytes = fs::read(bundle.join("program.kbc")).unwrap();
    assert_eq!(&bytes[..4], b"KBCE");
    let artifact = CompactArtifact::from_bytes(&bytes, &Default::default()).unwrap();
    assert!(artifact.source_package().is_none());
    assert!(!artifact.program().program().overflow.is_checked());
    fs::remove_file(&source).unwrap();
    assert_eq!(
        cli(&["run".as_ref(), "--aot".as_ref(), bundle.as_os_str()]).unwrap(),
        i32::MIN
    );
}
