//! Independent actors, typed entry selection, and cooperative cancellation.

use kagari::engine::{
    core_engine,
    source::{SourceSession, export},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::artifact::CompactArtifact;
use kagari_source::source::SourceFile;

fn main() {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new("scoped.kgr", "fn main() -> i32 { 42 }"))
        .unwrap();
    let artifact = export(&checked, Default::default()).unwrap();
    let bytes = artifact.to_bytes(&cancel).unwrap();
    drop((session, checked, artifact));

    let (verified, source) = CompactArtifact::from_bytes(&bytes, &cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    let engine = core_engine(&cancel).unwrap();
    let program = engine.link(verified, &cancel).unwrap().into_shared();
    assert!(program.bind::<(), i32>("missing").is_err());

    let mut left = program.runtime(Default::default());
    let mut right = program.runtime(Default::default());
    assert_eq!(left.run_entry(&cancel).unwrap().scalar::<i32>(), Some(42));
    assert_eq!(right.run_entry(&cancel).unwrap().scalar::<i32>(), Some(42));

    // The host can keep a clone of this token to request cancellation.
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    let Err(error) = left.run_entry(&cancelled) else {
        panic!("the actor accepted a cancelled execution");
    };
    assert_eq!(error.code(), "KG_RUNTIME_CANCELLED");
    assert_eq!(left.run_entry(&cancel).unwrap().scalar::<i32>(), Some(42));
    println!("Both actors ran the stripped artifact. The cancelled actor ran again.");
}
