//! Exercise real standard-library calls from independently loaded products.
use super::stripped::{build, engines, load};
use kagari::engine::source::SourceSession;
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::{compact::RuntimeLimits, error::RuntimeErrorKind};
use kagari_stdlib::portable;

#[test]
fn value_product_operations_preserve_snapshots_across_calls_and_growth() {
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let compile = |source: &str| {
        build(&session, "memory://products.kgr", source)
            .to_bytes(&cancel)
            .unwrap()
    };
    let order = compile(include_str!(
        "../../../kagari-compiler/tests/fixtures/value-replacement.kgr"
    ));
    let products = compile(include_str!("../fixtures/measurements/value-products.kgr"));
    for (engine, jit) in engines(|| {
        portable::installation(Default::default(), &cancel)
            .unwrap()
            .into_engine()
    }) {
        let order = engine.link(load(&order, &cancel), &cancel).unwrap();
        let mut runtime = order.runtime(RuntimeLimits::default());
        assert_eq!(
            runtime
                .call_with_cancel(order.bind::<(), i32>("main").unwrap(), (), &cancel)
                .unwrap(),
            42
        );

        let program = engine.link(load(&products, &cancel), &cancel).unwrap();
        let mut runtime = program.runtime(RuntimeLimits::default());
        let updates = program.bind::<(u64,), u64>("updates").unwrap();
        let storage = program.bind::<(u64,), u64>("storage").unwrap();
        for n in [0, 1, 128, 1024] {
            let result = runtime.call_with_cancel(updates, (n,), &cancel).unwrap();
            assert_eq!(result, 125 + 14 * n);
        }
        let advance = program.bind::<(u64,), i32>("advance").unwrap();
        for n in [0u64, 1, 128, 1024] {
            let result = runtime.call(advance, (n,)).unwrap();
            assert_eq!(result, 4 + 4 * n as i32);
        }
        for n in [128, 256] {
            let result = runtime.call_with_cancel(storage, (n,), &cancel).unwrap();
            // Swap the last particle with the inserted sentinel before removing it.
            assert_eq!(result, 21 * n + n * (n - 1) / 2);
        }

        assert_eq!(runtime.jit_entries() > 0, jit);
        let tail = program.bind::<(u64,), i32>("tail").unwrap();
        assert_eq!(
            runtime.call(tail, (2,)).unwrap_err().kind(),
            RuntimeErrorKind::IndexOutOfBounds
        );
        assert_eq!(runtime.call(tail, (1,)).unwrap(), 42);
        let generate = program.bind::<(u64,), u64>("generate").unwrap();
        assert_eq!(runtime.call(generate, (0,)).unwrap(), 0);
        assert_eq!(
            runtime.call(generate, (3,)).unwrap_err().kind(),
            RuntimeErrorKind::IndexOutOfBounds
        );
        assert_eq!(runtime.call(generate, (0,)).unwrap(), 1);

        let saved = program.bind::<(), i32>("saved").unwrap();
        let reserve = program.bind::<(u64,), u64>("reserve").unwrap();
        let mut small = program.runtime(RuntimeLimits {
            max_heap_bytes: 4096,
            ..Default::default()
        });
        assert_eq!(small.call(saved, ()).unwrap(), 42);
        let capacity = small.call(reserve, (0,)).unwrap();
        assert_eq!(
            small.call(reserve, (8192,)).unwrap_err().kind(),
            RuntimeErrorKind::ResourceLimitExceeded
        );
        assert_eq!(small.call(reserve, (0,)).unwrap(), capacity);
        assert_eq!(small.call(saved, ()).unwrap(), 42);
    }
}
