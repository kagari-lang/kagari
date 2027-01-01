use std::{
    num::NonZeroU64,
    ptr,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_runtime::compact::gc_stress::Schedule;

#[cfg(all(feature = "jit", not(target_family = "wasm")))]
use crate::JitMode;
use crate::{
    ArrayRoot, Engine, Error, NativeFault, Result, Root, RuntimeErrorKind,
    advanced::{BindError, CancellationToken, ConversionLimits},
};

#[test]
fn rooted_array_follows_its_actor_across_reload() -> Result<()> {
    let source = include_str!("../../../tests/fixtures/embedding/jit/tiered-closure.kgr");
    let live = Engine::builder().build()?.compile(source)?;
    assert!(matches!(
        live.bind::<(), ArrayRoot<f32>>("make"),
        Err(Error::Bind(BindError::Signature))
    ));
    let make = live.bind::<(), ArrayRoot<i32>>("make")?;
    let read = live.bind::<(ArrayRoot<i32>,), i32>("read")?;
    let mut actor = live.actor();
    let values = actor.call(make, ())?;
    let mut other = live.actor();
    assert_eq!(
        other.borrow(&values).unwrap_err().kind(),
        RuntimeErrorKind::StaleHandle
    );
    assert_eq!(
        other.borrow_mut(&values).unwrap_err().kind(),
        RuntimeErrorKind::StaleHandle
    );
    assert_eq!(actor.borrow(&values)?, &[5]);
    let snapshot: Vec<i32> = actor.snapshot(&values)?;
    actor.borrow_mut(&values)?[0] = 41;
    assert_eq!(snapshot, [5]);
    assert_eq!(actor.call(read, (&values,))?, 41);
    live.reload_source(&source.replacen("items[0]", "items[0] + 1", 1))?;
    assert_eq!(actor.call(read, (&values,))?, 42);
    assert_eq!(actor.borrow(&values)?, &[41]);
    Ok(())
}

#[test]
fn shared_inputs_survive_a_collecting_owned_conversion() -> Result<()> {
    let engine = Engine::builder()
        .module("media", |m| {
            m.func(
                "inspect",
                |x: &[i32], index: i32, name: &str, offsets: Vec<Option<i64>>, y: &[i32]| {
                    assert_eq!(name, "pcm");
                    assert_eq!(x, &[7, -3]);
                    assert!(ptr::eq(x, y));
                    offsets[index as usize].unwrap() + i64::from(y[index as usize])
                },
            )
        })?
        .build()?;
    let program = engine.compile(include_str!("../../../tests/fixtures/sdk/array-read.kgr"))?;
    let check = program.bind::<(Root<Vec<i32>>, Root<Vec<Option<i64>>>), i64>("check")?;
    let mut actor = program.actor();
    let data = actor.root(vec![7, -3])?;
    let offsets = actor.root(vec![Some(11i64), Some(19)])?;
    // Decoding the wide Option array materializes each leaf after staging x.
    // Both entry arguments are rooted already and the result is scalar.
    actor.set_gc_stress(Schedule::Every(NonZeroU64::MIN));
    assert_eq!(actor.call(check, (&data, &offsets))?, 16);
    assert!(actor.gc_stress_statistics().unwrap().completed > 0);
    Ok(())
}

#[test]
fn conflicts_are_rejected_before_callback_entry_even_for_empty_arrays() -> Result<()> {
    let entries = Arc::new(AtomicUsize::new(0));
    let calls = entries.clone();
    let engine = Engine::builder()
        .module("media", |m| {
            m.func(
                "copy_pair",
                move |a: &[u8], b: &mut [u8], c: &mut [u8], d: &[u8], label: String| {
                    calls.fetch_add(1, Ordering::Relaxed);
                    assert_eq!(label, "pair");
                    b.copy_from_slice(a);
                    c.copy_from_slice(d);
                },
            )
        })?
        .build()?;
    let program = engine.compile(include_str!("../../../tests/fixtures/sdk/array-copy.kgr"))?;
    type Bytes = Root<Vec<u8>>;
    let copy = program.bind::<(Bytes, Bytes, Bytes, Bytes), ()>("copy")?;
    let mut actor = program.actor();
    let a = actor.root(vec![7u8])?;
    let b = actor.root(vec![8u8])?;
    let c = actor.root(vec![9u8])?;
    let d = actor.root(vec![10u8])?;
    let empty = actor.root(Vec::<u8>::new())?;
    // A later owned input must finish decoding before any loan is checked.
    actor = actor.with_conversion_limits(ConversionLimits {
        max_string_bytes: 3,
        ..ConversionLimits::default()
    });
    assert_eq!(
        actor.call(copy, (&a, &a, &c, &d)).unwrap_err().kind(),
        RuntimeErrorKind::ResourceLimitExceeded
    );
    actor = actor.with_conversion_limits(ConversionLimits::default());
    for args in [
        (&a, &b, &a, &d),
        (&a, &b, &c, &b),
        (&a, &b, &b, &d),
        (&empty, &empty, &c, &d),
    ] {
        assert_eq!(
            actor.call(copy, args).unwrap_err().kind(),
            RuntimeErrorKind::HostBorrowConflict
        );
    }
    assert_eq!(entries.load(Ordering::Relaxed), 0);
    actor.call(copy, (&a, &b, &c, &d))?;
    assert_eq!(actor.snapshot(&b)?, [7]);
    assert_eq!(actor.snapshot(&c)?, [10]);
    Ok(())
}

#[test]
fn stripped_calls_preserve_array_writes_and_release_loans_on_failure() -> Result<()> {
    let install = |cancel: CancellationToken| {
        Engine::builder().module("media", |m| {
            m.func("read_rom", move |dst: &mut [u8], byte: u8, old: Vec<u8>| {
                if dst.len() != 2 {
                    return Ok(vec![0u8]);
                }
                dst.copy_from_slice(&[0, byte]);
                match byte {
                    4 => return Err(NativeFault::Failed("after write")),
                    5 => cancel.cancel(),
                    _ => {}
                }
                Ok(vec![1, old[1], old[0]])
            })
        })
    };
    let cancel = CancellationToken::default();
    let engine = install(cancel.clone())?.build()?;
    let bytes = engine.export_bytes(include_str!("../../../tests/fixtures/sdk/array-rom.kgr"))?;
    #[cfg(all(feature = "jit", not(target_family = "wasm")))]
    let jit_cancel = CancellationToken::default();
    for (engine, cancel, jit) in [
        (engine, cancel, false),
        #[cfg(all(feature = "jit", not(target_family = "wasm")))]
        (
            install(jit_cancel.clone())?
                .with_jit(JitMode::Eager)
                .build()?,
            jit_cancel,
            true,
        ),
    ] {
        let program = engine.load_bytes(&bytes)?;
        let image = program.bind::<(u64,), ArrayRoot<u8>>("image")?;
        let load = program.bind::<(ArrayRoot<u8>, ArrayRoot<u8>, u8), i32>("load")?;
        let mut actor = program.actor();
        let wrong = actor.call(image, (3,))?;
        assert_eq!(actor.call(load, (&wrong, &wrong, 8))?, -1);
        assert_eq!(actor.borrow(&wrong)?, &[1, 1, 1]);

        let dst = actor.call(image, (2,))?;
        // A two-byte input costs three nodes. The receipt costs four.
        for (limit, byte, expected) in [(1, 2, [1, 1]), (3, 3, [0, 3])] {
            actor = actor.with_conversion_limits(ConversionLimits {
                max_nodes: limit,
                ..ConversionLimits::default()
            });
            let err = actor.call(load, (&dst, &dst, byte)).unwrap_err();
            assert_eq!(err.kind(), RuntimeErrorKind::ResourceLimitExceeded);
            assert_eq!(actor.borrow(&dst)?, &expected);
        }
        actor = actor.with_conversion_limits(ConversionLimits::default());
        let before = actor.jit_entries();
        let err = actor.call(load, (&dst, &dst, 4)).unwrap_err();
        assert_eq!(err.kind(), RuntimeErrorKind::HostCallFailure);
        assert_eq!(actor.jit_entries() - before, u64::from(jit));
        assert_eq!(actor.borrow(&dst)?, &[0, 4]);
        if EXECUTION_CANCELLATION {
            let err = actor
                .call_with_cancel(load, (&dst, &dst, 5), &cancel)
                .unwrap_err();
            assert_eq!(err.kind(), RuntimeErrorKind::Cancelled);
            assert_eq!(actor.borrow(&dst)?, &[0, 5]);
        }
        let old = actor.borrow(&dst)?[1];
        let before = actor.jit_entries();
        assert_eq!(actor.call(load, (&dst, &dst, 255))?, 255 - i32::from(old));
        assert_eq!(actor.jit_entries() - before, u64::from(jit));
        assert_eq!(actor.borrow(&dst)?, &[0, 255]);
    }
    Ok(())
}
