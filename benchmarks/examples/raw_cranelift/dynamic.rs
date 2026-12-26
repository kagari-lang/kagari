//! Same forwarded walk as the two-way choice. The selected closure
//! instead comes from a pinned, independently admitted leaf directory.
use super::{
    Cell, INCREMENT, choice, define_control,
    kernels::{overflow, private_i32, private_overflow, private_result_i32, private_return},
    measure,
};
use cranelift_codegen::ir::{
    FuncRef, InstBuilder, MemFlagsData, Value,
    condcodes::IntCC,
    types::{I16, I32, I64},
};
use cranelift_frontend::FunctionBuilder;
use cranelift_jit::JITModule;
use cranelift_module::{FuncId, Module};
use kagari_exec::{
    abi::native_call::JIT_STATUS_INVALID_RUNTIME,
    heap,
    jit::{JitCapacity, JitLeafBinding, JitLeafFn, JitVmCtx, directory::PAGE_SIZE},
};
use std::{
    collections::HashMap,
    ffi::c_void,
    mem::{self, offset_of},
    ptr,
};

pub(super) const CASE: (&str, i32, i32) = ("dynamic", INCREMENT.1, INCREMENT.2);
const CAPTURED: &str = "captured_plus";
const SIGNATURE: u32 = 1;

fn dispatch(
    b: &mut FunctionBuilder,
    [leaf, fallback]: [FuncRef; 2],
    ctx: Value,
    credit: Value,
    owner: Value,
    i: Value,
) -> Value {
    let miss = b.create_block();
    b.set_cold_block(miss);
    let require = |b: &mut FunctionBuilder, test| {
        let hit = b.create_block();
        b.ins().brif(test, hit, &[], miss, &[]);
        b.switch_to_block(hit);
    };
    let mem = MemFlagsData::trusted();
    let pinned = mem.with_readonly(true);
    let directory = b
        .ins()
        .load(I64, pinned, ctx, offset_of!(JitVmCtx, closures) as i32);
    require(b, directory);
    let machine = b.ins().band_imm_s(credit, JitCapacity::MACHINE as i64);
    require(b, machine);
    let ordinal = b.ins().load(I16, mem, owner, heap::TAG as i32);
    let tag = b.ins().uextend(I64, ordinal);
    let count = b
        .ins()
        .load(I64, pinned, ctx, offset_of!(JitVmCtx, closure_count) as i32);
    let valid = b.ins().icmp(IntCC::UnsignedLessThan, tag, count);
    require(b, valid);
    let index = b
        .ins()
        .ushr_imm_u(tag, i64::from(PAGE_SIZE.trailing_zeros()));
    let displacement = b.ins().imul_imm_u(index, size_of::<usize>() as i64);
    let address = b.ins().iadd(directory, displacement);
    let page = b.ins().load(I64, pinned, address, 0);
    let within = b.ins().band_imm_u(tag, (PAGE_SIZE - 1) as i64);
    let offset = b
        .ins()
        .imul_imm_u(within, size_of::<JitLeafBinding>() as i64);
    let binding = b.ins().iadd(page, offset);
    let signature = b.ins().load(
        I32,
        pinned,
        binding,
        offset_of!(JitLeafBinding, signature) as i32,
    );
    let matches = b
        .ins()
        .icmp_imm_u(IntCC::Equal, signature, i64::from(SIGNATURE));
    require(b, matches);
    let function = b.ins().load(
        I64,
        pinned,
        binding,
        offset_of!(JitLeafBinding, function) as i32,
    );
    require(b, function);
    let refs = b.ins().iadd_imm_s(owner, i64::from(heap::HEADER));
    let count = b.ins().load(I16, mem, owner, heap::AUX as i32);
    let count = b.ins().uextend(I64, count);
    let bytes = b.ins().imul_imm_u(count, size_of::<usize>() as i64);
    let scalars = b.ins().iadd(refs, bytes);
    let sig = b.func.dfg.ext_funcs[leaf].signature;
    let call = b
        .ins()
        .call_indirect(sig, function, &[ctx, refs, scalars, i]);
    let value = private_result_i32(b, call);
    let done = b.create_block();
    let term = b.append_block_param(done, I32);
    b.ins().jump(done, &[value.into()]);
    b.switch_to_block(miss);
    // As in choice, model the host's other checked callback, without
    // implementing a Runtime transfer or a collector in this control.
    let other = private_i32(b, fallback, &[ctx, i]);
    b.ins().jump(done, &[other.into()]);
    b.switch_to_block(done);
    term
}

pub(super) fn define<const LATCH: bool>(
    module: &mut impl Module,
    ids: &mut HashMap<&'static str, FuncId>,
) {
    let add = define_control(
        module,
        CAPTURED,
        [I64, I64, I64, I32],
        [I64; 2],
        [],
        |b, args, []| {
            let bits = b.ins().load(I64, MemFlagsData::trusted(), args[2], 0);
            let x = b.ins().ireduce(I32, bits);
            let (value, failed) = b.ins().sadd_overflow(args[3], x);
            private_overflow(b, failed, 1);
            private_return(b, value, 2);
        },
    );
    ids.insert(CAPTURED, add);
    let miss = choice::noise(module);
    let walk = define_control(
        module,
        "walk",
        [I64, I64, I64, I64, I32],
        [I64; 2],
        [add, miss],
        |b, args, targets| {
            choice::walk::<LATCH>(b, args, |b, owner, i| {
                dispatch(b, targets, args[0], args[1], owner, i)
            })
        },
    );
    let relay = choice::relay(module, walk);
    let entry = define_control(
        module,
        CASE.0,
        [I32, I32, I64, I64],
        [I32],
        [relay],
        |b, args, [relay]| {
            let credit = b.ins().load(
                I64,
                MemFlagsData::trusted(),
                args[3],
                offset_of!(JitVmCtx, capacity) as i32,
            );
            let one = b.ins().iconst(I64, 1);
            let result = private_i32(b, relay, &[args[3], credit, args[2], one, args[0], args[1]]);
            b.ins().return_(&[result]);
        },
    );
    ids.insert(CASE.0, entry);
}

unsafe extern "C" fn unexpected_remember(_: *mut c_void, _: *mut u8) {
    unreachable!("this fixture has no mutable old objects")
}

unsafe extern "C" fn unused_effect(_: *mut c_void, _: usize) -> i32 {
    JIT_STATUS_INVALID_RUNTIME
}

unsafe extern "C" fn unused_call(_: *mut c_void, _: usize, _: *const u64, _: *mut u64) -> i32 {
    JIT_STATUS_INVALID_RUNTIME
}

pub(super) fn run(module: &JITModule, ids: &HashMap<&'static str, FuncId>, check: bool) {
    // SAFETY: the host entry has the declared C signature. The erased
    // leaf is only called by the CLIF site with its own declared signature.
    let entry: unsafe extern "C" fn(i32, i32, *const *mut Cell, *const JitVmCtx) -> i32 =
        unsafe { mem::transmute(module.get_finalized_function(ids[CASE.0])) };
    let add: JitLeafFn = unsafe { mem::transmute(module.get_finalized_function(ids[CAPTURED])) };
    let mut slots = [JitLeafBinding::default(); 2 * PAGE_SIZE];
    for tag in [9, 90] {
        slots[tag] = JitLeafBinding {
            function: Some(add),
            body: 1,
            signature: SIGNATURE,
        };
    }
    slots[10] = JitLeafBinding {
        signature: SIGNATURE + 1,
        ..slots[9]
    };
    slots[11].signature = SIGNATURE;
    // The admitted tag range fits entirely in the root's direct prefix.
    let pages = [slots.as_ptr().cast(), slots[PAGE_SIZE..].as_ptr().cast()];
    let mut ctx = JitVmCtx::new(
        ptr::null_mut(),
        unused_effect,
        unused_call,
        unused_effect,
        unexpected_remember,
    );
    ctx.closures = pages.as_ptr();
    ctx.capacity = JitCapacity::available(0, 1, [0, 0]);
    ctx.closure_count = 91;
    let invoke = |ctx: &JitVmCtx, n, x, tag: u16| {
        let mut owner = Cell {
            header: (1 << 48) | (u64::from(tag) << (8 * heap::TAG)),
            tail: 0,
        };
        let root = &raw mut owner;
        // SAFETY: the host pins the two initialized pages, their code,
        // the selected closure and its root for the entire call.
        unsafe { entry(n, x, &raw const root, ctx) }
    };
    assert_eq!(invoke(&ctx, 4, -2, 90), -2);
    assert_eq!(invoke(&ctx, 4, 17, 10), 2);
    assert_eq!(invoke(&ctx, 4, 17, 11), 2);
    ctx.closure_count = 90;
    assert_eq!(invoke(&ctx, 4, 17, 90), 2);
    ctx.closures = ptr::null();
    assert_eq!(invoke(&ctx, 4, 17, 9), 2);
    ctx.closures = pages.as_ptr();
    ctx.capacity = JitCapacity::available(1, 0, [1, 1]);
    assert_eq!(invoke(&ctx, 4, 17, 9), 2);
    ctx.capacity = JitCapacity::available(0, 1, [0, 0]);
    ctx.closure_count = 10;
    assert_eq!(invoke(&ctx, 2, i32::MAX, 9), overflow(1));
    assert_eq!(invoke(&ctx, 65_536, 1, 9), overflow(7));
    measure(CASE, check, |n| invoke(&ctx, n, 1, 9));
}
