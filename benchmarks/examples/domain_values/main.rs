//! Measure actual reloadable package calls, not a synthetic record layout.
use kagari::{ArtifactInput, Engine, JitMode, PackageInput, Result};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_package::{modules::VirtualSources, project::ProjectInputs};
#[cfg(feature = "jit-dump")]
use kagari_runtime::compact::jit::measure_invocation;
use std::sync::Arc;
#[cfg(not(feature = "jit-dump"))]
use std::time::Instant;

const STEPS: i32 = 1025;

fn main() -> Result<()> {
    let cancel = CancellationToken::default();
    let sources = VirtualSources::new(
        [
            (
                "Kagari.toml".into(),
                Arc::from(include_str!("consumer.toml")),
            ),
            (
                "src/lib.kgr".into(),
                Arc::from(include_str!("operations.kgr")),
            ),
            (
                "linalg/Kagari.toml".into(),
                Arc::from(include_str!(
                    "../../../library/packages/kagari-linalg/Kagari.toml"
                )),
            ),
            (
                "linalg/src/lib.kgr".into(),
                Arc::from(include_str!(
                    "../../../library/packages/kagari-linalg/src/lib.kgr"
                )),
            ),
        ],
        &cancel,
    )
    .unwrap()
    .with_source_id("bench/domain-values")
    .unwrap();
    let project = ProjectInputs::load(&sources, "", &Default::default(), &cancel).unwrap();
    let input = PackageInput::captured(project.programs().values().next().unwrap());
    let vm = Engine::builder().build()?;
    let files = vm.export_package(input)?;
    let [root, companion] = files.as_slice() else {
        panic!("missing linalg companion");
    };
    let deps = [companion.bytes.as_slice()];
    let input = ArtifactInput::bytes(&root.bytes).with_dependencies(&deps);
    let native = Engine::builder().with_jit(JitMode::Eager).build()?;
    for (backend, engine) in [("vm", vm), ("jit", native)] {
        let program = engine.load(input)?;
        for (case, expected) in [
            ("vec3", STEPS * 6),
            ("vec4", STEPS * 10),
            ("quat", [2, 1, -2, -1][STEPS as usize % 4]),
            ("mat3", STEPS),
            ("mat4", STEPS),
        ] {
            let mut actor = program.actor();
            let entry = program.bind::<(i32,), i32>(case)?;
            for _ in 0..3 {
                assert_eq!(actor.call(entry, (STEPS,))?, expected, "{case}");
            }
            assert_eq!(actor.jit_entries() > 0, backend == "jit");
            actor.collect_idle()?;
            let mut invoke = || actor.call(entry, (STEPS,)).unwrap();
            let label = format!("{EXECUTION_CANCELLATION},{backend},{case},{STEPS}");
            #[cfg(feature = "jit-dump")]
            {
                let (result, work) = measure_invocation(&mut invoke);
                assert_eq!(result, expected);
                let w = work.unwrap();
                println!(
                    "work,{label},{},{},{},{},{}",
                    w.call_replays, w.native_calls, w.allocations, w.allocated_bytes, w.collections
                );
            }
            #[cfg(not(feature = "jit-dump"))]
            for _ in 0..11 {
                let mut results = [0; 64];
                let start = Instant::now();
                for result in &mut results {
                    *result = invoke();
                }
                let ns = start.elapsed().as_nanos();
                assert_eq!(results, [expected; 64]);
                println!("batch,{label},64,{ns}");
            }
        }
    }
    Ok(())
}
