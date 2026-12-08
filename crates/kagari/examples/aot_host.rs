//! Compiler-free host for a trusted bundle built by `kg build --aot`.
use kagari::aot::AotBundle;
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::compact::HostError;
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
    // declarations, including services unused by the selected scalar entry.
    let output = script_io::bindings(|text, suffix| {
        let mut stdout = io::stdout().lock();
        stdout
            .write_all(text.as_bytes())
            .and_then(|()| stdout.write_all(suffix.as_bytes()))
            .and_then(|()| stdout.flush())
            .map_err(|error| HostError::new(error.to_string()))
    });
    let engine = portable::installation(Some(output), &cancel)
        .expect("standard provider installation")
        .into_engine();
    let program = bundle.link(&engine, &cancel).expect("link native entry");
    let value = program
        .runtime(Default::default())
        .run_entry(&cancel)
        .expect("execute native entry");
    assert_eq!(value.scalar::<i32>(), Some(42));
    println!("Native: 42 (compiler-free host)");
}
