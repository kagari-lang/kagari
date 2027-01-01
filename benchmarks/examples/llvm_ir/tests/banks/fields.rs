//! Linked leaves over heap fields with scalar group storage.
use super::{Storage, UNTOUCHED, effect_wire, linked_groups, stripped, windows};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_bytecode::{
    native::jit::project_image,
    word::{Opcode, Operands},
};
use kagari_codegen_llvm::{Unsupported, emit_ir};
use kagari_exec::{
    abi::native_call::JIT_STATUS_OK,
    heap,
    ids::FunctionRef,
    jit::{JitBody, JitEntryFn, JitTrap},
    native_bundle::symbol,
};
use std::ptr;

fn with_capture(source: &'static str, caller: &str, check: impl FnOnce(&JitBody, JitEntryFn)) {
    let cancel = CancellationToken::default();
    let verified = stripped(source, &cancel);
    let caller = effect_wire(&verified, caller);
    let (parts, bodies) = linked_groups(verified, &cancel);
    let wire = parts.decoded[caller]
        .iter()
        .find_map(|op| match op.operands {
            Operands::MakeClosure { target, .. } => Some(target as usize),
            _ => None,
        })
        .unwrap();
    with_leaf(&cancel, bodies, wire, check);
}

fn with_leaf(
    cancel: &CancellationToken,
    mut bodies: Vec<Option<JitBody>>,
    wire: usize,
    check: impl FnOnce(&JitBody, JitEntryFn),
) {
    for (id, body) in bodies.iter_mut().enumerate() {
        if id != wire {
            *body = None;
        }
    }
    let module = emit_ir(&bodies, Unsupported::Reject, cancel).unwrap();
    assert!(module.selected[wire]);
    let dir = tempfile::tempdir_in(concat!(env!("CARGO_MANIFEST_DIR"), "/../target")).unwrap();
    let (library, _, _) = windows::compile(dir.path(), &module, cancel);
    let body = bodies[wire].as_ref().unwrap();
    // SAFETY: the verified export has the bank entry ABI. Keep
    // the library live for the entire test invocation.
    let entry = unsafe {
        *library
            .get::<JitEntryFn>(symbol(wire as u32).as_bytes())
            .unwrap()
    };
    check(body, entry);
}

#[test]
#[ignore = "requires KAGARI_LLVM_BIN with LLVM 22.1.8 and a local linker"]
fn linked_capture_precedes_the_explicit_scalar() {
    with_capture(
        include_str!("../../../../tests/fixtures/jit-capture.kgr"),
        "snapshot",
        |body, entry| {
            assert_eq!((body.ref_count, body.param_count), (0, 3));
            for (tag, rate, expected) in [(0, -23i64, -69i32), (1, 0, 0)] {
                let mut storage = Storage::new(body);
                storage.scalars[..3].copy_from_slice(&[tag, rate as u64, 3]);
                // SAFETY: the ordinal and payload precede the sole user i32.
                let (status, out, _) = unsafe { storage.run_leaf(entry) };
                assert_eq!(
                    (status, out),
                    (
                        JIT_STATUS_OK,
                        [expected as u64, UNTOUCHED, UNTOUCHED, UNTOUCHED]
                    )
                );
            }
        },
    );
}

#[test]
#[ignore = "requires KAGARI_LLVM_BIN with LLVM 22.1.8 and a local linker"]
fn linked_capture_reads_the_old_pair_before_updating_both_words() {
    with_capture(
        include_str!("../../../../tests/fixtures/jit-cell.kgr"),
        "running",
        |body, entry| {
            let mut cell = [2u64 << 48, 1, 0];
            for (arg, expected) in [(-19i32, 0i32), (37, -19)] {
                let mut storage = Storage::new(body);
                storage.roots[0] = cell.as_mut_ptr().cast();
                storage.scalars[0] = arg as u64;
                // SAFETY: the generated leaf receives a live header followed by
                // the initialized ordinal and payload of one writable cell.
                let (status, out, _) = unsafe { storage.run_leaf(entry) };
                assert_eq!(
                    (status, out),
                    (
                        JIT_STATUS_OK,
                        [expected as u64, UNTOUCHED, UNTOUCHED, UNTOUCHED]
                    )
                );
                assert_eq!(cell, [2u64 << 48, 0, arg as u64]);
            }
        },
    );
}

// In declaration order the sensor lies between two pairs. In memory its
// root precedes both, with the ordinary i32 after the final payload.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Sample {
    header: u64,
    sensor: *mut u64,
    previous: [u64; 2],
    next: [u64; 2],
    value: u64,
}

#[test]
#[ignore = "requires KAGARI_LLVM_BIN with LLVM 22.1.8 and a local linker"]
fn linked_fields_commit_whole_pairs_in_source_order() {
    let cancel = CancellationToken::default();
    let verified = stripped(
        include_str!("../../../../tests/fixtures/jit-history.kgr"),
        &cancel,
    );
    let wire = effect_wire(&verified, "record");
    let (parts, bodies) = linked_groups(verified, &cancel);
    let add = parts.decoded[wire]
        .iter()
        .find(|op| op.opcode == Opcode::AddI32)
        .unwrap()
        .start_pc;
    with_leaf(&cancel, bodies, wire, |body, entry| {
        assert_eq!((body.ref_count, body.param_count), (2, 1));
        let sensor_header = (1u64 << 48) | u64::from(heap::STRUCT);
        let mut first = [sensor_header, 4];
        let mut second = [sensor_header, 9];
        for (alias, prior, arg, expected) in [
            (true, [1, 0], 7, Some(-19i32)),
            (false, [0, i64::MIN as u64], -7, Some(0)),
            (true, [0, i64::MAX as u64], i32::MAX, None),
        ] {
            let mut item = Sample {
                header: (5u64 << 48) | (1u64 << 32) | u64::from(heap::STRUCT),
                sensor: first.as_mut_ptr(),
                previous: [0, 71],
                next: if alias { prior } else { [0, 83] },
                value: 19,
            };
            let mut other = Sample {
                sensor: second.as_mut_ptr(),
                next: prior,
                ..item
            };
            let mut expected_item = Sample {
                previous: prior,
                ..item
            };
            let mut expected_other = other;
            let mut storage = Storage::new(body);
            let receiver = ptr::from_mut(&mut item).cast();
            storage.roots[0] = receiver;
            storage.roots[1] = if alias {
                receiver
            } else {
                ptr::from_mut(&mut other).cast()
            };
            storage.scalars[0] = arg as u64;
            // SAFETY: record receives two live struct pointers with complete
            // tails and initialized sensor roots. No allocation is admitted.
            let (status, out, pc) = unsafe { storage.run_leaf(entry) };
            if let Some(result) = expected {
                assert_eq!(status, JIT_STATUS_OK);
                assert_eq!(out, [result as u64, UNTOUCHED, UNTOUCHED, UNTOUCHED]);
                let target = if alias {
                    &mut expected_item
                } else {
                    &mut expected_other
                };
                target.next = [0, (arg + 4) as u64];
            } else {
                assert_eq!(JitTrap::from_status(status), Some((JitTrap::Overflow, add)));
                assert_eq!((out, pc), ([UNTOUCHED; 4], usize::MAX));
            }
            assert_eq!((item, other), (expected_item, expected_other));
        }
    });
}

#[test]
#[ignore = "requires KAGARI_LLVM_BIN with LLVM 22.1.8 and a local linker"]
fn empty_return_never_replays_the_outgoing_window_of_another_branch() {
    let cancel = CancellationToken::default();
    for named in [true, false] {
        let verified = stripped(
            include_str!("../../../../tests/fixtures/llvm/timer.kgr"),
            &cancel,
        );
        let wire = effect_wire(&verified, "finish");
        // An outstanding named function value pins the root-return ABI.
        // Otherwise the installed layout can return the scalar pair directly.
        let names = named
            .then_some(FunctionRef::new(wire))
            .into_iter()
            .collect();
        let (parts, bodies) = verified
            .prepare_for_link::<_, Cancelled>(false, true, &names, &cancel, |linked| {
                Ok(project_image(linked, &cancel).unwrap())
            })
            .unwrap();
        with_leaf(&cancel, bodies, wire, |body, entry| {
            assert_eq!(body.group_result.is_none(), named);
            assert_ne!(body.outgoing_refs, 0);
            let mut timer = [(2u64 << 48) | u64::from(heap::STRUCT), 1, 0];
            let mut storage = Storage::new(body);
            storage.roots[0] = timer.as_mut_ptr().cast();
            // SAFETY: the receiver holds a complete None. Only the Some branch
            // can transfer, and run_leaf rejects any unexpected callback.
            let (status, out, pc) = unsafe { storage.run_leaf(entry) };
            assert_eq!(status, JIT_STATUS_OK);
            assert!(
                storage.roots[body.refs.len()..]
                    .iter()
                    .all(|root| root.is_null())
            );
            let result = parts.decoded[wire]
                .iter()
                .find(|op| op.start_pc == pc)
                .unwrap();
            assert_eq!(result.opcode, Opcode::ReturnRef);
            let Operands::A { a } = result.operands else {
                unreachable!()
            };
            if named {
                assert_eq!(out, [UNTOUCHED; 4]);
                assert_eq!(
                    storage.roots[a as usize].addr(),
                    heap::INLINE | (1 << heap::TAG_SHIFT)
                );
            } else {
                assert_eq!(out, [1, 0, 2, UNTOUCHED]);
            }
        });
    }
}
