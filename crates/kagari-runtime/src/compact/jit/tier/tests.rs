use super::*;
use kagari_exec::{
    abi::{native::NativeCodeOwner, native_call::JIT_STATUS_OK, representation::ValueType},
    jit::{
        EdgeArgument, JitBlock, JitEntry, JitSlot, JitVmCtx, ScalarArguments, ScalarValue,
        Selection,
    },
};
use std::sync::atomic::AtomicUsize;

#[derive(Debug, Default)]
struct UnitCompiler(AtomicUsize, Mutex<Vec<Weak<Code>>>);

#[derive(Debug)]
struct Code;

impl NativeCodeOwner for Code {}

unsafe extern "C" fn unit(ctx: *mut JitVmCtx, _: *const u64, _: *mut u64) -> i32 {
    // SAFETY: the actual empty Unit body returns at word zero.
    unsafe { (*ctx).return_pc = 0 };
    JIT_STATUS_OK
}

// SAFETY: accept only the exact no-argument Unit return below. All
// entries live in this test binary and carry a conservative stack bound.
unsafe impl JitPreparation for UnitCompiler {
    fn prepare(
        &self,
        bodies: &[Option<JitBody>],
        cancel: &CancellationToken,
    ) -> Result<JitImage, JitPreparationError> {
        if self.0.fetch_add(1, Ordering::Relaxed) == 0 {
            cancel.cancel();
        }
        let entries = bodies
            .iter()
            .map(|body| {
                assert_eq!(body.as_ref()?, &empty());
                // SAFETY: shape, ABI and terminal are checked above.
                Some(unsafe { JitEntry::new(unit, 16384, 4) })
            })
            .collect();
        let owner = Arc::new(Code);
        self.1.lock().unwrap().push(Arc::downgrade(&owner));
        // SAFETY: exact table order and static function lifetime.
        Ok(unsafe { JitImage::new(entries, owner) })
    }
}

fn empty() -> JitBody {
    JitBody {
        arguments: None,
        overflow: Default::default(),
        slots: vec![],
        param_count: 0,
        local_refs: 0,
        outgoing_refs: 0,
        outgoing_scalars: 0,
        blocks: vec![JitBlock {
            staged_entry: 0,
            instructions: vec![],
            terminator: ScalarTerminator::Return {
                pc: 0,
                value: JitSlot::Empty,
            },
        }],
    }
}

#[test]
fn queue_pressure_cancellation_and_snapshot_visibility_are_independent() {
    // Manual consumer allows a deterministic full queue and precise
    // installation between two lookups from one activation.
    let (sender, receiver) = mpsc::sync_channel(1);
    let published = Arc::new(AtomicU64::new(0));
    let queue = Queue {
        sender,
        published: published.clone(),
    };
    let tier = Tiered::new(queue, vec![Some(empty()), Some(empty()), Some(empty())]);
    let backend = UnitCompiler::default();
    let request = |index| {
        for _ in 0..COLD {
            tier.sample(index);
        }
    };
    let run = || receiver.try_recv().unwrap().run(&backend, &published);
    request(0);
    request(1);
    run();
    assert!(tier.stats().first_error.unwrap().contains("cancelled"));
    request(0);
    assert!(receiver.try_recv().is_err());
    request(1);
    run();
    let epoch = tier.snapshot();
    assert!(tier.image(1, epoch).is_some());
    request(2);
    run();
    assert!(tier.image(2, epoch).is_none());
    assert!(tier.image(2, tier.snapshot()).is_some());
    assert_eq!(tier.stats().entries, 2);
    assert_eq!(backend.0.load(Ordering::Relaxed), 3);
    let owners = backend.1.lock().unwrap();
    assert!(owners[0].upgrade().is_none());
    assert!(owners[1..].iter().all(|weak| weak.upgrade().is_some()));
    drop(tier);
    assert!(owners.iter().all(|weak| weak.upgrade().is_none()));
}

#[test]
fn variable_sized_switch_and_scalar_slots_consume_the_same_budget() {
    let mut body = empty();
    body.slots.push(ValueType::I32);
    body.blocks[0].terminator = ScalarTerminator::Switch {
        slot: 0,
        cases: vec![(0, 0), (2, 0)],
        default: 0,
    };
    assert_eq!(charge(&body, 4), Some(0));
    assert_eq!(charge(&body, 3), None);

    // A single lookup still carries every row into this compilation.
    body.blocks[0].terminator = ScalarTerminator::Select(Box::new(Selection {
        slot: 0,
        low: -1,
        dst: [0; 2],
        target: 0,
        default: 0,
        site: (0, 0),
        values: vec![i32::MAX; WORK_LIMIT].into_boxed_slice(),
    }));
    assert_eq!(charge(&body, WORK_LIMIT), None);
    assert_eq!(charge(&body, WORK_LIMIT + 2), Some(0));

    // Two captures supply one block parameter used by a call.
    body.arguments = Some(Box::new(ScalarArguments {
        values: vec![ScalarValue::Captured(ValueType::I32); 3],
        transfers: vec![
            EdgeArgument {
                from: 1,
                to: 3,
                parameter: 2,
                value: 0,
            },
            EdgeArgument {
                from: 2,
                to: 3,
                parameter: 2,
                value: 1,
            },
        ],
        operands: vec![2],
    }));
    assert_eq!(charge(&body, WORK_LIMIT + 7), None);
    assert_eq!(charge(&body, WORK_LIMIT + 8), Some(0));
}

#[test]
fn last_batch_retires_waiting_inputs_and_preserves_published_entries() {
    let (sender, receiver) = mpsc::sync_channel(2);
    let published = Arc::new(AtomicU64::new(0));
    let queue = Queue {
        sender,
        published: published.clone(),
    };
    let bodies = (0..BATCHES + 2).map(|_| Some(empty())).collect();
    let tier = Tiered::new(queue, bodies);
    let backend = UnitCompiler(AtomicUsize::new(1), Mutex::default());
    let request = |index| {
        for _ in 0..COLD {
            tier.sample(index);
        }
    };
    for index in 0..BATCHES {
        request(index);
        if index + 1 == BATCHES {
            request(BATCHES);
        }
        receiver.try_recv().unwrap().run(&backend, &published);
    }
    receiver.try_recv().unwrap().run(&backend, &published);
    request(BATCHES + 1);
    assert!(receiver.try_recv().is_err());
    assert!(tier.state.inputs.lock().unwrap().remaining.is_empty());
    let stats = tier.stats();
    assert_eq!((stats.batches, stats.entries), (BATCHES, BATCHES));
    assert_eq!(stats.code_bytes, 4 * BATCHES);
    assert!(stats.first_error.unwrap().contains("budget"));
    assert!(tier.image(0, tier.snapshot()).is_some());
    assert!(tier.image(BATCHES - 1, tier.snapshot()).is_some());
    assert!(tier.image(BATCHES, tier.snapshot()).is_none());
}
