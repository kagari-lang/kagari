use super::*;
use kagari_exec::jit::{Home, Intrinsic};

fn length_body(receiver: u32) -> JitBody {
    let array = SlotType::Value(Ty::array(Box::new(Ty::builtin(BuiltinType::I32))));
    JitBody {
        group_result: None,
        scalar_receiver: false,
        export_leaf: None,
        ssa: NativeSsa {
            homes: Box::new([
                Scalar(0),
                Root(0),
                Root(1),
                Root(2),
                Root(0),
                Scalar(0),
                Scalar(1),
            ]),
            operands: Box::new([receiver]),
            ..NativeSsa::default()
        },
        overflow: Default::default(),
        slots: vec![U64, U64],
        param_count: 1,
        ref_count: 2,
        refs: vec![array; 3].into_boxed_slice(),
        outgoing_refs: 1,
        outgoing_scalars: 0,
        blocks: vec![JitBlock {
            parameters: Default::default(),
            staged_entry: 0,
            instructions: vec![
                BindArrayLength {
                    root: 1,
                    length: Slot(0),
                },
                CopyRoot { dst: 3, src: 1 },
                CopyRoot { dst: 4, src: 2 },
                Constant { dst: 5, bits: 16 },
                Primitive {
                    pc: 4,
                    kind: InstalledOp::Intrinsic(Intrinsic::Length),
                    args: CallArgs {
                        deferred: true,
                        ref_base: 3,
                        roots: 1,
                        ..Default::default()
                    },
                    result: JitSlot::Scalar(6),
                },
            ],
            terminator: Return {
                pc: 5,
                value: JitSlot::Scalar(6),
            },
        }],
    }
}

#[test]
fn array_length_follows_the_copy_not_the_reassigned_root_or_count() {
    // a = arr8; b = a; a = arr16. The replacement has no bound count.
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(
            &[Some(length_body(3)), Some(length_body(4))],
            JitTargets::Eager(2),
            &CancellationToken::default(),
        )
        .unwrap();
    let header = ((ArrayKind::I32 as u64) << 16) | (u64::from(heap::ARRAY) << 8);
    for (body, length, expected) in [(0, 8u64, 8), (1, 8, 16), (0, 10, 8)] {
        // A shorter synthetic binding in the last case distinguishes reuse
        // from an accidental header reload. No payload is accessed.
        let mut first = [0u64; 6];
        first[0] = header | (length << 32);
        let mut second = [0u64; 9];
        second[0] = header | (16 << 32);
        let mut roots = [
            first.as_mut_ptr().cast(),
            second.as_mut_ptr().cast(),
            ptr::null_mut(),
            ptr::null_mut(),
        ];
        let mut scalars = [8, UNWRITTEN];
        let mut banks = JitBanks {
            roots: roots.as_mut_ptr(),
            scalars: scalars.as_mut_ptr(),
            ..JitBanks::default()
        };
        let mut context = isolated_context(ptr::from_mut(&mut banks).cast());
        context.capacity = JitCapacity::CURRENT;
        let mut out = UNWRITTEN;
        // SAFETY: both arrays, banks and the current entry live through the call.
        let status = unsafe {
            image
                .entry(body)
                .unwrap()
                .select(true)
                .invoke(&mut context, [8].as_ptr(), &mut out)
        };
        assert_eq!(
            (status, out, context.return_pc),
            (JIT_STATUS_OK, expected, 5)
        );
    }
}

#[test]
fn array_length_reaches_the_expanded_root_parameter() {
    let mut parent = length_body(3);
    let mut child = parent.clone();
    let Some(Primitive { args, result, .. }) = parent.blocks[0].instructions.pop() else {
        unreachable!()
    };
    parent.blocks[0]
        .instructions
        .push(Direct(Box::new(DirectCall {
            slot: None,
            captures: None,
            scalar_receiver: false,
            target: 1,
            pc: 4,
            args,
            result,
        })));
    child.param_count = 0;
    child.ref_count = 1;
    child.refs = Box::new([parent.refs[0].clone()]);
    child.slots = vec![U64];
    child.ssa.homes = Box::new([Root(0), Scalar(0)]);
    child.ssa.operands = Box::new([0]);
    child.blocks[0].instructions = vec![Primitive {
        pc: 0,
        kind: InstalledOp::Intrinsic(Intrinsic::Length),
        args: CallArgs {
            ref_base: 1,
            ..args
        },
        result: JitSlot::Scalar(1),
    }];
    child.blocks[0].terminator = Return {
        pc: 1,
        value: JitSlot::Scalar(1),
    };
    let input = [Some(parent), Some(child)];
    let graph = Graph::optimized(
        &input,
        Default::default(),
        Binding::Current,
        &CancellationToken::default(),
    )
    .unwrap();
    let body = graph.bodies()[0].as_ref().unwrap();
    let receiver = body
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .find_map(|op| match op {
            Primitive { args, .. } => Some(args.root_values(&body.ssa.operands)[0]),
            _ => None,
        })
        .expect("expanded length query");
    assert!(matches!(body.ssa.homes[receiver as usize], Home::Local(_)));
    assert_eq!(
        graph.analysis(0).unwrap().guards.array_length(receiver),
        Some(Slot(0))
    );
}
