//! Emit SDK feature fixtures, or compile `<source.kgr> <output.kbc>` with `stdlib`.
//! With `--no-providers`, the `source` feature alone is sufficient.
use kagari::engine::KagariEngine;
use kagari_source::source::SourceFile;
use std::{
    env, fs,
    path::{Path, PathBuf},
};

// Share fixture emission and the real callbacks with the integration target.
#[cfg(feature = "stdlib")]
#[path = "../tests/artifact_features/fixture_source.rs"]
mod fixture_source;
#[cfg(feature = "stdlib")]
#[path = "../tests/support/native_enums.rs"]
mod native_enums;
#[cfg(feature = "stdlib")]
#[path = "../tests/support/native_provider.rs"]
mod provider;
#[cfg(feature = "stdlib")]
#[path = "../tests/support/try_carrier.rs"]
mod try_carrier;

enum Providers {
    None,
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
        [flag, source, output] if flag == "--no-providers" => {
            emit(source.into(), output.into(), Providers::None)
        }
        _ => panic!(
            "usage: regenerate_feature_artifact [[--fixture | --no-providers] <source.kgr> <output.kbc>]"
        ),
    }
}

fn emit(source_path: PathBuf, output: PathBuf, providers: Providers) {
    let text = fs::read_to_string(&source_path).expect("read artifact source");
    let artifact = match providers {
        Providers::Fixture => {
            #[cfg(feature = "stdlib")]
            {
                fixture_source::emit(&text)
            }
            #[cfg(not(feature = "stdlib"))]
            panic!("enable the stdlib feature to compile the mixed feature fixture");
        }
        Providers::None | Providers::Authored => {
            let builder = KagariEngine::builder().unwrap();
            #[cfg(feature = "stdlib")]
            let mut builder = builder;
            if matches!(providers, Providers::Authored) {
                #[cfg(feature = "stdlib")]
                builder
                    .install_standard_library(None, &Default::default())
                    .expect("install the authored standard library");
                #[cfg(not(feature = "stdlib"))]
                panic!("enable the stdlib feature to compile with standard providers");
            }
            builder
                .build()
                .unwrap()
                .compile_to_artifact(
                    SourceFile::new(source_path.to_string_lossy(), text),
                    Default::default(),
                )
                .unwrap()
        }
    };
    if let Some(parent) = output
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(
        output,
        artifact.records().to_bytes(artifact.definitions()).unwrap(),
    )
    .unwrap();
}
