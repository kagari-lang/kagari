//! Two passes over `Buffer<Option<bool>>`. The immediate never escapes either
//! access, so generate and consume the physical byte without a root round trip.
//! Storage is reserved once outside timing. Each call includes writing the
//! header and zeroing the active bytes, but no allocator, GC or OOM path.
use super::{
    define_control,
    kernels::{counted, on_failure},
    measure,
};
use cranelift_codegen::ir::{
    InstBuilder, MemFlagsData, Value,
    condcodes::IntCC,
    types::{I8, I32, I64},
};
use cranelift_frontend::FunctionBuilder;
use cranelift_module::{FuncId, Module};
use kagari_exec::{
    heap::{self, ArrayKind},
    jit::JitTrap,
};
use std::mem::offset_of;

pub(super) const CASE: (&str, i32, i32) = ("packed", 10_000, 10_000);

// Compact PCs of flags. The forward increment is safe under i < n.
const DECREMENT: usize = 41;
const READ: usize = 46;
const SUM: usize = 59;

#[repr(C)]
pub(super) struct Buffer {
    header: u64,
    bytes: [u8; CASE.1 as usize],
}

const _: () = assert!(offset_of!(Buffer, bytes) == heap::HEADER as usize);

fn fault(b: &mut FunctionBuilder, failed: Value, trap: JitTrap, pc: usize) {
    on_failure(b, failed, |b| {
        let status = b.ins().iconst(I32, i64::from(trap.status(pc).unwrap()));
        b.ins().return_(&[status]);
    });
}

fn checked_address(
    b: &mut FunctionBuilder,
    data: Value,
    capacity: Value,
    index: Value,
    pc: usize,
) -> Value {
    let position = b.ins().sextend(I64, index);
    let outside = b
        .ins()
        .icmp(IntCC::UnsignedGreaterThanOrEqual, position, capacity);
    fault(b, outside, JitTrap::ArrayIndexOutOfBounds, pc);
    b.ins().iadd(data, position)
}

pub(super) fn define<const LATCH: bool>(module: &mut impl Module) -> FuncId {
    define_control(module, CASE.0, [I32, I64], [I32], [], |b, args, []| {
        let [n, buffer] = *args else { unreachable!() };
        // The caller initializes an exact n-slot owner on each invocation.
        // Use the same captured count as the installed allocating call.
        let mem = MemFlagsData::trusted();
        let capacity = b.ins().uextend(I64, n);
        let data = b.ins().iadd_imm_s(buffer, i64::from(heap::HEADER));
        let zero = b.ins().iconst(I32, 0);
        let one = b.ins().iconst(I32, 1);
        let none = b.ins().iconst(I32, 3);
        counted::<LATCH, _>(b, n, [], |b, i, []| {
            let odd = b.ins().band_imm_u(i, 1);
            let second = b.ins().band_imm_u(i, 2);
            let bit = b.ins().ushr_imm_u(second, 1);
            let some = b.ins().iadd(bit, one);
            let code = b.ins().select(odd, none, some);
            let byte = b.ins().ireduce(I8, code);
            // The forward loop proves 0 <= i < n. Keep the independent
            // reverse-loop bounds, vacancy, decrement and sum guards.
            let ordinal = b.ins().sextend(I64, i);
            let address = b.ins().iadd(data, ordinal);
            b.ins().store(mem, byte, address, 0);
            []
        });

        let head = b.create_block();
        let scan = (!LATCH).then(|| b.create_block());
        let done = b.create_block();
        let i = b.append_block_param(head, I32);
        let count = b.append_block_param(head, I32);
        let result = b.append_block_param(done, I32);
        let advance = |b: &mut FunctionBuilder, left: Value, total: Value| {
            let next = [left.into(), total.into()];
            if LATCH {
                let more = b.ins().icmp(IntCC::SignedGreaterThan, left, zero);
                b.ins().brif(more, head, &next, done, &[total.into()]);
            } else {
                b.ins().jump(head, &next);
            }
        };
        // The successful first loop leaves i = n for every admitted size.
        advance(b, n, zero);
        b.switch_to_block(head);
        if let Some(scan) = scan {
            let more = b.ins().icmp(IntCC::SignedGreaterThan, i, zero);
            b.ins().brif(more, scan, &[], done, &[count.into()]);
            b.switch_to_block(scan);
        }
        let (index, failed) = b.ins().ssub_overflow(i, one);
        fault(b, failed, JitTrap::Overflow, DECREMENT);
        let address = checked_address(b, data, capacity, index, READ);
        let raw = b.ins().load(I8, mem, address, 0);
        let vacant = b.ins().icmp_imm_u(IntCC::Equal, raw, 0);
        fault(b, vacant, JitTrap::Trap, READ);
        let code = b.ins().uextend(I32, raw);
        let absent = b.ins().icmp(IntCC::Equal, code, none);
        // Some(false) and Some(true) score 1 and 3 respectively.
        let twice = b.ins().ishl_imm_u(code, 1);
        let score = b.ins().isub(twice, one);
        let points = b.ins().select(absent, zero, score);
        let (total, failed) = b.ins().sadd_overflow(count, points);
        fault(b, failed, JitTrap::Overflow, SUM);
        advance(b, index, total);
        b.switch_to_block(done);
        b.ins().return_(&[result]);
    })
}

fn header(n: i32) -> u64 {
    ((n as u64) << 32) | ((ArrayKind::U8 as u64) << 16) | (u64::from(heap::ARRAY) << 8)
}

pub(super) fn run(check: bool, entry: unsafe extern "C" fn(i32, *mut Buffer) -> i32) {
    let mut buffer = Buffer {
        header: 0,
        bytes: [0; CASE.1 as usize],
    };
    measure(CASE, check, |n| {
        buffer.header = header(n);
        buffer.bytes[..n as usize].fill(0);
        // SAFETY: the initialized prefix covers the full advertised capacity.
        unsafe { entry(n, &raw mut buffer) }
    });
    assert_eq!(buffer.header, header(CASE.1));
    for chunk in buffer.bytes.as_chunks::<4>().0 {
        assert_eq!(chunk, &[1, 3, 2, 3]);
    }
}
