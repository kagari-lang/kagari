//! One Buffer access per iteration. Compare N against zero within each route;
//! Runtime transfers are not themselves counts of installed operations.

use kagari::{
    JitMode,
    engine::{
        source::{self, ArtifactOptions, SourceSession},
        with_jit,
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_bench::storage;
use kagari_bytecode::{artifact::CompactArtifact, verify::VerifiedCompactProgram};
use kagari_exec::{abi::native_call::EXECUTION_CANCELLATION, heap::ArrayKind};
#[cfg(feature = "jit-dump")]
use kagari_runtime::compact::jit::measure_invocation;
use kagari_runtime::compact::{Program, Runtime};
use kagari_source::source::SourceFile;
use kagari_stdlib::portable;

const SOURCE: &str = include_str!("../../tests/fixtures/product-access.kgr");
const WIDTHS: [usize; 5] = [2, 3, 4, 16, 17];
const N: i32 = 1000;

fn verify_layouts(program: &VerifiedCompactProgram) {
    for width in WIDTHS {
        let name = format!("Row{width}");
        let row = program
            .program()
            .modules
            .iter()
            .flat_map(|module| &module.layouts)
            .filter_map(|layout| layout.structure())
            .find(|row| row.name() == Some(name.as_str()))
            .unwrap();
        assert!(row.is_value);
        let layout = program
            .storage_layouts()
            .product_for(&row.application())
            .unwrap();
        assert_eq!(layout.stride(), 4 * width);
        assert!(
            layout
                .scalar_fields()
                .unwrap()
                .eq((0..width).map(|i| (4 * i, ArrayKind::I32)))
        );
    }
}

fn observe<T>(
    actor: &mut Runtime,
    label: &str,
    jit: bool,
    invoke: impl FnOnce(&mut Runtime) -> T,
) -> T {
    actor.start_backend_observation();
    #[cfg(feature = "jit-dump")]
    let (result, work) = measure_invocation(|| invoke(actor));
    #[cfg(not(feature = "jit-dump"))]
    let result = invoke(actor);
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!(counts.aot, 0, "{label}");
    assert_eq!(counts.jit > 0, jit, "{label}: {counts:?}");
    assert_eq!(counts.interpreted > 0, !jit, "{label}: {counts:?}");
    let entries = format!("{label},{},{}", counts.interpreted, counts.jit);
    #[cfg(not(feature = "jit-dump"))]
    println!("entries,{entries}");
    #[cfg(feature = "jit-dump")]
    {
        let work = work.unwrap();
        let first = match work.first_helper {
            Some((body, pc, op)) => format!("{body},{pc},{op}"),
            None => String::from(",,"),
        };
        println!(
            "{entries},{},{},{},{},{},{},{},{first}",
            work.call_replays,
            work.helpers - work.call_replays,
            work.native_calls,
            work.leaves,
            work.allocations,
            work.allocated_bytes,
            work.collections,
        );
    }
    result
}

fn checksum(n: i32, seed: i32) -> i32 {
    (0..n).map(|i| i + seed).sum()
}

fn exercise(program: &Program, input: &str, jit: bool, general: bool, sample: bool, reverse: bool) {
    let route = if general {
        "general"
    } else if jit {
        "jit"
    } else {
        "vm"
    };
    for width in storage::ordered(WIDTHS, reverse) {
        let read = program
            .bind::<(i32, i32), i32>(&format!("read{width}"))
            .unwrap();
        let write = program
            .bind::<(i32, i32), ()>(&format!("write{width}"))
            .unwrap();
        let mut actor = program.runtime(Default::default());
        actor.set_public_jit_entries(general);
        let label = format!("{EXECUTION_CANCELLATION},{input},{route},{width}");
        // Force lazy initialization and warm both entries before either probe.
        let mut seed = 11;
        actor.call(write, (N, seed)).unwrap();
        assert_eq!(
            actor.call(read, (N, seed)).unwrap(),
            checksum(N, seed),
            "{label}"
        );
        for n in [0, N] {
            let sum = observe(&mut actor, &format!("{label},read,{n}"), jit, |actor| {
                actor.call(read, (n, seed)).unwrap()
            });
            assert_eq!(sum, checksum(n, seed), "{label},read,{n}");
        }
        for n in [0, N] {
            // A skipped full write or a stray zero-trip store must fail readback.
            let next = seed + 37;
            observe(&mut actor, &format!("{label},write,{n}"), jit, |actor| {
                actor.call(write, (n, next)).unwrap()
            });
            if n == N {
                seed = next;
            }
            assert_eq!(
                actor.call(read, (N, seed)).unwrap(),
                checksum(N, seed),
                "{label},write,{n}"
            );
        }
        if !sample || input != "stripped" {
            continue;
        }
        #[cfg(not(feature = "jit-dump"))]
        {
            let calls = if jit && !general && width <= 3 {
                1024
            } else {
                32
            };
            storage::checked(
                &format!("{label},read,{N}"),
                calls,
                checksum(N, seed),
                || actor.call(read, (N, seed)).unwrap(),
            );
            storage::batches(&format!("{label},write,{N}"), calls, || {
                let ((), sample) = storage::timed(|| {
                    for _ in 0..calls {
                        seed += 1;
                        actor.call(write, (N, seed)).unwrap();
                    }
                });
                assert_eq!(actor.call(read, (N, seed)).unwrap(), checksum(N, seed));
                sample
            });
        }
    }
}

fn run(sample: bool, reverse: bool) {
    let cancel = CancellationToken::default();
    let checked = SourceSession::standard(None, &cancel)
        .unwrap()
        .compile_source(SourceFile::new("product-access.kgr", SOURCE))
        .unwrap();
    let options = ArtifactOptions::release();
    let bytes = source::export(&checked, options)
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    let header = "cancellation,input,route,width,operation,n,interpreted,jit";
    #[cfg(feature = "jit-dump")]
    println!(
        "{header},call_replays,other_helpers,native_calls,leaves,allocations,allocated_bytes,collections,first_body,first_pc,first_opcode"
    );
    #[cfg(not(feature = "jit-dump"))]
    println!("kind,{header}");
    for jit in [reverse, !reverse] {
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
        for (input, product) in [("source", direct), ("stripped", stripped)] {
            verify_layouts(&product);
            let program = engine.link(product, &cancel).unwrap();
            exercise(&program, input, jit, jit && reverse, sample, reverse);
            if jit {
                exercise(&program, input, jit, !reverse, sample, reverse);
            }
        }
    }
}

fn main() {
    run(true, storage::reverse());
}

#[test]
fn source_and_stripped_product_routes() {
    run(false, true);
}
