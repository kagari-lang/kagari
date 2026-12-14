//! Emit SDK feature fixtures, or compile `<source.kgr> <output.kbc>` with `stdlib`.
//! The `source` feature alone supports `--fixture`, `--core-only`, `--core-release`,
//! `--native-async` and `--native-enums`.
use kagari::engine::source::{ArtifactOptions, SourceSession, export};
use kagari_base::cancellation::CancellationToken;
use kagari_source::source::SourceFile;
use std::{
    env, fs,
    path::{Path, PathBuf},
};

#[path = "../tests/support/async_fixture.rs"]
mod async_fixture;

#[path = "../tests/support/native_enum_fixture.rs"]
mod native_enum_fixture;

// Share fixture emission and the independently authorized contracts.
#[path = "../tests/artifact_features/fixture_source.rs"]
mod fixture_source;
#[path = "../tests/support/try_carrier.rs"]
mod try_carrier;

enum Providers {
    Core { release: bool },
    NativeAsync,
    NativeEnums,
    Authored,
    Fixture,
}

fn main() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [] => {
            let inputs = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
            let outputs = workspace.join("target/fixtures");
            emit(
                inputs.join("feature_artifact.kgr"),
                outputs.join("feature_artifact.kbc"),
                Providers::Fixture,
            );
            emit(
                inputs.join("language/conversion_traits/reverse-conversions-call-the-destination-implementation.kgr"),
                outputs.join("reverse_conversions.kbc"),
                Providers::Authored,
            );
        }
        [source, output] => emit(source.into(), output.into(), Providers::Authored),
        [flag, source, output] if flag == "--fixture" => {
            emit(source.into(), output.into(), Providers::Fixture)
        }
        [flag, source, output] if flag == "--core-only" || flag == "--core-release" => emit(
            source.into(),
            output.into(),
            Providers::Core {
                release: flag == "--core-release",
            },
        ),
        [flag, source, output] if flag == "--native-async" => {
            emit(source.into(), output.into(), Providers::NativeAsync)
        }
        [flag, source, output] if flag == "--native-enums" => {
            emit(source.into(), output.into(), Providers::NativeEnums)
        }
        _ => panic!(
            "usage: regenerate_feature_artifact [[--fixture | --core-only | --core-release | --native-async | --native-enums] <source.kgr> <output.kbc>]"
        ),
    }
}

fn emit(source_path: PathBuf, output: PathBuf, providers: Providers) {
    let text = fs::read_to_string(&source_path).expect("read artifact source");
    let cancel = CancellationToken::default();
    let bytes = match providers {
        Providers::Fixture => fixture_source::emit(&text, &cancel),
        Providers::Core { release } => {
            let session = SourceSession::core(None, &cancel).unwrap();
            let options = if release {
                ArtifactOptions::release()
            } else {
                ArtifactOptions::default()
            };
            source_bytes(&session, &source_path, text, options, &cancel)
        }
        Providers::NativeAsync => async_fixture::emit(&text, &cancel),
        Providers::NativeEnums => native_enum_fixture::emit(&text, &cancel),
        Providers::Authored => {
            #[cfg(feature = "stdlib")]
            {
                let session = SourceSession::standard(None, &cancel).unwrap();
                source_bytes(
                    &session,
                    &source_path,
                    text,
                    ArtifactOptions::default(),
                    &cancel,
                )
            }
            #[cfg(not(feature = "stdlib"))]
            panic!("enable the stdlib feature to compile with standard providers");
        }
    };
    if let Some(parent) = output
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(output, bytes).unwrap();
}

fn source_bytes(
    session: &SourceSession,
    path: &Path,
    text: String,
    options: ArtifactOptions,
    cancel: &CancellationToken,
) -> Vec<u8> {
    let source = SourceFile::new(path.to_string_lossy(), text);
    let checked = session
        .analyze_source(source, cancel)
        .and_then(|analysis| analysis.check(cancel))
        .unwrap();
    export(&checked, options).unwrap().to_bytes(cancel).unwrap()
}
