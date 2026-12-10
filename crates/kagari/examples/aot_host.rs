//! Compiler-free host for a trusted bundle built by `kg build --aot`.
use kagari::aot::{AotBundle, AotPolicy};
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::compact::{HostError, jit::BackendCounts};
use kagari_stdlib::{io as script_io, portable};
use std::{
    env,
    io::{self, Write},
    path::PathBuf,
};

fn main() {
    let path = PathBuf::from(
        env::args_os()
            .nth(1)
            .expect("usage: aot_host <trusted-bundle-directory>"),
    )
    .canonicalize()
    .expect("bundle directory");
    let cancel = CancellationToken::default();
    // SAFETY: this example only accepts host-approved immutable bundles produced
    // by the matching Kagari build; it is not a loader for arbitrary uploaded DLLs.
    let bundle = unsafe { AotBundle::load(&path, &cancel) }.expect("trusted bundle");
    // The CLI producer installs std::io. Loading validates all carried native
    // declarations, including services unused by the selected entry.
    let output = script_io::bindings(|text, suffix| {
        let mut stdout = io::stdout().lock();
        stdout
            .write_all(text.as_bytes())
            .and_then(|()| stdout.write_all(suffix.as_bytes()))
            .and_then(|()| stdout.flush())
            .map_err(|error| HostError::new(error.to_string()))
    });
    let engine = portable::installation(
        portable::InstallationOptions {
            output: Some(output),
            ..Default::default()
        },
        &cancel,
    )
    .expect("standard provider installation")
    .into_engine();
    let program = bundle
        .link(&engine, AotPolicy::RequireEntry, &cancel)
        .expect("link native entry");
    let mut runtime = program.runtime(Default::default());
    runtime.start_backend_observation();
    let value = runtime.run_entry(&cancel).expect("execute native entry");
    let counts = runtime.take_backend_observation().expect("observe frames");
    let answer = value.scalar::<i32>().expect("i32 answer");
    assert_eq!(answer, 42);
    assert_eq!(
        counts,
        BackendCounts {
            aot: 2,
            ..BackendCounts::default()
        }
    );
    println!(
        "answer: {answer}; frames: aot={}, interpreted={}, jit={} (compiler-free host)",
        counts.aot, counts.interpreted, counts.jit
    );
}
