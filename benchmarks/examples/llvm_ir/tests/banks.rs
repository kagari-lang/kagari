//! Exercise the checked bank protocol with replacement storage at every handoff.
use super::{UNTOUCHED, unexpected_effect, windows};
use kagari::engine::source::{self, SourceSession};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::CompactArtifact,
    native::jit::{CallPolicy, project_image},
    word::{Opcode, Operands, ResultSlot},
};
use kagari_codegen_llvm::{Unsupported, emit_ir};
use kagari_exec::{
    abi::native_call::{JIT_STATUS_ENGINE_FAULT, JIT_STATUS_OK},
    ids::FunctionRef,
    jit::{JitBanks, JitEntryFn, JitVmCtx},
    native_bundle::symbol,
};
use kagari_source::source::SourceFile;
use std::{ffi::c_void, mem, ptr};

#[derive(Clone)]
struct Storage {
    roots: Vec<*mut c_void>,
    scalars: Vec<u64>,
}

#[repr(C)]
struct Invocation {
    banks: JitBanks,
    current: Storage,
    retired: Vec<Storage>,
    replies: Vec<(usize, usize, *mut c_void)>,
    calls: Vec<usize>,
    fail: bool,
}

impl Invocation {
    fn refresh(&mut self) {
        self.banks.roots = self.current.roots.as_mut_ptr();
        self.banks.scalars = self.current.scalars.as_mut_ptr();
    }
}

unsafe extern "C" fn child(runtime: *mut c_void, pc: usize, args: *const u64, _: *mut u64) -> i32 {
    // SAFETY: only the test entry below can call this hook. Its bank
    // pointers are borrowed only between callbacks.
    let state = unsafe { &mut *runtime.cast::<Invocation>() };
    let Some(&(expected, dst, value)) = state.replies.get(state.calls.len()) else {
        return JIT_STATUS_ENGINE_FAULT;
    };
    if pc != expected || !args.is_null() {
        return JIT_STATUS_ENGINE_FAULT;
    }
    state.calls.push(pc);
    if state.fail && state.calls.len() == 2 {
        return JIT_STATUS_ENGINE_FAULT;
    }
    // Keep old addresses allocated so an incorrect stale read or write
    // is observable without relying on allocator reuse.
    let mut next = state.current.clone();
    // Both calls consume the last use of their input.
    next.roots.fill(ptr::null_mut());
    next.roots[dst] = value;
    next.scalars.fill(UNTOUCHED);
    state.retired.push(mem::replace(&mut state.current, next));
    state.refresh();
    JIT_STATUS_OK
}

#[test]
#[ignore = "requires KAGARI_LLVM_BIN with LLVM 22.1.8 and a local linker"]
fn rooted_calls_refresh_both_banks() {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new(
            "memory:///math.kgr",
            include_str!("../../../../crates/kagari/tests/fixtures/aot/math.kgr"),
        ))
        .unwrap();
    let bytes = source::export(&checked, Default::default())
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    let (verified, text) = CompactArtifact::from_bytes(&bytes, &cancel)
        .unwrap()
        .into_parts();
    assert!(text.is_none());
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
    let bodies = project_image(&verified, CallPolicy::Canonical, &cancel).unwrap();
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
            current: Storage {
                roots: vec![ptr::null_mut(); body.refs.len() + body.outgoing_refs],
                scalars: vec![UNTOUCHED; body.slots.len() + body.outgoing_scalars],
            },
            retired: Vec::new(),
            replies: vec![(first.0, first.3, middle), (second.0, second.3, output)],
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
