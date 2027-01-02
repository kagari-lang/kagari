//! Exercise the checked bank protocol with replacement storage at every handoff.
mod fields;

use super::{UNTOUCHED, unexpected_effect, unexpected_remember, windows};
use kagari::engine::source::{self, SourceSession};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_bytecode::{
    artifact::CompactArtifact,
    native::jit::project_image,
    verify::{VerifiedCompactParts, VerifiedCompactProgram, groups::Action},
    word::{Opcode, Operands, ResultSlot},
};
use kagari_codegen_llvm::{Unsupported, emit_ir};
use kagari_exec::{
    abi::native_call::{JIT_STATUS_ENGINE_FAULT, JIT_STATUS_OK},
    heap::{self, ArrayKind},
    ids::FunctionRef,
    jit::{
        EnumOp, EnumPayload, FieldShape, Home, JitBanks, JitBody, JitEntryFn, JitInstruction,
        JitSlot, JitTrap, JitVmCtx, Transfer,
    },
    layout::transport::GroupLayout,
    native_bundle::symbol,
};
use kagari_source::source::SourceFile;
use libloading::Library;
use std::{ffi::c_void, mem, ptr};

#[derive(Clone)]
struct Storage {
    roots: Vec<*mut c_void>,
    scalars: Vec<u64>,
}

impl Storage {
    fn new(body: &JitBody) -> Self {
        Self {
            roots: vec![ptr::null_mut(); body.refs.len() + body.outgoing_refs],
            scalars: vec![UNTOUCHED; body.slots.len() + body.outgoing_scalars],
        }
    }

    // The caller supplies the verified entry and all live objects.
    unsafe fn run_leaf(&mut self, entry: JitEntryFn) -> (i32, [u64; 4], usize) {
        unsafe { self.run_with_barrier(entry, unexpected_remember) }
    }

    // The callback must neither unwind nor collect.
    unsafe fn run_with_barrier(
        &mut self,
        entry: JitEntryFn,
        remember: unsafe extern "C" fn(*mut c_void, *mut u8),
    ) -> (i32, [u64; 4], usize) {
        let mut banks = JitBanks {
            roots: self.roots.as_mut_ptr(),
            scalars: self.scalars.as_mut_ptr(),
            ..Default::default()
        };
        let mut ctx = JitVmCtx::new(
            ptr::from_mut(&mut banks).cast(),
            unexpected_effect,
            unexpected_call,
            unexpected_effect,
            remember,
        );
        let mut out = [UNTOUCHED; 4];
        // SAFETY: both banks live through this synchronous leaf call.
        let status = unsafe { entry(&mut ctx, banks.scalars, out.as_mut_ptr()) };
        (status, out, ctx.return_pc)
    }
}

#[derive(Clone, Copy)]
enum Reply {
    Root(usize, *mut c_void),
    Scalar(usize, u64),
}

#[repr(C)]
struct Invocation {
    banks: JitBanks,
    current: Storage,
    retired: Vec<Storage>,
    replies: Vec<(usize, Reply)>,
    calls: Vec<usize>,
    fail: bool,
}

unsafe extern "C" fn child(runtime: *mut c_void, pc: usize, args: *const u64, _: *mut u64) -> i32 {
    // SAFETY: only the test entry below can call this hook. Its bank
    // pointers are borrowed only between callbacks.
    let state = unsafe { &mut *runtime.cast::<Invocation>() };
    if !args.is_null() {
        return JIT_STATUS_ENGINE_FAULT;
    }
    state.respond(pc)
}

unsafe extern "C" fn effect(runtime: *mut c_void, pc: usize) -> i32 {
    // SAFETY: make lends the invocation exclusively to each effect.
    unsafe { &mut *runtime.cast::<Invocation>() }.respond(pc)
}

impl Invocation {
    fn refresh(&mut self) {
        self.banks.roots = self.current.roots.as_mut_ptr();
        self.banks.scalars = self.current.scalars.as_mut_ptr();
    }

    fn respond(&mut self, pc: usize) -> i32 {
        let Some(&(expected, reply)) = self.replies.get(self.calls.len()) else {
            return JIT_STATUS_ENGINE_FAULT;
        };
        if pc != expected {
            return JIT_STATUS_ENGINE_FAULT;
        }
        self.calls.push(pc);
        if self.fail && self.calls.len() == 2 {
            return JIT_STATUS_ENGINE_FAULT;
        }
        // Keep old addresses allocated so an incorrect stale read or write
        // is observable without relying on allocator reuse.
        let mut next = self.current.clone();
        next.scalars.fill(UNTOUCHED);
        match reply {
            Reply::Root(dst, value) => {
                // The input roots are dead on these constructor and call edges.
                next.roots.fill(ptr::null_mut());
                next.roots[dst] = value;
            }
            Reply::Scalar(dst, value) => next.scalars[dst] = value,
        }
        self.retired.push(mem::replace(&mut self.current, next));
        self.refresh();
        JIT_STATUS_OK
    }
}

fn stripped(text: &'static str, cancel: &CancellationToken) -> VerifiedCompactProgram {
    let session = SourceSession::core(None, cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new("memory:///banks.kgr", text))
        .unwrap();
    let bytes = source::export(&checked, Default::default())
        .unwrap()
        .to_bytes(cancel)
        .unwrap();
    let (verified, text) = CompactArtifact::from_bytes(&bytes, cancel)
        .unwrap()
        .into_parts();
    assert!(text.is_none());
    verified
}

// Only an installed projection can select transient groups.
fn linked_groups(
    verified: VerifiedCompactProgram,
    cancel: &CancellationToken,
) -> (VerifiedCompactParts, Vec<Option<JitBody>>) {
    verified
        .prepare_for_link::<_, Cancelled>(false, true, &Default::default(), cancel, |linked| {
            Ok(project_image(linked, cancel).unwrap())
        })
        .unwrap()
}

#[test]
fn offline_buffer_reads_use_the_installed_layout_at_the_original_pc() {
    let cancel = CancellationToken::default();
    let verified = stripped(
        include_str!("../../../../crates/kagari/tests/fixtures/embedding/jit/buffer-variants.kgr"),
        &cancel,
    );
    let wire = verified
        .program()
        .functions
        .iter()
        .position(|f| f.identity.declaration.name() == Some("update"))
        .unwrap();
    let mut bodies = project_image(&verified, &cancel).unwrap();
    for (id, body) in bodies.iter_mut().enumerate() {
        if id != wire {
            *body = None;
        }
    }
    let module = emit_ir(&bodies, Unsupported::Reject, &cancel).unwrap();
    assert!(module.selected[wire]);
    // Reading a boxed header would misinterpret the backing array. Require
    // both callbacks even though a linked JIT can specialize both reads.
    let ops = verified.instructions(FunctionRef::new(wire)).unwrap();
    for opcodes in [
        &[Opcode::EnumTag, Opcode::TestEnumVariant][..],
        &[Opcode::GetEnumPayloadRef],
    ] {
        let pc = ops
            .iter()
            .find(|op| opcodes.contains(&op.opcode))
            .unwrap()
            .start_pc;
        assert!(module.ir.contains(&format!(
            "call i32 %callbackeffect{pc}(ptr %runtime, i64 {pc})"
        )));
    }
}

#[test]
#[ignore = "requires KAGARI_LLVM_BIN with LLVM 23.x and a local linker"]
fn rooted_calls_refresh_both_banks() {
    let cancel = CancellationToken::default();
    let verified = stripped(
        include_str!("../../../../crates/kagari/tests/fixtures/aot/math.kgr"),
        &cancel,
    );
    let wire = verified
        .program()
        .functions
        .iter()
        .position(|f| f.identity.declaration.name() == Some("adjust"))
        .unwrap();
    let ops = verified.instructions(FunctionRef::new(wire)).unwrap();
    let calls: Vec<_> = ops
        .iter()
        .filter_map(|op| match op.operands {
            Operands::CallDirect {
                ref_base,
                scalar_base,
                result: ResultSlot::Ref(dst),
                ..
            } => Some((
                op.start_pc,
                ref_base as usize,
                scalar_base as usize,
                dst as usize,
            )),
            _ => None,
        })
        .collect();
    let [first, second] = calls[..] else {
        panic!("expected two reference calls")
    };
    let ret = ops
        .iter()
        .find(|op| op.opcode == Opcode::ReturnRef)
        .unwrap();
    let Operands::A { a: result } = ret.operands else {
        panic!("reference result")
    };
    let bodies = project_image(&verified, &cancel).unwrap();
    let body = bodies[wire].as_ref().unwrap();
    let module = emit_ir(&bodies, Unsupported::Interpret, &cancel).unwrap();
    assert!(module.selected[wire]);
    let dir = tempfile::tempdir_in(concat!(env!("CARGO_MANIFEST_DIR"), "/../target")).unwrap();
    let (library, _, _) = windows::compile(dir.path(), &module, &cancel);
    // SAFETY: this symbol implements the verified Compact entry for adjust.
    let entry = unsafe {
        library
            .get::<JitEntryFn>(symbol(wire as u32).as_bytes())
            .unwrap()
    };
    let mut markers = [0u64; 3];
    let [input, middle, output] = markers
        .each_mut()
        .map(|word| ptr::from_mut(word).cast::<c_void>());
    for fail in [true, false] {
        let mut state = Invocation {
            banks: JitBanks::default(),
            current: Storage::new(body),
            retired: Vec::new(),
            replies: vec![
                (first.0, Reply::Root(first.3, middle)),
                (second.0, Reply::Root(second.3, output)),
            ],
            calls: Vec::new(),
            fail,
        };
        state.current.roots[0] = input;
        state.current.scalars[0] = (-2i32) as u64;
        state.refresh();
        let mut ctx = JitVmCtx::new(
            ptr::from_mut(&mut state).cast(),
            unexpected_effect,
            child,
            unexpected_effect,
            unexpected_remember,
        );
        let mut out = UNTOUCHED;
        // SAFETY: adjust only moves opaque roots and calls child. The
        // initialized slots and all replacement banks live through return.
        let status = unsafe { entry(&mut ctx, state.banks.scalars, &mut out) };
        assert_eq!(state.calls, [first.0, second.0]);
        assert_eq!(out, UNTOUCHED);
        let first_bank = &state.retired[0];
        assert_eq!(first_bank.roots[first.1], input);
        assert_eq!(first_bank.scalars[first.2], (-2i32) as u64);
        let second_bank = if fail {
            &state.current
        } else {
            &state.retired[1]
        };
        assert_eq!(second_bank.roots[second.1], middle);
        assert_eq!(second_bank.scalars[second.2], 1);
        if fail {
            assert_eq!(
                (status, ctx.return_pc),
                (JIT_STATUS_ENGINE_FAULT, usize::MAX)
            );
        } else {
            assert_eq!((status, ctx.return_pc), (JIT_STATUS_OK, ret.start_pc));
            assert_eq!(state.current.roots[result as usize], output);
        }
    }
}

// Exact little-endian compact tails. These never escape to the collector.
#[repr(C)]
struct Array<T, const N: usize> {
    header: u64,
    elements: [T; N],
}

impl<T, const N: usize> Array<T, N> {
    fn new(kind: ArrayKind, elements: [T; N]) -> Self {
        let header = (N as u64) << 32 | (kind as u64) << 16 | u64::from(heap::ARRAY) << 8;
        Self { header, elements }
    }
}

#[repr(C)]
struct Row {
    header: u64,
    samples: *mut Array<i16, 2>,
    count: i64,
}

#[repr(C)]
struct Rows {
    array: Array<*mut Row, 64>,
    cards: [u8; 8],
}

unsafe extern "C" fn remember_old(_: *mut c_void, parent: *mut u8) {
    // SAFETY: checked_heap_access supplies writable, live old parents.
    unsafe {
        if *parent & heap::LARGE != 0 {
            *parent |= heap::REMEMBERED;
        } else {
            *parent ^= heap::OLD;
        }
    }
}

#[test]
#[ignore = "requires KAGARI_LLVM_BIN with LLVM 23.x and a local linker"]
fn linked_wide_arrays_publish_repeat_inputs_and_access_odd_positions() {
    let cancel = CancellationToken::default();
    let verified = stripped(
        include_str!("../../../tests/fixtures/jit-readings.kgr"),
        &cancel,
    );
    let wire = effect_wire(&verified, "readings");
    let (parts, mut bodies) = linked_groups(verified, &cancel);
    for (index, body) in bodies.iter_mut().enumerate() {
        if index != wire {
            *body = None;
        }
    }
    let body = bodies[wire].as_ref().unwrap();
    let (ordinal, repeat) = parts.decoded[wire]
        .iter()
        .enumerate()
        .find(|(_, op)| op.opcode == Opcode::ArrayRepeatRef)
        .unwrap();
    let Operands::Abc { a, c, .. } = repeat.operands else {
        panic!("repeat lanes")
    };
    let Some(Action::ArrayGroup {
        home,
        layout: GroupLayout::Enum(_),
    }) = parts.groups[&FunctionRef::new(wire)].action(ordinal)
    else {
        panic!("expected a grouped repeat")
    };
    let module = emit_ir(&bodies, Unsupported::Reject, &cancel).unwrap();
    let dir = tempfile::tempdir_in(concat!(env!("CARGO_MANIFEST_DIR"), "/../target")).unwrap();
    let (library, _, _) = windows::compile(dir.path(), &module, &cancel);
    // SAFETY: the checked projection exports the verified bank ABI.
    let entry = unsafe {
        library
            .get::<JitEntryFn>(symbol(wire as u32).as_bytes())
            .unwrap()
    };
    let mut initial = [0; 9];
    initial[..8].copy_from_slice(&i64::MIN.to_le_bytes());
    initial[8] = 1;
    let mut data = Array::new(ArrayKind::Wide, [initial; 8]);
    let mut state = Invocation {
        banks: JitBanks::default(),
        current: Storage::new(body),
        retired: Vec::new(),
        replies: vec![(
            repeat.start_pc,
            Reply::Root(a as usize, ptr::from_mut(&mut data).cast()),
        )],
        calls: Vec::new(),
        fail: false,
    };
    state.current.scalars[0] = 8;
    state.refresh();
    let mut ctx = JitVmCtx::new(
        ptr::from_mut(&mut state).cast(),
        unexpected_effect,
        unexpected_call,
        effect,
        unexpected_remember,
    );
    let mut out = UNTOUCHED;
    // SAFETY: the replacement banks and initialized tail outlive this call.
    let status = unsafe { entry(&mut ctx, state.banks.scalars, &mut out) };
    assert_eq!((status, out), (JIT_STATUS_OK, 16));
    assert_eq!(state.calls, [repeat.start_pc]);
    let inputs = &state.retired[0].scalars;
    assert_eq!(inputs[c as usize], 8);
    assert_eq!(&inputs[home as usize..][..2], &[0, i64::MIN as u64]);
    for (index, bytes) in data.elements.iter().enumerate() {
        let (code, bits) = match index % 4 {
            1 => (2, 0),
            3 => (1, i64::MIN),
            _ => (1, index as i64),
        };
        assert_eq!(bytes[8], code);
        assert_eq!(bytes[..8], bits.to_le_bytes());
    }
}

#[test]
#[ignore = "requires KAGARI_LLVM_BIN with LLVM 23.x and a local linker"]
fn checked_heap_access() {
    let cancel = CancellationToken::default();
    let verified = stripped(
        include_str!("../../../tests/fixtures/llvm/access.kgr"),
        &cancel,
    );
    let bodies = project_image(&verified, &cancel).unwrap();
    let module = emit_ir(&bodies, Unsupported::Reject, &cancel).unwrap();
    let dir = tempfile::tempdir_in(concat!(env!("CARGO_MANIFEST_DIR"), "/../target")).unwrap();
    let (library, _, _) = windows::compile(dir.path(), &module, &cancel);
    let lookup = |name| {
        let wire = verified
            .program()
            .functions
            .iter()
            .position(|f| f.identity.declaration.name() == Some(name))
            .unwrap();
        let ops = verified.instructions(FunctionRef::new(wire)).unwrap();
        let body = bodies[wire].as_ref().unwrap();
        // SAFETY: the fixture exports each verified entry with the Compact ABI.
        let entry = unsafe {
            *library
                .get::<JitEntryFn>(symbol(wire as u32).as_bytes())
                .unwrap()
        };
        (body, ops, entry)
    };
    let (body, ops, entry) = lookup("update");
    let pc = |opcode| ops.iter().find(|op| op.opcode == opcode).unwrap().start_pc;
    for (alias, index) in [(false, 1u64), (true, 1), (false, 1 + (1 << 32))] {
        let mut a = Array::new(ArrayKind::I16, [8i16, 9]);
        let mut b = Array::new(ArrayKind::I16, [11i16, 12]);
        let header = (1u64 << 48) | (1u64 << 32) | u64::from(heap::STRUCT | heap::BARRIER);
        let mut old = Row {
            header,
            samples: &raw mut a,
            count: -7,
        };
        let mut other = Row {
            header,
            samples: &raw mut b,
            count: 20,
        };
        let replacement = if alias { &raw mut old } else { &raw mut other };
        let expected_samples = if alias { &raw mut a } else { &raw mut b };
        let mut rows = Rows {
            array: Array::new(ArrayKind::Ref, [&raw mut old; 64]),
            cards: [0; 8],
        };
        rows.array.header |= u64::from(heap::BARRIER | heap::LARGE);
        let mut storage = Storage::new(body);
        storage.roots[0] = ptr::from_mut(&mut rows).cast();
        storage.roots[1] = replacement.cast();
        storage.scalars[0] = index;
        storage.scalars[1] = (-300i16) as u64;
        // SAFETY: update uses only the initialized objects above.
        let (status, [out, ..], return_pc) =
            unsafe { storage.run_with_barrier(entry, remember_old) };
        assert_eq!(old.count, -6);
        assert_eq!(other.count, 20);
        assert_eq!(rows.array.elements[0], replacement);
        assert_eq!(rows.cards, [1, 0, 0, 0, 0, 0, 0, 0]);
        assert_ne!(rows.array.header as u8 & heap::REMEMBERED, 0);
        assert_eq!(old.header, header ^ u64::from(heap::OLD));
        assert_eq!(other.header, header);
        assert_eq!(old.samples, expected_samples);
        if index == 1 {
            let expected = if alias { -306i32 } else { -280 };
            assert_eq!(
                (status, out, return_pc),
                (JIT_STATUS_OK, expected as u64, pc(Opcode::ReturnScalar))
            );
        } else {
            assert_eq!(
                JitTrap::from_status(status),
                Some((JitTrap::ArrayIndexOutOfBounds, pc(Opcode::ArraySetScalar)))
            );
            assert_eq!((out, return_pc), (UNTOUCHED, usize::MAX));
        }
        assert_eq!(a.elements, [8, if alias { -300 } else { 9 }]);
        assert_eq!(
            b.elements,
            [11, if !alias && index == 1 { -300 } else { 12 }]
        );
    }
    let (body, ops, entry) = lookup("choose");
    let ret = ops
        .iter()
        .find(|op| op.opcode == Opcode::ReturnRef)
        .unwrap();
    let Operands::A { a: result } = ret.operands else {
        panic!("reference result")
    };
    let mut markers = [0u64; 2];
    let [first, other] = markers
        .each_mut()
        .map(|word| ptr::from_mut(word).cast::<c_void>());
    let mut rows = Array::new(ArrayKind::Ref, [first]);
    for (flag, expected) in [(true, first), (false, other)] {
        let mut storage = Storage::new(body);
        storage.roots[0] = ptr::from_mut(&mut rows).cast();
        storage.roots[1] = other;
        storage.scalars[0] = flag as u64;
        // SAFETY: choose only reads the array and moves opaque references.
        let reply = unsafe { storage.run_leaf(entry) };
        assert_eq!(reply, (JIT_STATUS_OK, [UNTOUCHED; 4], ret.start_pc));
        assert_eq!(storage.roots[result as usize], expected);
    }
}

unsafe extern "C" fn unexpected_call(_: *mut c_void, _: usize, _: *const u64, _: *mut u64) -> i32 {
    JIT_STATUS_ENGINE_FAULT
}

const EFFECTS: &str = include_str!("../../../tests/fixtures/llvm/effects.kgr");

fn effect_wire(verified: &VerifiedCompactProgram, name: &str) -> usize {
    verified
        .program()
        .functions
        .iter()
        .position(|f| f.identity.declaration.name() == Some(name))
        .unwrap()
}

fn effect_entry(ir: &str, wire: usize) -> &str {
    let (_, rest) = ir
        .split_once(&format!("define i32 @{}(", symbol(wire as u32)))
        .unwrap();
    rest.split_once("\n}").unwrap().0
}

#[test]
fn offline_scalar_enum_constructors_remain_selected() {
    let cancel = CancellationToken::default();
    let verified = stripped(EFFECTS, &cancel);
    let bodies = project_image(&verified, &cancel).unwrap();
    let module = emit_ir(&bodies, Unsupported::Interpret, &cancel).unwrap();
    for name in ["wrap", "code", "retain", "paint", "seal"] {
        let wire = effect_wire(&verified, name);
        let body = bodies[wire].as_ref().unwrap();
        let (pc, payload) = body
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .find_map(|op| match op {
                JitInstruction::Enum {
                    pc,
                    operation: EnumOp::Construct { payload, .. },
                    ..
                } => Some((*pc, *payload)),
                _ => None,
            })
            .unwrap();
        assert!(module.selected[wire], "{name}");
        let nested = matches!(name, "paint" | "seal");
        assert!(matches!(
            (nested, payload),
            (true, EnumPayload::Nested { .. }) | (false, EnumPayload::Scalar(_))
        ));
        // A framed constructor retires the outgoing root window. A leaf
        // with deferred roots (paint) consumes the SSA input directly.
        let framed = matches!(name, "retain" | "seal");
        assert_eq!(body.outgoing_refs != 0, nested || framed);
        let entry = effect_entry(&module.ir, wire);
        assert_eq!(
            entry.contains(&format!(
                "call i32 %callbackeffect{pc}(ptr %runtime, i64 {pc})"
            )),
            framed,
            "{name}"
        );
    }
    let wire = effect_wire(&verified, "extract");
    assert!(module.selected[wire]);
    assert!(
        bodies[wire]
            .as_ref()
            .unwrap()
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .any(|op| matches!(
                op,
                JitInstruction::Enum {
                    operation: EnumOp::Nested { .. },
                    ..
                }
            ))
    );
}

#[test]
fn offline_packed_array_uses_the_declared_stride_without_a_constructor() {
    let cancel = CancellationToken::default();
    let verified = stripped(EFFECTS, &cancel);
    let wire = effect_wire(&verified, "replace");
    let bodies = project_image(&verified, &cancel).unwrap();
    let module = emit_ir(&bodies, Unsupported::Reject, &cancel).unwrap();
    let entry = effect_entry(&module.ir, wire);
    // Both elements use integer memory even though the argument and result
    // are roots. There is no Mark constructor in this stripped program.
    let addresses: Vec<_> = entry
        .lines()
        .filter_map(|line| {
            line.trim()
                .split_once(" = getelementptr i32,")
                .map(|(id, _)| id)
        })
        .collect();
    assert_eq!(addresses.len(), 2);
    assert_ne!(addresses[0], addresses[1]);
    for (address, operation) in addresses.iter().zip(["store i32", "load i32"]) {
        assert!(
            entry.lines().any(|line| line.contains(operation)
                && line.contains(&format!("ptr {address}, !tbaa !14")))
        );
    }
    assert!(!entry.contains("%callbackeffect"));
}

#[test]
#[ignore = "requires KAGARI_LLVM_BIN with LLVM 23.x and a local linker"]
fn effects_renew_local_results_and_constructor_arguments() {
    let cancel = CancellationToken::default();
    let verified = stripped(EFFECTS, &cancel);
    let wire = effect_wire(&verified, "make");
    let ops = verified.instructions(FunctionRef::new(wire)).unwrap();
    let op = |opcode| ops.iter().find(|op| op.opcode == opcode).unwrap();
    let repeat = op(Opcode::ArrayRepeatScalar);
    let load = op(Opcode::LoadStaticScalar);
    let make = op(Opcode::MakeStruct);
    let ret = op(Opcode::ReturnRef);
    let (
        Operands::Abc {
            a: array,
            b: value,
            c: count,
        },
        Operands::Index { reg, .. },
        Operands::Construct {
            ref_base,
            scalar_base,
            dst,
            ..
        },
        Operands::A { a: result },
    ) = (repeat.operands, load.operands, make.operands, ret.operands)
    else {
        panic!("expected repeat, static read, construction and return")
    };
    let bodies = project_image(&verified, &cancel).unwrap();
    let body = bodies[wire].as_ref().unwrap();
    let module = emit_ir(&bodies, Unsupported::Reject, &cancel).unwrap();
    let dir = tempfile::tempdir_in(concat!(env!("CARGO_MANIFEST_DIR"), "/../target")).unwrap();
    let (library, _, _) = windows::compile(dir.path(), &module, &cancel);
    // SAFETY: this symbol implements the verified make entry.
    let entry = unsafe {
        library
            .get::<JitEntryFn>(symbol(wire as u32).as_bytes())
            .unwrap()
    };
    for fail in [false, true] {
        let mut data = Array::new(ArrayKind::I32, [-10i32; 3]);
        let values = ptr::from_mut(&mut data).cast();
        let mut marker = 0u64;
        let record = ptr::from_mut(&mut marker).cast();
        let mut state = Invocation {
            banks: JitBanks::default(),
            current: Storage::new(body),
            retired: Vec::new(),
            replies: vec![
                (repeat.start_pc, Reply::Root(array as usize, values)),
                (load.start_pc, Reply::Scalar(reg as usize, 7)),
                (make.start_pc, Reply::Root(dst as usize, record)),
            ],
            calls: Vec::new(),
            fail,
        };
        state.current.scalars[..3].copy_from_slice(&[(-11i32) as u64, 3, 1]);
        state.refresh();
        let mut ctx = JitVmCtx::new(
            ptr::from_mut(&mut state).cast(),
            unexpected_effect,
            unexpected_call,
            effect,
            unexpected_remember,
        );
        let mut out = UNTOUCHED;
        // SAFETY: the test keeps all banks and the populated array live.
        // The opaque record is only moved to the return slot.
        let status = unsafe { entry(&mut ctx, state.banks.scalars, &mut out) };
        assert_eq!(out, UNTOUCHED);
        let inputs = &state.retired[0].scalars;
        assert_eq!(
            (inputs[value as usize], inputs[count as usize]),
            ((-10i32) as u64, 3)
        );
        if fail {
            assert_eq!(state.calls, [repeat.start_pc, load.start_pc]);
            assert_eq!(
                (status, ctx.return_pc),
                (JIT_STATUS_ENGINE_FAULT, usize::MAX)
            );
        } else {
            assert_eq!(state.calls, [repeat.start_pc, load.start_pc, make.start_pc]);
            let window = &state.retired[2];
            assert_eq!(window.roots[ref_base as usize], values);
            assert_eq!(window.scalars[scalar_base as usize], (-3i32) as u64);
            assert_eq!((status, ctx.return_pc), (JIT_STATUS_OK, ret.start_pc));
            assert_eq!(state.current.roots[result as usize], record);
        }
    }
    for (name, input, tag) in [
        ("wrap", 0, 0),
        ("wrap", char::MAX as u64, 0),
        ("code", i32::MIN as u64, 1),
    ] {
        let id = effect_wire(&verified, name);
        let ops = verified.instructions(FunctionRef::new(id)).unwrap();
        let ret = ops
            .iter()
            .find(|op| op.opcode == Opcode::ReturnRef)
            .unwrap();
        let Operands::A { a: result } = ret.operands else {
            panic!("reference result")
        };
        let mut storage = Storage::new(bodies[id].as_ref().unwrap());
        storage.scalars[0] = input;
        // SAFETY: each verified constructor takes one scalar and returns
        // an immediate root without invoking a Runtime effect.
        let reply = unsafe {
            let entry = library
                .get::<JitEntryFn>(symbol(id as u32).as_bytes())
                .unwrap();
            storage.run_leaf(*entry)
        };
        assert_eq!(reply, (JIT_STATUS_OK, [UNTOUCHED; 4], ret.start_pc));
        let word = storage.roots[result as usize].addr();
        assert_ne!(word & heap::INLINE, 0);
        assert_ne!(word & heap::HAS_PAYLOAD, 0);
        assert_eq!((word >> heap::TAG_SHIFT) as u16, tag);
        assert_eq!((word as i64) >> heap::PAYLOAD_SHIFT, input as i64);
    }
    nested_arrays(&library, &verified, &bodies);
    nested_window(&library, &verified, &bodies);
}

fn nested_arrays(library: &Library, verified: &VerifiedCompactProgram, bodies: &[Option<JitBody>]) {
    let lookup = |name| {
        let wire = effect_wire(verified, name);
        let ops = verified.instructions(FunctionRef::new(wire)).unwrap();
        let body = bodies[wire].as_ref().unwrap();
        // SAFETY: each verified export has the Compact ABI and remains loaded.
        let entry = unsafe {
            *library
                .get::<JitEntryFn>(symbol(wire as u32).as_bytes())
                .unwrap()
        };
        (body, ops, entry)
    };
    let (extract_body, extract_ops, extract) = lookup("extract");
    let end = (2 << heap::TAG_SHIFT) | heap::INLINE;
    let project = |input: usize| {
        let mut storage = Storage::new(extract_body);
        storage.roots[0] = ptr::without_provenance_mut(input);
        storage.roots[1] = ptr::without_provenance_mut(end);
        // SAFETY: the verified arguments are a Layer and a fallback Mark.
        let (status, out, pc) = unsafe { storage.run_leaf(extract) };
        assert_eq!((status, out), (JIT_STATUS_OK, [UNTOUCHED; 4]));
        let ret = extract_ops.iter().find(|op| op.start_pc == pc).unwrap();
        assert_eq!(ret.opcode, Opcode::ReturnRef);
        let Operands::A { a: result } = ret.operands else {
            panic!("reference result")
        };
        storage.roots[result as usize].addr()
    };
    assert_eq!(project(heap::INLINE), end);
    // Mark::Rune and Layer::Painted both occupy the second ordinal.
    let present = |bits: usize| {
        (bits << heap::PAYLOAD_SHIFT) | (1 << heap::TAG_SHIFT) | heap::INLINE | heap::HAS_PAYLOAD
    };
    for name in ["replace", "paint"] {
        let (body, ops, entry) = lookup(name);
        let at = |opcode| ops.iter().find(|op| op.opcode == opcode).unwrap();
        let ret = at(Opcode::ReturnRef);
        let Operands::A { a: result } = ret.operands else {
            panic!("reference result")
        };
        // Direct Mark codes retain the Unicode gap. Nested ranks are dense
        // even for the empty variant after Rune.
        for (input, direct, rank, index) in [
            (heap::INLINE, 1, 0, 1),
            (present(0), 2, 1, 1),
            (present(0xd7ff), 0xd801, 0xd800, 1),
            (present(0xe000), 0xe002, 0xd801, 1),
            (present(0x10ffff), 0x110001, 0x10f800, 1),
            (end, 0x110002, 0x10f801, 1),
            (end, 0x110002, 0x10f801, (1u64 << 32) + 1),
        ] {
            let mut items = Array::new(ArrayKind::U32, [1u32, 7, 2]);
            let mut storage = Storage::new(body);
            storage.roots[0] = ptr::from_mut(&mut items).cast();
            storage.roots[1] = ptr::without_provenance_mut(input);
            storage.scalars[0] = index;
            // SAFETY: the initialized tail and canonical immediate stay live.
            let (status, out, pc) = unsafe { storage.run_leaf(entry) };
            let code = if name == "paint" {
                rank as u32 + 2
            } else {
                direct
            };
            assert_eq!(items.elements, [1, code, 2]);
            assert_eq!(out, [UNTOUCHED; 4]);
            if index == 1 {
                assert_eq!((status, pc), (JIT_STATUS_OK, ret.start_pc));
                let word = storage.roots[result as usize].addr();
                if name == "paint" {
                    assert_eq!(word, present(rank));
                    assert_eq!(project(word), input);
                } else {
                    assert_eq!(word, input);
                }
            } else {
                assert_eq!(pc, usize::MAX);
                assert_eq!(
                    JitTrap::from_status(status),
                    Some((
                        JitTrap::ArrayIndexOutOfBounds,
                        at(Opcode::ArrayGetRef).start_pc
                    ))
                );
            }
        }
    }
}

fn nested_window(library: &Library, verified: &VerifiedCompactProgram, bodies: &[Option<JitBody>]) {
    let wire = effect_wire(verified, "seal");
    let ops = verified.instructions(FunctionRef::new(wire)).unwrap();
    let constructor = |opcode| {
        let op = ops.iter().find(|op| op.opcode == opcode).unwrap();
        let Operands::Construct { ref_base, dst, .. } = op.operands else {
            panic!("root constructor")
        };
        (op.start_pc, ref_base as usize, dst as usize)
    };
    let (paint, first, layer) = constructor(Opcode::MakeEnum);
    let (seal, second, framed) = constructor(Opcode::MakeStruct);
    let ret = ops
        .iter()
        .find(|op| op.opcode == Opcode::ReturnRef)
        .unwrap();
    let Operands::A { a: result } = ret.operands else {
        panic!("reference result")
    };
    let input = ptr::without_provenance_mut(heap::INLINE);
    let nested =
        ptr::without_provenance_mut(heap::INLINE | heap::HAS_PAYLOAD | (1 << heap::TAG_SHIFT));
    let mut marker = 0u64;
    let output = ptr::from_mut(&mut marker).cast();
    let mut state = Invocation {
        banks: JitBanks::default(),
        current: Storage::new(bodies[wire].as_ref().unwrap()),
        retired: Vec::new(),
        replies: vec![
            (paint, Reply::Root(layer, nested)),
            (seal, Reply::Root(framed, output)),
        ],
        calls: Vec::new(),
        fail: false,
    };
    state.current.roots[0] = input;
    state.refresh();
    let mut ctx = JitVmCtx::new(
        ptr::from_mut(&mut state).cast(),
        unexpected_effect,
        unexpected_call,
        effect,
        unexpected_remember,
    );
    let mut out = [UNTOUCHED; 4];
    // SAFETY: the verified entry passes Mark::Empty and Layer::Painted(Empty)
    // through the two live windows. The opaque result is only moved.
    let status = unsafe {
        let entry = library
            .get::<JitEntryFn>(symbol(wire as u32).as_bytes())
            .unwrap();
        entry(&mut ctx, state.banks.scalars, out.as_mut_ptr())
    };
    assert_eq!(
        (status, out, ctx.return_pc),
        (JIT_STATUS_OK, [UNTOUCHED; 4], ret.start_pc)
    );
    assert_eq!(state.calls, [paint, seal]);
    assert_eq!(state.retired[0].roots[first], input);
    assert_eq!(state.retired[1].roots[second], nested);
    assert_eq!(state.current.roots[result as usize], output);
}

#[test]
#[ignore = "requires KAGARI_LLVM_BIN with LLVM 23.x and a local linker"]
fn linked_tuple_entries_publish_only_the_declared_reply_on_success() {
    let cancel = CancellationToken::default();
    let verified = stripped(
        include_str!("../../../tests/fixtures/jit-calls.kgr"),
        &cancel,
    );
    let [make, translate, snapshot, outcome, mixed, nested] = [
        "coordinates",
        "translate",
        "snapshot",
        "outcome",
        "mixed",
        "nested",
    ]
    .map(|name| {
        verified
            .program()
            .functions
            .iter()
            .position(|f| f.identity.declaration.name() == Some(name))
            .unwrap()
    });
    let (parts, mut bodies) = linked_groups(verified, &cancel);
    // Use the exact specialization called by nested, irrespective of
    // how many other instantiations of identity are linked.
    let packet = parts.decoded[nested]
        .iter()
        .find_map(|op| match op.operands {
            Operands::CallDirect { target, .. } => Some(target as usize),
            _ => None,
        })
        .unwrap();
    let selected = [make, translate, snapshot, outcome, packet, mixed, nested];
    for (id, body) in bodies.iter_mut().enumerate() {
        if !selected.contains(&id) {
            *body = None;
        }
    }
    let module = emit_ir(&bodies, Unsupported::Reject, &cancel).unwrap();
    // Include the consumers to check both payload projections in LLVM.
    assert!(selected.iter().all(|&id| module.selected[id]));
    let dir = tempfile::tempdir_in(concat!(env!("CARGO_MANIFEST_DIR"), "/../target")).unwrap();
    let (library, _, _) = windows::compile(dir.path(), &module, &cancel);
    let mut markers = [0u64; 2];
    let [player, stale] = markers
        .each_mut()
        .map(|word| ptr::from_mut(word).cast::<c_void>());
    let invoke = |id: usize, args: &[u64], input: Option<*mut c_void>| {
        let body = bodies[id].as_ref().unwrap();
        assert_eq!(body.param_count, args.len());
        assert_eq!(body.ref_count, usize::from(input.is_some()));
        let mut storage = Storage::new(body);
        storage.scalars[..args.len()].copy_from_slice(args);
        storage.roots.fill(stale);
        if let Some(root) = input {
            storage.roots[0] = root;
        }
        // SAFETY: these verified leaves only move opaque roots. Neither
        // consumer with calls or heap accesses is invoked here.
        let result = unsafe {
            let entry = library
                .get::<JitEntryFn>(symbol(id as u32).as_bytes())
                .unwrap();
            storage.run_leaf(*entry)
        };
        (result, storage.roots)
    };
    let negative = (-42i32) as u64;
    for (id, args, input, expected, returned) in [
        (make, &[41][..], None, [41, 42, 1, 3], None),
        (
            translate,
            &[41, 42, 1][..],
            None,
            [42, 41, 2, UNTOUCHED],
            None,
        ),
        (
            packet,
            &[0, 0, u64::MAX][..],
            None,
            [0, 0, u64::MAX, 3],
            None,
        ),
        (
            snapshot,
            &[negative][..],
            Some(player),
            [negative, 5, UNTOUCHED, UNTOUCHED],
            Some(player),
        ),
        (
            outcome,
            &[negative][..],
            Some(player),
            [0, negative, 6, UNTOUCHED],
            Some(ptr::null_mut()),
        ),
        (
            outcome,
            &[1][..],
            Some(player),
            [1, 0, 6, UNTOUCHED],
            Some(player),
        ),
    ] {
        let ((status, words, pc), roots) = invoke(id, args, input);
        assert_eq!((status, words), (JIT_STATUS_OK, expected));
        let op = parts.decoded[id]
            .iter()
            .find(|op| op.start_pc == pc)
            .unwrap();
        assert_eq!(op.opcode, Opcode::ReturnRef);
        if let Some(expected) = returned {
            let Operands::A { a } = op.operands else {
                panic!("reference result")
            };
            assert_eq!(roots[a as usize], expected);
        }
    }
    let ((status, words, pc), _) = invoke(make, &[i32::MAX as u64], None);
    let op = parts.decoded[make]
        .iter()
        .find(|op| op.opcode == Opcode::AddI32Imm)
        .unwrap();
    assert_eq!(
        JitTrap::from_status(status),
        Some((JitTrap::Overflow, op.start_pc))
    );
    assert_eq!((words, pc), ([UNTOUCHED; 4], usize::MAX));
}

struct FlowLeaf {
    pc: usize,
    base: usize,
    width: usize,
    entry: JitEntryFn,
    storage: Storage,
}

#[repr(C)]
struct Relay {
    banks: JitBanks,
    leaves: Vec<FlowLeaf>,
    calls: Vec<(usize, [u64; 2], [u64; 4])>,
}

unsafe extern "C" fn flow_call(
    runtime: *mut c_void,
    pc: usize,
    args: *const u64,
    out: *mut u64,
) -> i32 {
    // SAFETY: only the banked relay below uses this synchronous hook.
    let state = unsafe { &mut *runtime.cast::<Relay>() };
    let Some(leaf) = state.leaves.iter_mut().find(|leaf| leaf.pc == pc) else {
        return JIT_STATUS_ENGINE_FAULT;
    };
    if !args.is_null() {
        return JIT_STATUS_ENGINE_FAULT;
    }
    // SAFETY: every site was checked for exactly two staged input words,
    // a matching rootless leaf and its own disjoint pair or triple reply.
    let input = unsafe { state.banks.scalars.add(leaf.base).cast::<[u64; 2]>().read() };
    leaf.storage.scalars[..2].copy_from_slice(&input);
    let (status, words, _) = unsafe { leaf.storage.run_leaf(leaf.entry) };
    state.calls.push((pc, input, words));
    if status == JIT_STATUS_OK {
        // The public completion word belongs to the leaf entry alone.
        unsafe { ptr::copy_nonoverlapping(words.as_ptr(), out, leaf.width) };
    }
    status
}

#[test]
#[ignore = "requires KAGARI_LLVM_BIN with LLVM 23.x and a local linker"]
fn linked_control_flow_uses_the_original_try_and_residual_entries() {
    let cancel = CancellationToken::default();
    let verified = stripped(
        include_str!("../../../tests/fixtures/llvm/flow.kgr"),
        &cancel,
    );
    let (parts, bodies) = linked_groups(verified, &cancel);
    let functions = &parts.program.functions;
    let relay = functions
        .iter()
        .position(|f| f.identity.declaration.name() == Some("relay"))
        .unwrap();
    let caller = bodies[relay].as_ref().unwrap();
    assert!(caller.banked());
    assert_eq!((caller.ref_count, caller.param_count), (0, 2));
    let module = emit_ir(&bodies, Unsupported::Interpret, &cancel).unwrap();
    assert!(module.selected[relay]);
    let dir = tempfile::tempdir_in(concat!(env!("CARGO_MANIFEST_DIR"), "/../target")).unwrap();
    let (library, _, _) = windows::compile(dir.path(), &module, &cancel);
    // SAFETY: the verified wire index selects its own Compact entry and
    // the library stays live until all invocations have finished.
    let entry = |id: usize| {
        assert!(module.selected[id]);
        unsafe {
            *library
                .get::<JitEntryFn>(symbol(id as u32).as_bytes())
                .unwrap()
        }
    };
    let mut storage = Storage::new(caller);
    let mut leaves = Vec::new();
    let [identity, branch, residual] = ["identity", "branch", "from_residual"].map(|name| {
        let site = caller
            .blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .find_map(|op| match op {
                JitInstruction::Direct(site)
                    if functions[site.target].identity.declaration.name() == Some(name) =>
                {
                    Some(site)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing real call to {name}"));
        let body = bodies[site.target].as_ref().unwrap();
        assert_eq!((body.ref_count, body.param_count), (0, 2));
        assert_eq!((site.args.roots, site.args.scalars.count), (0, 2));
        let base = usize::from(site.args.scalars.base);
        assert!(base + 2 <= storage.scalars.len());
        let JitSlot::Group(ids, None) = site.result else {
            panic!("expected a scalar group")
        };
        leaves.push(FlowLeaf {
            pc: site.pc,
            base,
            width: ids.width(),
            entry: entry(site.target),
            storage: Storage::new(body),
        });
        site.pc
    });
    let mut state = Relay {
        banks: JitBanks::default(),
        leaves,
        calls: Vec::with_capacity(3),
    };
    let run = entry(relay);
    // Break skips the checked increment even for MAX. Continue reaches
    // it with the same high bit set. Observe both tags and full payloads.
    for (tag, value, expected) in [(0, u64::MAX, u64::MAX), (1, 1 << 63, (1 << 63) + 1)] {
        let input = [tag, value];
        storage.scalars[..2].copy_from_slice(&input);
        state.banks.roots = storage.roots.as_mut_ptr();
        state.banks.scalars = storage.scalars.as_mut_ptr();
        state.calls.clear();
        let mut ctx = JitVmCtx::new(
            ptr::from_mut(&mut state).cast(),
            unexpected_effect,
            flow_call,
            unexpected_effect,
            unexpected_remember,
        );
        let mut out = [UNTOUCHED; 4];
        // SAFETY: relay takes two scalar words, and all child entries and
        // both banks live through this invocation.
        let status = unsafe { run(&mut ctx, state.banks.scalars, out.as_mut_ptr()) };
        let mut calls = vec![
            (identity, input, [tag, value, 2, UNTOUCHED]),
            (branch, input, [tag, 0, value, 3]),
        ];
        if tag == 0 {
            calls.push((residual, [0, value], [0, value, 2, UNTOUCHED]));
        }
        assert_eq!(state.calls, calls);
        assert_eq!(
            (status, out),
            (JIT_STATUS_OK, [tag, expected, 2, UNTOUCHED])
        );
        assert!(
            parts.decoded[relay]
                .iter()
                .any(|op| op.opcode == Opcode::ReturnRef && op.start_pc == ctx.return_pc)
        );
    }
}

#[test]
#[ignore = "requires LLVM 23.x and lld-link"]
fn variant_miss_reads_the_renewed_scalar_bank_at_the_original_word() {
    let cancel = CancellationToken::default();
    let verified = stripped(
        include_str!("../../../../crates/kagari/tests/fixtures/aot/language.kgr"),
        &cancel,
    );
    let wire = effect_wire(&verified, "amount");
    let mut bodies = project_image(&verified, &cancel).unwrap();
    let body = bodies[wire].as_mut().unwrap();
    // Exercise the physical guard independently of source match exhaustiveness.
    // Replace only the receiver layout. An inline word must never be dereferenced.
    let (pc, dst) = body
        .blocks
        .iter_mut()
        .flat_map(|b| &mut b.instructions)
        .find_map(|op| {
            let JitInstruction::Field {
                pc,
                layout,
                transfer: Transfer::ReadScalar(dst),
                ..
            } = op
            else {
                return None;
            };
            layout.shape = FieldShape::Variant(1);
            Some((*pc, *dst))
        })
        .unwrap();
    let Home::Scalar(home) = body.ssa.homes[dst as usize] else {
        panic!()
    };
    let mut state = Invocation {
        banks: JitBanks::default(),
        current: Storage::new(body),
        retired: vec![],
        replies: vec![(pc, Reply::Scalar(home as usize, 72))],
        calls: vec![],
        fail: false,
    };
    state.current.roots[0] = ptr::without_provenance_mut(heap::INLINE);
    state.refresh();
    let dir = tempfile::tempdir_in(concat!(env!("CARGO_MANIFEST_DIR"), "/../target")).unwrap();
    let module = emit_ir(&bodies, Unsupported::Reject, &cancel).unwrap();
    let (library, _, _) = windows::compile(dir.path(), &module, &cancel);
    let mut ctx = JitVmCtx::new(
        ptr::from_mut(&mut state).cast(),
        unexpected_effect,
        unexpected_call,
        effect,
        unexpected_remember,
    );
    let mut output = UNTOUCHED;
    // SAFETY: this fixture has one root argument, no scalar input and one
    // scalar output. The callback retains both bank allocations.
    unsafe {
        let entry = *library
            .get::<JitEntryFn>(symbol(wire as u32).as_bytes())
            .unwrap();
        assert_eq!(
            entry(&mut ctx, state.banks.scalars, &mut output),
            JIT_STATUS_OK
        );
    }
    assert_eq!(state.calls, [pc]);
    assert_eq!(state.retired[0].scalars[home as usize], UNTOUCHED);
    assert_eq!(output, 72);
}
