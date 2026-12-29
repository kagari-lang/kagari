use super::*;
use crate::code::tests::{add_body, authored, emit, projection::link_projected};
use kagari_bytecode::word::{Opcode, Operands};
use rpds::HashTrieSetSync;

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
    snapshot.install(&batch, &cancel).unwrap();
    let before = snapshot.clone();
    let mut changes = ChangedFacts::default();
    changes.facts.insert(Dependency::Receivers(view));
    snapshot.invalidate(&changes, &cancel).unwrap();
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

#[test]
fn private_ring_bounds_repeated_work_and_keeps_independent_roots() {
    let cancel = CancellationToken::default();
    let n = 1024;
    let chain = 11;
    for offset in [0, chain] {
        let independent = if offset == 0 { n } else { 0 };
        let entries = (0..n + chain)
            .map(|i| {
                // SAFETY: identical Unit returns. One private ring and a
                // separate short chain in both artifact orders.
                Some(unsafe {
                    let row = JitEntry::new(unit, 16384, 4).with_current(unit, 16384, 4, false);
                    if i == independent + chain - 1 {
                        return Some(row);
                    }
                    let target = if i == offset + n - 1 { offset } else { i + 1 };
                    row.with_assumptions(Box::new([Assumption::Private(target as u32)]))
                })
            })
            .collect();
        // SAFETY: static code and exact wire order.
        let image = unsafe { JitImage::new(entries, Arc::new(Code)) };
        let changes = Changes::prepare(
            n + chain,
            ChangedFacts::default(),
            vec![Some(empty()); n + chain],
            (1, &[], &bindings(n + chain)),
            Some(image),
            &cancel,
        )
        .unwrap();
        let (queue, receiver) = Queue::channel(1);
        let tier = JitCache::initial(Some(queue), changes, &cancel).unwrap();
        let snapshot = tier.state.read();
        assert!(snapshot.current(independent as u32).is_some());
        assert_eq!(snapshot.index.count, chain);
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
        assert!(!receiver.try_recv().unwrap().retained);
    }
}

#[test]
fn both_alternatives_share_one_reverse_member_and_charge_their_own_proofs() {
    let cancel = CancellationToken::default();
    let make_batch = |input| {
        // SAFETY: static Unit rows, only the conservative precondition varies.
        let image = unsafe {
            let row = JitEntry::new(unit, 16384, 4)
                .with_current(unit, 16384, 4, true)
                .with_assumptions(Box::new([Assumption::Binding(input)]));
            JitImage::new(vec![Some(row), None, None], Arc::new(Code))
        };
        Arc::new(CompileResult::new(image, Box::new([0, 1, 2]), 0))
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
    base.install(&original, &cancel).unwrap();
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
    for snapshot in [&mut shared, &mut separate] {
        snapshot.invalidate(&replaced(1, [1]), &cancel).unwrap();
        assert!(snapshot.current(0).is_none());
    }
    assert!(!shared.index.get(root.id).unwrap().rebound().is_some());
    assert!(separate.index.get(root.id).unwrap().rebound().is_some());
    separate.invalidate(&replaced(1, [2]), &cancel).unwrap();
    assert_eq!(shared.table_bytes(), separate.table_bytes());
}
