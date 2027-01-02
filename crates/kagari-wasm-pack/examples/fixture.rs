//! Source is confined to the offline fixture producer.
use kagari::engine::source::{SourceSession, export};
use kagari_base::cancellation::CancellationToken;
use kagari_source::source::SourceFile;
use kagari_wasm_pack::publish;
use std::{env, fs, path::PathBuf};

fn main() {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new(
            "memory://static.kgr",
            include_str!("../tests/fixtures/static.kgr"),
        ))
        .unwrap();
    let artifact = export(&checked, Default::default()).unwrap();
    let omit = artifact
        .program()
        .program()
        .functions
        .iter()
        .position(|f| f.identity.declaration.name() == Some("twice"))
        .unwrap();
    let mut paths = env::args_os().skip(1).map(PathBuf::from);
    let runtime = fs::read(paths.next().unwrap()).unwrap();
    let target = paths.next().unwrap();
    let pin = publish(
        artifact.to_bytes(&cancel).unwrap(),
        runtime,
        &target,
        paths.next().as_deref(),
        Some(omit),
        &cancel,
    )
    .unwrap();
    println!("{pin}");
}
