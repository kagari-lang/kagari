use super::Images;
use crate::{Cli, CliError, args::DisassemblyMode, disassembly, run_cli_with};
use kagari::engine::bundled_image::{CompactImage, generate_compact};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::{
    artifact::{CompactArtifact, CompactArtifactError},
    wire,
    word::CompactOp,
};
use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    process,
    sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
};

const RETURNED_ERROR: &str = include_str!("../../tests/fixtures/compact-returned-error.kgr");
const SCALAR: &str = include_str!("../../tests/fixtures/scalar-main.kgr");

fn images() -> Images<'static> {
    static IMAGES: OnceLock<Vec<CompactImage>> = OnceLock::new();
    let [core, standard] = IMAGES
        .get_or_init(|| generate_compact(false, &CancellationToken::default()).unwrap())
        .as_slice()
    else {
        panic!("expected the generator's Core and Std pairs");
    };
    assert_eq!((core.stem, standard.stem), ("core", "standard"));
    Images {
        core: (&core.bytes, &core.map),
        standard: (&standard.bytes, &standard.map),
    }
}

fn cli(args: &[&OsStr]) -> Result<(), CliError> {
    let args = std::iter::once(OsStr::new("kg")).chain(args.iter().copied());
    run_cli_with(Cli::parse(args).unwrap(), Some(images()))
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

#[test]
fn file_build_inspect_and_run_share_one_artifact_after_source_deletion() {
    let dir = Directory::new();
    let source = dir.0.join("main.kgr");
    let artifact = source.with_extension("kbc");
    fs::write(&source, RETURNED_ERROR).unwrap();
    cli(&["build".as_ref(), source.as_os_str()]).unwrap();
    let direct = cli(&["run".as_ref(), source.as_os_str()]).unwrap_err();
    let bytes = fs::read(&artifact).unwrap();
    assert_eq!(&bytes[..4], b"KBCE");
    assert_eq!(&bytes[12..18], b"KBC2\x02\x00");
    let cancel = CancellationToken::default();
    let decoded = CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
    assert!(decoded.source_package().is_none());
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
    disassembly::run_with_writer(&artifact, &mode, true, &mut selected).unwrap();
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
    assert_eq!(encoded, direct);
    assert_eq!(encoded.exit_code(), 1);
    let trace = encoded.to_string();
    let start = RETURNED_ERROR.find("Err(").unwrap();
    let end = start + "Err(\"original\")".len();
    assert!(trace.starts_with("Result::Err: original\n"), "{trace}");
    assert!(
        trace
            .lines()
            .nth(1)
            .unwrap()
            .contains(&format!("main.kgr at bytes {start}..{end}")),
        "{trace}"
    );
    assert_eq!(fs::read(&artifact).unwrap(), bytes);

    // Keep the envelope and selector valid, but break a different executable body.
    let helper = draft
        .functions
        .iter_mut()
        .find(|body| body.identity.declaration.name() == Some("fail"))
        .unwrap();
    helper.words[0] = CompactOp(u32::MAX);
    let payload = wire::encode(&draft, &cancel).unwrap();
    let mut invalid = bytes[..12].to_vec();
    invalid[4..8].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    invalid.extend_from_slice(&payload);
    assert!(matches!(
        CompactArtifact::from_bytes(&invalid, &cancel),
        Err(CompactArtifactError::Verification(_))
    ));
    fs::write(&artifact, invalid).unwrap();
    let mut rejected = Vec::new();
    let error = disassembly::run_with_writer(&artifact, &mode, true, &mut rejected).unwrap_err();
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
fn default_project_runs_without_export_and_build_publishes_compact() {
    let dir = Directory::new();
    let manifest = dir.0.join("Kagari.toml");
    fs::write(&manifest, "[package]\nname = 'staged'\nversion = '1.0.0'\n").unwrap();
    let source = dir.0.join("src/lib.kgr");
    fs::create_dir(source.parent().unwrap()).unwrap();
    fs::write(&source, SCALAR).unwrap();
    let products = dir.0.join("target/kagari/programs");

    cli(&[
        "run".as_ref(),
        "--manifest-path".as_ref(),
        manifest.as_os_str(),
    ])
    .unwrap();
    let lockfile = dir.0.join("Kagari.lock");
    let lock = fs::read(&lockfile).unwrap();
    assert!(!products.exists(), "project run must not export a product");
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
    assert_eq!(artifact.extension(), Some(OsStr::new("kbc")));
    assert!(fs::read(&artifact).unwrap().starts_with(b"KBCE"));
    fs::remove_dir_all(source.parent().unwrap()).unwrap();
    cli(&["run".as_ref(), artifact.as_os_str()]).unwrap();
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

#[test]
fn explicit_jit_uses_compact_or_explains_why_it_cannot() {
    let dir = Directory::new();
    let source = dir.0.join("scalar.kgr");
    let artifact = source.with_extension("kbc");
    fs::write(&source, SCALAR).unwrap();
    cli(&["build".as_ref(), source.as_os_str()]).unwrap();
    let run_jit = |path: &Path| cli(&["run".as_ref(), "--jit".as_ref(), path.as_os_str()]);
    #[cfg(feature = "jit")]
    run_jit(&source).unwrap();
    fs::remove_file(&source).unwrap();
    #[cfg(feature = "jit")]
    {
        run_jit(&artifact).unwrap();
        fs::write(&source, include_str!("../../tests/fixtures/std-io.kgr")).unwrap();
        let rejected = run_jit(&source).unwrap_err();
        assert_eq!(rejected.exit_code(), 1);
        assert!(
            rejected.to_string().contains("native preparation failed"),
            "{rejected}"
        );
    }
    #[cfg(not(feature = "jit"))]
    {
        let rejected = run_jit(&artifact).unwrap_err();
        assert_eq!(rejected.exit_code(), 2);
        assert!(
            rejected.to_string().contains("without the `jit` feature"),
            "{rejected}"
        );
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
    use kagari_exec::native_bundle::BYTECODE_FILE;

    let dir = Directory::new();
    let source = dir.0.join("scalar.kgr");
    let bundle = dir.0.join("native");
    fs::write(&source, SCALAR).unwrap();
    cli(&[
        "build".as_ref(),
        "--aot".as_ref(),
        source.as_os_str(),
        "-o".as_ref(),
        bundle.as_os_str(),
    ])
    .unwrap();
    let bytes = fs::read(bundle.join(BYTECODE_FILE)).unwrap();
    assert_eq!(&bytes[..4], b"KBCE");
    assert!(
        CompactArtifact::from_bytes(&bytes, &Default::default())
            .unwrap()
            .source_package()
            .is_none()
    );
    fs::remove_file(&source).unwrap();
    cli(&["run".as_ref(), "--aot".as_ref(), bundle.as_os_str()]).unwrap();
}
