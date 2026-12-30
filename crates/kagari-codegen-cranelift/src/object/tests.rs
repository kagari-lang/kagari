use crate::CraneliftBackend;
use cranelift_codegen::settings::ProbestackStrategy;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::compact::CompactJitCompiler;
use kagari_exec::{
    abi::representation::ValueType::F64,
    jit::{
        CallArgs, CallSite, CallTarget,
        Home::Scalar,
        JitBlock, JitBody,
        JitInstruction::{Call, Numeric},
        JitSlot, NativeSsa,
        ScalarOperand::Slot,
        ScalarSnapshot,
        ScalarTerminator::Return,
    },
    numeric_exec::payload::operation::{FloatType, ScalarOperation},
};
use std::num::NonZeroUsize;

#[test]
fn compact_object_defines_sparse_exports_and_measures_native_text() {
    let backend = CraneliftBackend::for_aot().unwrap();
    let target = backend.configuration().target;
    assert_eq!(target.triple, "x86_64-pc-windows-msvc");
    assert_eq!(target.features, ["sse2"]);
    assert!(backend.isa.flags().enable_probestack());
    assert!(!backend.isa.flags().preserve_frame_pointers());
    assert_eq!(
        backend.isa.flags().probestack_strategy(),
        ProbestackStrategy::Inline
    );

    let bodies = [
        Some(JitBody {
            group_result: None,
            scalar_receiver: false,
            export_leaf: None,
            ssa: NativeSsa {
                homes: Box::new([Scalar(0), Scalar(1), Scalar(0)]),
                operands: Box::new([2]),
                ..Default::default()
            },
            overflow: Default::default(),
            slots: vec![F64, F64],
            param_count: 2,
            ref_count: 0,
            refs: Box::new([]),
            outgoing_refs: 0,
            outgoing_scalars: 2561,
            blocks: vec![JitBlock {
                parameters: Default::default(),
                staged_entry: 0,
                instructions: vec![
                    Numeric {
                        pc: 5,
                        op: ScalarOperation::FloatRem(FloatType::F64),
                        dst: 2,
                        lhs: Slot(0),
                        rhs: Some(Slot(1)),
                        fits: false,
                    },
                    // Escaping the high end of the stage area requires a real large frame.
                    Call(CallSite {
                        pc: 9,
                        target: CallTarget::Native(0),
                        args: CallArgs {
                            deferred: false,
                            ref_base: 0,
                            roots: 0,
                            scalars: ScalarSnapshot {
                                base: 2562,
                                first: 0,
                                count: 1,
                            },
                        },
                        self_tail: false,
                        result: JitSlot::Empty,
                    }),
                ],
                terminator: Return {
                    pc: 10,
                    value: JitSlot::Empty,
                },
            }],
        }),
        None,
        Some(JitBody {
            group_result: None,
            scalar_receiver: false,
            export_leaf: None,
            ssa: NativeSsa::default(),
            overflow: Default::default(),
            slots: Vec::new(),
            param_count: 0,
            ref_count: 0,
            refs: Box::new([]),
            outgoing_refs: 0,
            outgoing_scalars: 0,
            blocks: vec![JitBlock {
                parameters: Default::default(),
                staged_entry: 0,
                instructions: Vec::new(),
                terminator: Return {
                    pc: 0,
                    value: JitSlot::Empty,
                },
            }],
        }),
    ];
    let cancel = CancellationToken::default();
    let (object, metadata) = backend
        .compile_object(bodies.to_vec(), NonZeroUsize::new(3).unwrap(), &[], &cancel)
        .unwrap();
    let [Some(large), None, Some(small)] = metadata.as_slice() else {
        panic!("expected exact projected body order");
    };
    // Just over five pages forces a loop probe into the sixth page
    // after saving the return address and frame pointer.
    assert!(large.stack_bytes >= 6 * 4096 + 16);
    assert_eq!(small.stack_bytes, 16); // Only the return address and saved RBP.
    assert!(large.code_bytes > small.code_bytes && small.code_bytes > 0);
    for (name, body) in [(b"kagari_compact_0", large), (b"kagari_compact_2", small)] {
        let symbol = object.object.symbol(object.object.symbol_id(name).unwrap());
        assert!(!symbol.is_undefined() && !symbol.is_local());
        assert_eq!(symbol.size, u64::from(body.code_bytes));
    }
    assert!(object.object.symbol_id(b"kagari_compact_1").is_none());
    let directory = object
        .object
        .symbol(object.object.symbol_id(b"kagari_entries").unwrap());
    assert_eq!(directory.size, 40); // Count and two rows, with no hole for slot 1.
    let parallel = object.emit().unwrap();
    assert!(parallel.starts_with(&[0x64, 0x86])); // IMAGE_FILE_MACHINE_AMD64
    let serial = backend
        .emit_compact_object(bodies.to_vec(), NonZeroUsize::MIN, &[], &cancel)
        .unwrap();
    assert_eq!(parallel, serial.bytes);
    assert_eq!(metadata, serial.bodies);

    // Only JIT entries record the segment FP and stop PC. Measure their text
    // against the emitted function ranges, not the standalone COFF symbols.
    let host = CraneliftBackend::for_host().unwrap();
    assert!(host.isa.flags().preserve_frame_pointers());
    let jit = host.compile_jit(&bodies, bodies.len(), &cancel).unwrap();
    assert_eq!(jit.body_count(), 3);
    assert_eq!(jit.entry_count(), 2);
    assert!(jit.entry(1).is_none());
    assert_eq!(
        jit.entry(0).unwrap().select(true).stack_bytes(),
        large.stack_bytes as usize
    );
    // Cranelift 0.139 saves RSI and RDI for the Win64 segment stores.
    assert_eq!(jit.entry(2).unwrap().select(true).stack_bytes(), 32);
    assert_eq!(jit.functions().len(), 2);
    assert_eq!(
        jit.code_bytes(),
        jit.functions()
            .iter()
            .map(|f| f.bytes as usize)
            .sum::<usize>()
    );

    // Without the large probe, the x64 helper's return address is the
    // deepest touch. Standalone and JIT callers must both include it.
    let mut caller = bodies[0].clone().unwrap();
    caller.outgoing_scalars = 1;
    let Call(site) = &mut caller.blocks[0].instructions[1] else {
        unreachable!()
    };
    site.args.scalars.base = 2;
    let bodies = [Some(caller)];
    let jit = host.compile_jit(&bodies, 1, &cancel).unwrap();
    let (_, metadata) = backend
        .compile_object(bodies.into(), NonZeroUsize::MIN, &[], &cancel)
        .unwrap();
    let peak = jit.entry(0).unwrap().select(true).stack_bytes();
    assert_eq!(peak % 16, 8);
    assert_eq!(metadata[0].unwrap().stack_bytes as usize, peak);
}

#[test]
fn compact_object_rejects_cancellation_and_host_tuned_configuration() {
    let cancel = CancellationToken::default();
    let host = CraneliftBackend::for_host().unwrap();
    assert!(
        host.emit_compact_object(Vec::new(), NonZeroUsize::MIN, &[], &cancel)
            .unwrap_err()
            .is_unsupported()
    );

    let baseline = CraneliftBackend::for_aot().unwrap();
    cancel.cancel();
    let error = baseline
        .emit_compact_object(Vec::new(), NonZeroUsize::MIN, &[], &cancel)
        .unwrap_err();
    assert_eq!(
        error.diagnostics[0].message,
        "Compact native compilation cancelled"
    );
}
