use super::*;
use crate::code::tests::{add_body, authored, emit, empty_product, projection::link_projected};
use kagari_bytecode::word::{Opcode, Operands};
use kagari_exec::jit::{
    JitCore, LeafExport,
    origins::{Part, Transition},
    proof::{self, Outcome},
};
use rpds::HashTrieSetSync;
use std::{
    cell::Cell,
    thread,
    time::{Duration, Instant},
};

#[test]
fn a_receiver_set_proof_invalidates_only_the_unguarded_consumer() {
    let cancel = CancellationToken::default();
    let mut program = authored(
        "interfaces.kgr",
        include_str!("../../../../../tests/fixtures/compact-kernel-interfaces.kgr"),
        &cancel,
    );
    let unit_type = Ty::builtin(BuiltinType::Unit);
    let roots = ["guarded", "unguarded"].map(|name| {
        let index = add_body(&mut program, name, unit_type.clone());
        emit(
            &mut program.functions[index],
            Opcode::ReturnUnit,
            Operands::None,
        );
        program.functions[index].identity.clone()
    });
    let linked = link_projected(verify(program), &cancel).unwrap();
    let revision = &linked.revision;
    let mut snapshot = (*revision.compiled.backend().unwrap().state.read()).clone();
    let [guarded, unguarded] = roots.map(|name| {
        revision
            .code
            .inline_target(linked.function_ref(&name).unwrap())
            .unwrap()
            .index()
    });
    let (address, pc) = snapshot
        .inputs
        .iter()
        .flatten()
        .find_map(|body| {
            body.input
                .blocks
                .iter()
                .flat_map(|b| &b.instructions)
                .find_map(|op| match op {
                    JitInstruction::Call(CallSite {
                        target: CallTarget::Interface { .. },
                        pc,
                        ..
                    }) => Some((body.address, *pc)),
                    _ => None,
                })
        })
        .expect("linked interface call");
    let view = revision
        .code
        .body(BodyIndex::new(address))
        .unwrap()
        .receiver_view(pc)
        .unwrap();
    // SAFETY: both synthetic consumers are exact Unit returns. Only
    // the second declares the extra receiver-set precondition.
    let image = unsafe {
        let row = || JitEntry::new(unit, 16384, 4).with_current(unit, 16384, 4, false);
        JitImage::new(
            vec![
                Some(row()),
                Some(row().with_assumptions(Box::new([Assumption::Receivers { input: 2, pc }]))),
                None,
            ],
            Arc::new(Code),
        )
    };
    let batch = Arc::new(CompileResult::new(
        image,
        Box::new([guarded, unguarded, address]),
        0,
    ));
    snapshot.install(&batch, &[], &cancel).unwrap();
    let before = snapshot.clone();
    let mut changes = ChangedFacts::default();
    changes.facts.insert(Dependency::Receivers(view));
    snapshot.invalidate(&changes, false, &cancel).unwrap();
    assert!(before.current(unguarded).is_some());
    assert!(snapshot.current(unguarded).is_none());
    assert!(Arc::ptr_eq(
        &snapshot.current(guarded).unwrap().batch,
        &batch
    ));
    assert!(
        snapshot
            .general(snapshot.body(unguarded).unwrap())
            .is_some()
    );
}

// Exercise the same validated machine evidence for public and private-only
// consumers. Only the static Unit entries are callable in these fixtures.
pub(super) fn machine_image(
    entries: Vec<Option<JitEntry>>,
    evidence: impl IntoIterator<Item = (usize, Box<[Assumption]>)>,
) -> JitImage {
    let mut cores = Vec::new();
    let mut functions = Vec::new();
    let n = entries.len();
    for (body, assumptions) in evidence {
        let start = 100 + body * 16;
        let mut f = publication::machine_function(start, body as u32, Transition::Effect(0));
        f.part = Part::Core;
        functions.push(f);
        cores.push(JitCore {
            body,
            start,
            stack_bytes: 16384,
            assumptions,
        });
    }
    // SAFETY: metadata-only synthetic ranges. Never jump to a synthetic PC.
    let image = unsafe {
        JitImage::new(entries, Arc::new(Code))
            .with_cores(cores)
            .with_functions(functions)
    };
    crate::compact::jit::validate(
        &image,
        &vec![Some(empty()); n],
        n,
        n,
        &CancellationToken::default(),
    )
    .unwrap();
    image
}

#[test]
fn private_ring_bounds_repeated_work_and_keeps_independent_roots() {
    let cancel = CancellationToken::default();
    let n = 1024;
    let chain = 11;
    for offset in [0, chain] {
        let independent = if offset == 0 { n } else { 0 };
        let ring = || {
            let entries = (0..n + chain)
                .map(|_| {
                    // SAFETY: both static functions return Unit.
                    Some(unsafe {
                        JitEntry::new(unit, 16384, 4).with_current(unit, 16384, 4, false)
                    })
                })
                .collect();
            let cores = (0..n + chain).map(|i| {
                let target = if i == offset + n - 1 { offset } else { i + 1 };
                let edge =
                    (i != independent + chain - 1).then_some(Assumption::Private(target as u32));
                (i, edge.into_iter().collect())
            });
            machine_image(entries, cores)
        };
        let image = ring();
        let changes = Changes::prepare(
            n + chain,
            ChangedFacts::default(),
            vec![Some(empty()); n + chain],
            (1, &[], &bindings(n + chain)),
            Some((image, n + chain)),
            &cancel,
        )
        .unwrap();
        let (queue, receiver) = Queue::channel(1);
        let tier = JitCache::initial(Some(queue), changes, &cancel).unwrap();
        let snapshot = tier.state.read();
        assert!(snapshot.current(independent as u32).is_some());
        assert_eq!(snapshot.index.count, chain);
        if offset == 0 {
            let image = ring();
            let mut batch = CompileResult::new(image, (0..(n + chain) as u32).collect(), 1);
            batch.published = 1;
            let mut retry = (*snapshot).clone();
            let batch = Arc::new(batch);
            assert!(!retry.install(&batch, &[], &cancel).unwrap());
            assert_eq!(retry.table_bytes(), snapshot.table_bytes());
            retry.index = Entries::default();
            assert!(!retry.install(&batch, &[], &cancel).unwrap());
            assert_eq!(retry.index.batches(), 0);
            assert!(retry.general(retry.body(0).unwrap()).is_none());
        }
        assert!(
            (0..n + chain).all(|i| snapshot.general(snapshot.body(i as u32).unwrap()).is_some())
        );
        let edit = Changes::prepare(
            n + chain,
            replaced(1, [(offset + n - 1) as u32]),
            vec![],
            (2, &[], &[]),
            None,
            &cancel,
        )
        .unwrap();
        let next = tier.successor(tier.queue.clone());
        let mut commit = next.stage(&tier, &edit, &cancel).unwrap().unwrap();
        commit.switch();
        commit.finish();
        let view = next.capture(next.epoch());
        assert_eq!(view.snapshot.index.count, chain);
        assert!(view.snapshot.current(independent as u32).is_some());
        let predecessor = view.snapshot.body((offset + n - 2) as u32).unwrap();
        for _ in 0..LOOP {
            next.sample_body(predecessor, Some(&view), false);
        }
        assert_ne!(receiver.try_recv().unwrap().demand, Demand::RebindLoop);
    }
}

#[test]
fn both_alternatives_share_one_reverse_member_and_charge_their_own_proofs() {
    let cancel = CancellationToken::default();
    let live = Arc::new(Live::default());
    let state = State::new(JitSnapshot::default(), false);
    let make_batch = |input| {
        // SAFETY: static Unit rows, only the conservative precondition varies.
        let image = unsafe {
            let row = JitEntry::new(unit, 16384, 4)
                .with_current(unit, 16384, 4, true)
                .with_assumptions(Box::new([Assumption::Binding(input)]));
            JitImage::new(vec![Some(row), None, None], Arc::new(Code))
        };
        let mut batch = CompileResult::new(image, Box::new([0, 1, 2]), 1);
        batch.published = 1;
        batch.charge(&live, &state).unwrap();
        Arc::new(batch)
    };
    let change = Changes::prepare(
        3,
        ChangedFacts::default(),
        vec![Some(empty()); 3],
        (1, &[], &bindings(3)),
        None,
        &cancel,
    )
    .unwrap();
    let (mut base, _) = change.apply(JitSnapshot::default(), &cancel).unwrap();
    let root = base.body(0).unwrap().clone();
    let original = make_batch(1);
    base.install(&original, &[], &cancel).unwrap();
    let mut shared = base.clone();
    let mut separate = base.clone();
    shared
        .install_rebound(&root, &make_batch(1), &cancel)
        .unwrap();
    separate
        .install_rebound(&root, &make_batch(2), &cancel)
        .unwrap();
    assert_eq!(
        separate.index.directory_bytes() - shared.index.directory_bytes(),
        size_of::<BodyId>() + size_of::<(Dependency, HashTrieSetSync<BodyId>)>()
    );
    assert_eq!(
        shared.table_bytes() - base.table_bytes(),
        original.table_bytes() + shared.index.directory_bytes() - base.index.directory_bytes()
    );
    let mut same = shared.clone();
    let mut distinct = separate.clone();
    for snapshot in [&mut same, &mut distinct] {
        snapshot
            .invalidate(&replaced(1, [1]), true, &cancel)
            .unwrap();
        assert!(snapshot.current(0).is_none());
    }
    assert!(same.index.get(root.id).is_none());
    assert!(distinct.index.get(root.id).unwrap().rebound().is_some());
    let reset = distinct
        .invalidate(&replaced(1, [2]), true, &cancel)
        .unwrap();
    assert!(reset.retained.is_empty());
    assert_eq!(reset.active.len(), 1);
    assert!(distinct.index.get(root.id).is_none());
    assert_eq!(same.table_bytes(), distinct.table_bytes());
    for snapshot in [&mut shared, &mut separate] {
        snapshot
            .invalidate(&replaced(1, [1]), false, &cancel)
            .unwrap();
        assert!(snapshot.current(0).is_none());
    }
    assert!(!shared.index.get(root.id).unwrap().rebound().is_some());
    assert!(separate.index.get(root.id).unwrap().rebound().is_some());
    separate
        .invalidate(&replaced(1, [2]), false, &cancel)
        .unwrap();
    assert_eq!(shared.table_bytes(), separate.table_bytes());
}

#[test]
fn an_exact_interface_call_imports_the_replaced_method() {
    const URI: &str = "interfaces.kgr";
    let cancel = CancellationToken::default();
    let before = include_str!("../../../../../tests/fixtures/compact-kernel-interfaces.kgr")
        .replace(
            "pub fn make(value: i32) -> Read",
            "pub fn make(value: i32) -> i32",
        )
        .replacen("    view\n}", "    view.read(value, counter(2))\n}", 1);
    let after = before.replace("self.value * 10", "self.value * 11");
    let base = link_projected(verify(authored(URI, &before, &cancel)), &cancel).unwrap();
    let caller = base.bind_export("make").unwrap();
    let slot = base.revision.resolve_named(&caller).unwrap();
    let shared = SharedProgram::new(base.clone());
    let target = |revision: &Revision| {
        let snapshot = revision.compiled.backend().unwrap().state.read();
        let root = snapshot
            .body(revision.code.inline_target(slot).unwrap().index())
            .unwrap();
        let job = selection::Selection::new(&snapshot, root, Some(&revision.code))
            .unwrap()
            .unwrap();
        let method = job.bodies[0]
            .as_ref()
            .unwrap()
            .blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .find_map(|op| match op {
                JitInstruction::Call(CallSite {
                    target: CallTarget::Interface { implementation, .. },
                    ..
                }) => *implementation,
                _ => None,
            })
            .expect("exact implementation");
        assert!(job.bodies[method.index()].is_some());
        let address = job.origins[method.index()];
        let method = snapshot.body(address).unwrap();
        let mut missing = (*snapshot).clone();
        missing.inputs.set_mut(address as usize, None);
        let partial = selection::Selection::new(&missing, root, Some(&revision.code))
            .unwrap()
            .unwrap();
        assert_eq!(partial.omitted, [Dependency::Definition(method.id)]);
        (root.id, method.id, method.slot.unwrap())
    };
    let (a, b, method_slot) = target(&base.revision);
    shared
        .publish(patch::edit(&base, URI, &before, &after, &cancel))
        .unwrap();
    let (caller, method, new_slot) = target(&shared.snapshot());
    assert_eq!(a, caller);
    assert_ne!(b, method);
    assert_eq!(method_slot, new_slot);
    assert_eq!(
        shared.snapshot().code.ordinary(method_slot).unwrap().id(),
        method
    );
}

#[test]
fn a_larger_sibling_cannot_supply_missing_stack_evidence() {
    unsafe extern "C" fn leaf() {}

    let bodies = [0, 1].map(|slot| {
        let mut body = empty();
        body.export_leaf = Some(LeafExport::Slot(slot));
        Some(body)
    });
    unsafe extern "C" fn sibling_leaf() {
        std::hint::black_box(1);
    }

    let check = |general, current, export, include_core| {
        // SAFETY: metadata only. Neither the missing bounds nor the erased
        // leaf addresses are ever used for execution or publication.
        let image = unsafe {
            let sibling =
                JitEntry::new(unit, 16384, 4).with_linkage(None, Some((sibling_leaf, 16384)));
            let entry = JitEntry::new(unit, general, 4)
                .with_current(unit, current, 4, false)
                .with_linkage(None, Some((leaf, export)));
            let mut cores = Vec::new();
            let mut functions = Vec::new();
            for (body, (address, stack_bytes)) in [
                (sibling_leaf as *const (), 16384),
                (leaf as *const (), 8192),
            ]
            .into_iter()
            .enumerate()
            {
                if body == 1 && !include_core {
                    break;
                }
                let start = address.addr();
                let mut f =
                    publication::machine_function(start, body as u32, Transition::Effect(0));
                f.part = Part::Core;
                functions.push(f);
                cores.push(JitCore {
                    body,
                    start,
                    stack_bytes,
                    assumptions: Box::default(),
                });
            }
            JitImage::new(vec![Some(sibling), Some(entry)], Arc::new(Code))
                .with_cores(cores)
                .with_functions(functions)
        };
        crate::compact::jit::validate(&image, &bodies, 2, 2, &CancellationToken::default())
    };
    assert_eq!(check(8192, 8192, 8192, true), Ok(()));
    assert_eq!(
        check(8192, 8192, 8192, false),
        Err(JitPreparationError::InvalidImage)
    );
    for (general, current, export) in [
        (8192, 8192, 0),
        (8192, 8192, 16384),
        (0, 8192, 8192),
        (8192, 0, 8192),
    ] {
        assert_eq!(
            check(general, current, export, true),
            Err(JitPreparationError::InvalidImage)
        );
    }
}

#[test]
fn only_private_edges_require_an_emitted_destination() {
    let bodies = [Some(empty()), None, Some(empty())];
    let cancel = CancellationToken::default();
    let check = |fact| {
        // SAFETY: static Unit return. The test only validates metadata.
        let image = unsafe {
            let entry = JitEntry::new(unit, 16384, 4).with_assumptions(Box::new([fact]));
            JitImage::new(vec![Some(entry), None, None], Arc::new(Code))
        };
        crate::compact::jit::validate(&image, &bodies, 2, 3, &cancel)
    };
    assert_eq!(check(Assumption::Binding(2)), Ok(()));
    for fact in [Assumption::Private(2), Assumption::Binding(1)] {
        assert!(matches!(
            check(fact),
            Err(JitPreparationError::InvalidImage)
        ));
    }
    // SAFETY: a correctly typed public entry is still forbidden in the import suffix.
    let suffix = unsafe {
        JitImage::new(
            vec![None, None, Some(JitEntry::new(unit, 16384, 4))],
            Arc::new(Code),
        )
    };
    assert_eq!(
        crate::compact::jit::validate(&suffix, &bodies, 2, 3, &cancel),
        Err(JitPreparationError::InvalidImage)
    );
    let compiler = ProjectionOnly::default();
    for (target_end, required) in [(4, None), (2, Some(FunctionRef::new(2)))] {
        let input = CompileInput {
            bodies: &bodies,
            targets: JitTargets::Eager(target_end),
            slots: 3,
            required,
        };
        assert!(matches!(
            input.compile(&compiler, &cancel),
            Err(JitPreparationError::Compile(_))
        ));
    }
}

#[test]
fn public_and_private_consumers_use_only_their_own_final_proofs() {
    let cancel = CancellationToken::default();
    // A directly calls private B. B folded C. D uses conservative slot
    // dispatch. E absorbed B without consuming the separate B → C proof.
    for publish_b in [false, true] {
        let row = |proofs: Vec<Assumption>| {
            // SAFETY: static Unit return for identical synthetic bodies.
            Some(unsafe {
                JitEntry::new(unit, 16384, 4)
                    .with_current(unit, 16384, 4, false)
                    .with_assumptions(proofs.into())
            })
        };
        let entries = vec![
            row(vec![Assumption::Private(1)]),
            if publish_b { row(vec![]) } else { None },
            row(vec![]),
            row(vec![]),
            row(vec![Assumption::Binding(1)]),
        ];
        let image = machine_image(
            entries,
            [(1, vec![Assumption::Binding(2)].into_boxed_slice())],
        );
        let change = Changes::prepare(
            5,
            ChangedFacts::default(),
            vec![Some(empty()); 5],
            (4, &[], &bindings(5)),
            Some((image, 5)),
            &cancel,
        )
        .unwrap();
        let (mut snapshot, _) = change.apply(JitSnapshot::default(), &cancel).unwrap();
        let a = snapshot.body(0).unwrap().clone();
        let d = snapshot.current(3).unwrap().batch.clone();
        let full = snapshot.index.dependency_bytes();
        assert!(full > 0 && full < snapshot.table_bytes());
        let mut branch = snapshot.clone();
        branch
            .invalidate(&replaced(4, [1]), false, &cancel)
            .unwrap();
        assert!(branch.current(0).is_none());
        assert!(branch.current(4).is_none());
        assert!(branch.current(2).is_some());
        assert!(branch.current(3).is_some());
        let reset = snapshot
            .invalidate(&replaced(4, [2]), false, &cancel)
            .unwrap();
        assert!(snapshot.current(0).is_none() && snapshot.current(1).is_none());
        assert!(snapshot.general(&a).is_some());
        assert!(reset.active.iter().any(|body| Arc::ptr_eq(body, &a)));
        assert!(Arc::ptr_eq(&snapshot.current(3).unwrap().batch, &d));
        assert!(snapshot.current(4).is_some());
        assert_eq!(snapshot.index.count, 2);
        let remaining = snapshot.index.dependency_bytes();
        assert!(remaining > 0 && remaining < full);
        branch
            .invalidate(&replaced(4, [2]), false, &cancel)
            .unwrap();
        assert_eq!(branch.index.dependency_bytes(), 0);
        assert!(
            selection::Selection::new(&snapshot, &a, None)
                .unwrap()
                .is_some()
        );
    }
}

// Model the final private transfers from the actual dense compiler input.
// In particular a hole in place of the loop must not shorten the proof.
fn private_chain(bodies: &[Option<JitBody>]) -> Vec<Box<[Assumption]>> {
    assert_eq!(bodies.len(), 34);
    assert!(bodies[2].as_ref().unwrap().has_loop());
    let mut remaining = RECOVERY_WORK;
    let mut evidence: Vec<Box<[Assumption]>> = Vec::new();
    for (i, body) in bodies.iter().enumerate() {
        let body = body.as_ref().expect("complete private chain");
        remaining = charge(body, remaining).unwrap();
        let target = match body.blocks[0].instructions.as_slice() {
            [JitInstruction::Dispatch(group)] if i == 0 => {
                assert_eq!(group.arms.len(), 1);
                group.arms[0].target
            }
            [JitInstruction::Direct(site)] if i != 0 => site.target,

            [] if i == 33 => {
                evidence.push(Box::default());
                continue;
            }
            _ => panic!("unexpected private input {i}"),
        };
        assert_eq!(target, i + 1);
        evidence.push(Box::new([Assumption::Private(target as u32)]));
    }
    assert!(RECOVERY_WORK - remaining < RECOVERY_WORK / 100);
    evidence
}

fn chain_proof(root: usize, evidence: &[Box<[Assumption]>], cancel: &CancellationToken) -> Outcome {
    proof::walk(
        root,
        &evidence[root],
        |i| evidence.get(i).map(AsRef::as_ref),
        |_| true,
        cancel,
    )
    .unwrap()
}

struct PrivateChain;

// SAFETY: the worker returns no executable addresses.
unsafe impl JitPreparation for PrivateChain {
    fn prepare(
        &self,
        bodies: &[Option<JitBody>],
        targets: JitTargets,
        cancel: &CancellationToken,
    ) -> Result<JitImage, JitPreparationError> {
        assert_eq!(targets, JitTargets::Worker);
        let mut evidence = private_chain(bodies);
        assert_eq!(chain_proof(0, &evidence, cancel), Outcome::OverBudget);
        // Leave the dense inputs intact, but use a checked last call.
        assert_eq!(&*evidence[32], &[Assumption::Private(33)]);
        evidence[32] = Box::default();
        assert_eq!(chain_proof(0, &evidence, cancel), Outcome::Complete);
        Ok(JitImage::proof_skipped(bodies.len(), Arc::new(Code)))
    }
}

#[test]
fn complete_recovery_graph_cannot_escape_the_proof_limit() {
    let cancel = CancellationToken::default();
    let mut bodies = vec![Some(empty()); 34];
    for (i, body) in bodies.iter_mut().enumerate().take(33) {
        let body = body.as_mut().unwrap();
        if i == 2 {
            *body = recovery::hot_loop(3);
        } else {
            body.blocks[0].instructions.push(if i == 0 {
                recovery::dispatch(1)
            } else {
                recovery::ordinary(i + 1)
            });
        }
    }
    let mut slots = bindings(bodies.len());
    slots[1] = None;
    let evidence = private_chain(&bodies);
    // The callback's own 32-edge proof fits. Only the root loses its
    // current entry; the other foreground rows keep their private cores.
    let entries = (0..bodies.len())
        .map(|i| {
            // SAFETY: metadata-only fixture; never invoke these synthetic rows.
            Some(unsafe {
                match chain_proof(i, &evidence, &cancel) {
                    Outcome::OverBudget => JitEntry::general_only(unit, 16384, 4),
                    Outcome::Complete => JitEntry::new(unit, 16384, 4),
                    other => panic!("invalid foreground proof for {i}: {other:?}"),
                }
            })
        })
        .collect();
    let image = machine_image(entries, evidence.into_iter().enumerate().skip(1));
    let changes = Changes::prepare(
        slots.len(),
        ChangedFacts::default(),
        bodies,
        (1, &[], &slots),
        Some((image, slots.len())),
        &cancel,
    )
    .unwrap();
    assert!(changes.pending_recovery);
    let (queue, receiver) = Queue::channel(1);
    let clock = queue.published.clone();
    let tier = JitCache::initial(Some(queue), changes, &cancel).unwrap();
    let view = tier.capture(tier.epoch());
    let root = view.snapshot.body(0).unwrap();
    assert!(view.snapshot.body(2).unwrap().hot.is_some());
    let foreground = &view.snapshot.general(root).unwrap().batch;
    assert!(view.snapshot.current(0).is_none());
    assert_eq!(root.sample.count.load(Ordering::Relaxed), LOOP);
    let sample = || {
        for _ in 0..LOOP {
            tier.sample_body(root, Some(&view), false);
        }
        receiver.try_recv()
    };
    let request = sample().unwrap();
    assert_eq!(request.demand, Demand::Ordinary);
    request.run(&PrivateChain, &clock);
    assert_eq!(
        tier.stats().first_error.as_deref(),
        Some("no publishable optimized entry")
    );
    assert_eq!(root.sample.selection_kind(), Kind::Full);
    assert!(root.sample.declined(&tier.state, view.cutoff()));
    assert_eq!(root.sample.count.load(Ordering::Relaxed), LOOP);
    assert!(matches!(sample(), Err(TryRecvError::Empty)));
    let after = tier.state.read();
    assert_eq!((tier.epoch(), after.cutoff), (0, 0));
    assert!(Arc::ptr_eq(&view.snapshot, &after));
    assert!(after.current(0).is_none());
    assert!(Arc::ptr_eq(&after.general(root).unwrap().batch, foreground));
    for i in 1..=33 {
        let sibling = after.current(i).unwrap();
        assert_eq!(sibling.local, i as usize);
        assert!(Arc::ptr_eq(&sibling.batch, foreground));
    }
}

struct Structural;

// SAFETY: only static Unit entries or an empty structural skip are returned.
unsafe impl JitPreparation for Structural {
    fn prepare(
        &self,
        bodies: &[Option<JitBody>],
        targets: JitTargets,
        _: &CancellationToken,
    ) -> Result<JitImage, JitPreparationError> {
        if targets == JitTargets::Worker {
            assert_eq!(bodies.len(), 2);
            assert!(bodies[1].is_some());
            return Ok(JitImage::proof_skipped(bodies.len(), Arc::new(Code)));
        }
        assert_eq!(bodies, [Some(empty()), Some(empty())]);
        // SAFETY: both projections are exactly the static Unit body.
        Ok(unsafe {
            JitImage::new(
                vec![
                    Some(JitEntry::general_only(unit, 16384, 4)),
                    Some(JitEntry::new(unit, 16384, 4)),
                ],
                Arc::new(Code),
            )
        })
    }
}

#[test]
fn required_general_can_resample_but_a_single_copy_is_current() {
    let cancel = CancellationToken::default();
    let bodies = vec![Some(empty()), Some(empty())];
    let image = CompileInput {
        bodies: &bodies,
        targets: JitTargets::Eager(2),
        slots: 2,
        required: Some(FunctionRef::new(0)),
    }
    .compile(&Structural, &cancel)
    .unwrap();
    let changes = Changes::prepare(
        2,
        ChangedFacts::default(),
        bodies,
        (1, &[], &bindings(2)),
        Some((image, 2)),
        &cancel,
    )
    .unwrap();
    assert!(changes.pending_recovery);
    let (queue, receiver) = Queue::channel(1);
    let tier = JitCache::initial(Some(queue), changes, &cancel).unwrap();
    let view = tier.capture(tier.epoch());
    let root = view.snapshot.body(0).unwrap();
    assert!(view.snapshot.general(root).is_some());
    assert!(view.snapshot.current(0).is_none());
    assert!(view.snapshot.current(1).is_some());
    assert_eq!(root.sample.count.load(Ordering::Relaxed), LOOP);
    assert_eq!(
        view.snapshot
            .body(1)
            .unwrap()
            .sample
            .count
            .load(Ordering::Relaxed),
        SKIP
    );
    for _ in 0..LOOP {
        tier.sample_body(root, Some(&view), false);
    }
    assert!(receiver.try_recv().is_ok());
}

const WORKER_WAIT: Duration = Duration::from_secs(10);

thread_local! {
    static RECOVERED: Cell<bool> = const { Cell::new(false) };
}

unsafe extern "C" fn recovered_unit(ctx: *mut JitVmCtx, args: *const u64, out: *mut u64) -> i32 {
    RECOVERED.set(true);
    // SAFETY: the worker accepts exactly the same Unit return as the foreground.
    unsafe { unit(ctx, args, out) }
}

struct InitialEager {
    general_only: bool,
    requests: mpsc::Sender<mpsc::Sender<()>>,
}

// SAFETY: all three static routes implement the checked no-argument Unit return.
unsafe impl JitPreparation for InitialEager {
    fn prepare(
        &self,
        bodies: &[Option<JitBody>],
        targets: JitTargets,
        _: &CancellationToken,
    ) -> Result<JitImage, JitPreparationError> {
        let [Some(body)] = bodies else {
            panic!("expected only the linked entry")
        };
        assert_eq!((body.param_count, body.ref_count), (0, 0));
        assert_eq!(body.blocks, empty().blocks);
        // SAFETY: a single ReturnUnit at PC zero with no preceding effects.
        let entry = match targets {
            JitTargets::Eager(1) if self.general_only => unsafe {
                JitEntry::general_only(unit, 16384, 4)
            },
            JitTargets::Eager(1) => unsafe { JitEntry::new(unit, 16384, 4) },
            JitTargets::Worker => {
                let (resume, gate) = mpsc::channel();
                self.requests.send(resume).unwrap();
                gate.recv_timeout(WORKER_WAIT).unwrap();
                // SAFETY: the current route only adds a thread-local observation.
                unsafe {
                    JitEntry::new(unit, 16384, 4).with_current(recovered_unit, 16384, 4, false)
                }
            }
            _ => panic!("unexpected compilation {targets:?}"),
        };
        // SAFETY: the static entry matches the sole linked projection.
        Ok(unsafe { JitImage::new(vec![Some(entry)], Arc::new(Code)) })
    }
}

#[test]
fn initial_eager_general_only_can_recover_without_a_patch() {
    let cancel = CancellationToken::default();
    for general_only in [true, false] {
        let mut program = empty_product("initial-eager");
        let main = add_body(&mut program, "main", Ty::builtin(BuiltinType::Unit));
        emit(
            &mut program.functions[main],
            Opcode::ReturnUnit,
            Operands::None,
        );
        program.entry = Some(FunctionRef::new(main));
        let (requests, worker) = mpsc::channel();
        let backend = Arc::new(InitialEager {
            general_only,
            requests,
        });
        let config = JitPreparationConfig::new(JitMode::Eager, backend, true);
        let linked =
            Published::link_initial(verify(program), Bindings::default(), &config, &cancel)
                .unwrap();
        let shared = Arc::new(SharedProgram::new(linked));
        let revision = shared.snapshot();
        let tier = revision.compiled.backend().unwrap();
        assert!(tier.eager());
        assert_eq!(tier.sampling(), general_only);
        let before = tier.state.read();
        let root = before.body(0).unwrap();
        assert!(before.general(root).is_some());
        assert_eq!(before.current(0).is_none(), general_only);
        let mut vm = Vm::actor(shared, RuntimeLimits::default());
        for remaining in (1..=LOOP).rev() {
            assert_eq!(
                root.sample.count.load(Ordering::Relaxed),
                if general_only { remaining } else { SKIP }
            );
            assert!(matches!(worker.try_recv(), Err(TryRecvError::Empty)));
            assert!(matches!(vm.run_entry(&cancel).unwrap().1, Value::Unit));
            assert!(!RECOVERED.take());
        }
        assert_eq!(vm.jit_entries(), u64::from(LOOP));
        assert_eq!(tier.epoch(), 0);
        if general_only {
            let resume = worker.recv_timeout(WORKER_WAIT).unwrap();
            assert!(tier.state.read().current(0).is_none());
            resume.send(()).unwrap();
            let deadline = Instant::now() + WORKER_WAIT;
            while tier.epoch() == 0 {
                assert!(
                    Instant::now() < deadline,
                    "worker did not publish: {:?}",
                    tier.stats().first_error
                );
                thread::yield_now();
            }
            assert_eq!(tier.epoch(), 1);
            assert_eq!(tier.state.read().current(0).unwrap().batch.generation, 1);
            assert!(before.current(0).is_none());
        }
        assert!(matches!(vm.run_entry(&cancel).unwrap().1, Value::Unit));
        assert_eq!(RECOVERED.take(), general_only);
        assert_eq!(vm.jit_entries(), u64::from(LOOP) + 1);
        assert!(matches!(worker.try_recv(), Err(TryRecvError::Empty)));
        assert_eq!(tier.epoch(), u64::from(general_only));
        assert_eq!(tier.stats().first_error, None);
    }
}

#[test]
fn structural_skip_does_not_split_or_publish() {
    let (queue, receiver) = Queue::channel(1);
    let clock = queue.published.clone();
    let tier = JitCache::new(queue, vec![Some(caller_loop()), Some(empty())]);
    let sample = || {
        for _ in 0..COLD {
            tier.sample(0);
        }
        receiver.try_recv().ok()
    };
    sample().unwrap().run(&Structural, &clock);
    assert_eq!(
        tier.stats().first_error.as_deref(),
        Some("no publishable optimized entry")
    );
    assert_eq!((tier.epoch(), tier.stats().batches), (0, 0));
    assert!(sample().is_none());
}
