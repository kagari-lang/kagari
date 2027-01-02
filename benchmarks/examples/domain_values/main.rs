//! Measure actual reloadable package calls, not a synthetic record layout.
mod spatial;

use kagari::{ArtifactInput, Engine, JitMode, PackageInput, Result, StdModule};
use kagari_base::cancellation::CancellationToken;
use kagari_bench::storage;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_package::{modules::VirtualSources, project::ProjectInputs};
#[cfg(feature = "jit-dump")]
use kagari_runtime::compact::jit::measure_invocation;

use std::{env, sync::Arc};

const STEPS: i32 = 1025;

fn main() -> Result<()> {
    run(
        env::args_os().any(|arg| arg == "--spatial"),
        true,
        storage::reverse(),
    )
}

fn run(cells: bool, measure: bool, reverse: bool) -> Result<()> {
    let (name, manifest, consumer, dependency, library) = if cells {
        (
            "spatial",
            include_str!("spatial.toml"),
            include_str!("cells.kgr"),
            include_str!("../../../library/packages/kagari-spatial/Kagari.toml"),
            include_str!("../../../library/packages/kagari-spatial/src/lib.kgr"),
        )
    } else {
        (
            "linalg",
            include_str!("consumer.toml"),
            include_str!("operations.kgr"),
            include_str!("../../../library/packages/kagari-linalg/Kagari.toml"),
            include_str!("../../../library/packages/kagari-linalg/src/lib.kgr"),
        )
    };
    let cancel = CancellationToken::default();
    let sources = VirtualSources::new(
        [
            ("Kagari.toml".into(), Arc::from(manifest)),
            ("src/lib.kgr".into(), Arc::from(consumer)),
            (format!("{name}/Kagari.toml"), Arc::from(dependency)),
            (format!("{name}/src/lib.kgr"), Arc::from(library)),
        ],
        &cancel,
    )
    .unwrap()
    .with_source_id("bench/domain-values")
    .unwrap();
    let project = ProjectInputs::load(&sources, "", &Default::default(), &cancel).unwrap();
    let inputs = project.programs().values().next().unwrap();
    let builder = || Engine::builder().with_std_modules(cells.then_some(StdModule::Collections));
    let vm = builder().build()?;
    let files = vm.export_package(PackageInput::captured(inputs))?;
    let [root, companion] = files.as_slice() else {
        panic!("missing {name} companion");
    };
    let deps = [companion.bytes.as_slice()];
    let input = ArtifactInput::bytes(&root.bytes).with_dependencies(&deps);
    let native = builder().with_jit(JitMode::Eager).build()?;
    for (backend, engine) in storage::ordered([("vm", vm), ("jit", native)], reverse) {
        if cells && !measure {
            let direct = engine.compile_package(PackageInput::captured(inputs))?;
            spatial::exercise(&direct, backend, false, reverse)?;
        }
        let program = engine.load(input)?;
        if cells {
            spatial::exercise(&program, backend, measure, reverse)?;
            continue;
        }
        let cases = [
            ("vec3", STEPS * 6),
            ("vec4", STEPS * 10),
            ("quat", [2, 1, -2, -1][STEPS as usize % 4]),
            ("mat3", STEPS),
            ("mat4", STEPS),
        ];
        for (case, expected) in storage::ordered(cases, reverse) {
            let mut actor = program.actor();
            let entry = program.bind::<(i32,), i32>(case)?;
            for _ in 0..3 {
                assert_eq!(actor.call(entry, (STEPS,))?, expected, "{case}");
            }
            assert_eq!(actor.jit_entries() > 0, backend == "jit");
            if !measure {
                continue;
            }
            actor.collect_idle()?;
            let invoke = || actor.call(entry, (STEPS,)).unwrap();
            let label = format!("{EXECUTION_CANCELLATION},{backend},{case},{STEPS}");
            #[cfg(feature = "jit-dump")]
            {
                let (result, work) = measure_invocation(invoke);
                assert_eq!(result, expected);
                storage::work(&label, work.unwrap());
            }
            #[cfg(not(feature = "jit-dump"))]
            storage::checked(&label, 64, expected, invoke);
        }
    }
    Ok(())
}

#[test]
fn spatial_queries_match_direct_enumeration() -> Result<()> {
    run(true, false, false)
}

#[test]
fn reversed_linalg_operations_match_expected_values() -> Result<()> {
    run(false, false, true)
}
