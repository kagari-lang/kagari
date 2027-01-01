//! Opt-in SDK reproductions for the architecture baseline. See benchmarks/architecture.md.
use kagari::{Engine, JitMode, Program, advanced::CancellationToken};
use kagari_bytecode::artifact::CompactArtifact;

mod admission;
mod arity;
mod owners;
mod scope;

fn stripped(source: &str) -> Program {
    load(source).0
}

fn load(source: &str) -> (Program, Vec<u8>) {
    let setup = Engine::builder();
    #[cfg(jit)]
    let setup = setup.with_jit(JitMode::Eager);
    let engine = setup.build().unwrap();
    let bytes = engine.export_bytes(source).unwrap();
    let (_, attachment) = CompactArtifact::from_bytes(&bytes, &CancellationToken::default())
        .unwrap()
        .into_parts();
    assert!(attachment.is_none());
    (engine.load_bytes(&bytes).unwrap(), bytes)
}
