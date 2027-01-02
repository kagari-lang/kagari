//! Repeated reserve(1) on a Vec and a wrapped VecDeque, including content checks.
use kagari::{
    JitMode,
    engine::{
        source::{self, ArtifactOptions, SourceSession},
        with_jit,
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_bench::storage;
use kagari_bytecode::artifact::CompactArtifact;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
#[cfg(feature = "jit-dump")]
use kagari_runtime::compact::jit::measure_invocation;
use kagari_source::source::SourceFile;
use kagari_stdlib::portable;

const SOURCE: &str =
    include_str!("../../../crates/kagari/tests/fixtures/measurements/sequence-reserve.kgr");

fn run(sample: bool, reverse: bool) {
    let cancel = CancellationToken::default();
    let checked = SourceSession::standard(None, &cancel)
        .unwrap()
        .compile_source(SourceFile::new("sequence-reserve.kgr", SOURCE))
        .unwrap();
    let bytes = source::export(&checked, ArtifactOptions::release())
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    for jit in [reverse, !reverse] {
        let backend = if jit { "jit" } else { "vm" };
        let engine = portable::installation(Default::default(), &cancel)
            .unwrap()
            .into_engine();
        let engine = if jit {
            with_jit(engine, JitMode::Eager).unwrap()
        } else {
            engine
        };
        let direct = source::prepare(&checked, &ArtifactOptions::release().lowering).unwrap();
        let (stripped, attachment) = CompactArtifact::from_bytes(&bytes, &cancel)
            .unwrap()
            .into_parts();
        assert!(attachment.is_none());
        for (input, measure) in [(direct, false), (stripped, sample)] {
            let program = engine.link(input, &cancel).unwrap();
            let entry = program.bind::<(u64,), u64>("copied").unwrap();
            for n in storage::ordered([1024, 4096], reverse) {
                let mut actor = program.runtime(Default::default());
                let label = format!("{EXECUTION_CANCELLATION},{backend},copied,{n}");
                actor.start_backend_observation();
                assert_eq!(actor.call(entry, (n,)).unwrap(), n - 1);
                storage::check_backend(&label, actor.take_backend_observation().unwrap(), jit);
                if !measure {
                    continue;
                }
                let mut invoke = || actor.call(entry, (n,)).unwrap();
                for _ in 1..3 {
                    assert_eq!(invoke(), n - 1);
                }
                #[cfg(feature = "jit-dump")]
                {
                    let (result, work) = measure_invocation(invoke);
                    assert_eq!(result, n - 1);
                    storage::collection_work(&label, work.unwrap(), true);
                }
                #[cfg(not(feature = "jit-dump"))]
                storage::checked(&label, if jit { 32 } else { 2 }, n - 1, invoke);
            }
        }
    }
}

fn main() {
    run(true, storage::reverse());
}

#[test]
fn source_and_stripped_reserve_costs() {
    run(false, true);
}
