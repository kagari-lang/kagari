//! Exercise real standard-library calls from independently loaded products.
use super::stripped::{build, load};
use kagari::engine::source::SourceSession;
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::{compact::RuntimeLimits, error::RuntimeErrorKind};
use kagari_stdlib::portable;

#[test]
fn value_product_operations_preserve_snapshots_across_calls_and_growth() {
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let engine = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine();
    let compile = |source: &str| {
        let bytes = build(&session, "memory://products.kgr", source)
            .to_bytes(&cancel)
            .unwrap();
        engine.link(load(&bytes, &cancel), &cancel).unwrap()
    };
    let order = compile(include_str!(
        "../../../kagari-compiler/tests/fixtures/value-replacement.kgr"
    ));
    let mut runtime = order.runtime(RuntimeLimits::default());
    assert_eq!(
        runtime
            .call_with_cancel(order.bind::<(), i32>("main").unwrap(), (), &cancel)
            .unwrap(),
        42
    );

    let program = compile(include_str!("../fixtures/measurements/value-products.kgr"));
    let mut runtime = program.runtime(RuntimeLimits::default());
    let updates = program.bind::<(u64,), u64>("updates").unwrap();
    let storage = program.bind::<(u64,), u64>("storage").unwrap();
    for n in [0, 1, 128, 1024] {
        let result = runtime.call_with_cancel(updates, (n,), &cancel).unwrap();
        assert_eq!(result, 125 + 14 * n);
    }
    for n in [128, 256] {
        let result = runtime.call_with_cancel(storage, (n,), &cancel).unwrap();
        // Swap the last particle with the inserted sentinel before removing it.
        assert_eq!(result, 21 * n + n * (n - 1) / 2);
    }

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
