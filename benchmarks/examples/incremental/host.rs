//! A changed Host contract makes the unchanged, previously valid call fail.
//! A replacement provider environment requires a new source session.

use super::{
    measure, queries,
    workload::{capture, input},
};
use kagari::{Engine, Executable, engine::source::SourceSession, module::HostContract};
use kagari_base::cancellation::CancellationToken;
use kagari_package::modules::VirtualSources;

const CALLER: &str = include_str!("../../../crates/kagari-cli/tests/fixtures/host-contract.kgr");
const MANIFEST: &str =
    include_str!("../../../crates/kagari/tests/fixtures/sdk/graph/rules/Kagari.toml");

pub(super) fn run(source: &SourceSession, cancel: &CancellationToken, samples: usize) {
    let tree = VirtualSources::new(
        [
            ("Kagari.toml".into(), MANIFEST.into()),
            ("src/lib.kgr".into(), CALLER.into()),
        ],
        cancel,
    )
    .unwrap()
    .with_source_id("bench/host")
    .unwrap();
    let project = capture(&tree, cancel);
    let inputs = input(&project);
    let narrow = Engine::builder()
        .with_stdlib()
        .module("game", |m| m.func("score", |amount: i32| amount * 2))
        .unwrap()
        .build()
        .unwrap();
    let mut original = source.new_session();
    original
        .bind_host_contract("api", narrow.host_contract().unwrap().clone(), cancel)
        .unwrap();
    let valid = queries(&original, inputs, &[]).unwrap();
    let bytes = valid.artifact().to_bytes(cancel).unwrap();
    let program = narrow.load_bytes(&bytes).unwrap();
    let entry = program.bind::<(), i32>("main").unwrap();
    assert_eq!(program.actor().call(entry, ()).unwrap(), 42);
    let previous = [valid.generation.unwrap().bytes];

    let wide = Engine::builder()
        .with_stdlib()
        .module("game", |m| m.func("score", |_: i64| 0i32))
        .unwrap()
        .build()
        .unwrap();
    let bytes = wide.host_contract().unwrap().to_bytes(cancel).unwrap();
    measure("HostChange", samples, |times| {
        let template = times.time("input", "decode_bind", || {
            let mut updated = source.new_session();
            let contract = HostContract::from_bytes(&bytes, cancel).unwrap();
            updated.bind_host_contract("api", contract, cancel).unwrap();
            updated
        });
        assert_ne!(
            template.package_fingerprint(inputs, cancel).unwrap(),
            valid.fingerprint
        );
        for (lane, prior) in [("empty", &[][..]), ("replay", previous.as_slice())] {
            let session = template.new_session();
            let Err(error) = times.time(lane, "reject", || queries(&session, inputs, prior)) else {
                panic!("accepted an incompatible Host call");
            };
            let report = error.diagnostics().unwrap();
            let [record] = report.records() else {
                panic!("{report:?}")
            };
            assert_eq!(record.code, "E0204");
            assert_eq!(report.excerpt(record.span.unwrap()), Some("amount"));
        }
        format!("contract_bytes={},failure=E0204", bytes.len())
    });
}
