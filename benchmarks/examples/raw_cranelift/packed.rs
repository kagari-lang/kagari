//! Two passes over optional flags in a Buffer or array, including a
//! nested optional value. The immediate never escapes either
//! access, so generate and consume the physical byte without a root round trip.
//! Storage is reserved once outside timing. Each call includes writing the
//! header and initializing the active bytes, but no allocator, GC or OOM path.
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

const CAPACITY: i32 = 10_000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Storage {
    Vacant,
    Initialized,
    Nested,
}

impl Storage {
    pub(super) fn case(self) -> (&'static str, i32, i32) {
        let name = match self {
            Self::Vacant => "packed",
            Self::Initialized => "fixed",
            Self::Nested => return ("niche", CAPACITY, CAPACITY * 2),
        };
        (name, CAPACITY, CAPACITY)
    }
}

#[repr(C)]
pub(super) struct Buffer {
    header: u64,
    bytes: [u8; CAPACITY as usize],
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

pub(super) fn define<const LATCH: bool>(module: &mut impl Module, storage: Storage) -> FuncId {
    // Compact fault PCs from the corresponding stripped fixtures.
    let (decrement, read, sum) = match storage {
        Storage::Vacant => (41, 46, 59),
        Storage::Initialized => (37, 40, 52),
        Storage::Nested => (50, 53, 100),
    };
    define_control(
        module,
        storage.case().0,
        [I32, I64],
        [I32],
        [],
        |b, args, []| {
            let [n, buffer] = *args else { unreachable!() };
            // The caller initializes an exact n-slot owner on each invocation.
            // Use the same captured count as the installed allocating call.
            let mem = MemFlagsData::trusted();
            let capacity = b.ins().uextend(I64, n);
            let data = b.ins().iadd_imm_s(buffer, i64::from(heap::HEADER));
            let zero = b.ins().iconst(I32, 0);
            let one = b.ins().iconst(I32, 1);
            let none = b
                .ins()
                .iconst(I32, if storage == Storage::Nested { 4 } else { 3 });
            counted::<LATCH, _>(b, n, [], |b, i, []| {
                let code = if storage == Storage::Nested {
                    // Some(Some(false)), Some(Some(true)), Some(None), None.
                    let state = b.ins().band_imm_u(i, 3);
                    b.ins().iadd(state, one)
                } else {
                    let odd = b.ins().band_imm_u(i, 1);
                    let second = b.ins().band_imm_u(i, 2);
                    let bit = b.ins().ushr_imm_u(second, 1);
                    let some = b.ins().iadd(bit, one);
                    b.ins().select(odd, none, some)
                };
                let byte = b.ins().ireduce(I8, code);
                // The forward loop proves 0 <= i < n. Keep the independent
                // reverse-loop bounds, decrement and sum guards.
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
            fault(b, failed, JitTrap::Overflow, decrement);
            let address = checked_address(b, data, capacity, index, read);
            let raw = b.ins().load(I8, mem, address, 0);
            if storage == Storage::Vacant {
                let vacant = b.ins().icmp_imm_u(IntCC::Equal, raw, 0);
                fault(b, vacant, JitTrap::Trap, read);
            }
            let code = b.ins().uextend(I32, raw);
            let absent = b.ins().icmp(IntCC::Equal, code, none);
            // Some(false) and Some(true) score 1 and 3 respectively.
            let twice = b.ins().ishl_imm_u(code, 1);
            let score = b.ins().isub(twice, one);
            let present = if storage == Storage::Nested {
                let inner_absent = b.ins().icmp_imm_u(IntCC::Equal, code, 3);
                let four = b.ins().iconst(I32, 4);
                b.ins().select(inner_absent, four, score)
            } else {
                score
            };
            let points = b.ins().select(absent, zero, present);
            let (total, failed) = b.ins().sadd_overflow(count, points);
            fault(b, failed, JitTrap::Overflow, sum);
            advance(b, index, total);
            b.switch_to_block(done);
            b.ins().return_(&[result]);
        },
    )
}

fn header(n: i32) -> u64 {
    ((n as u64) << 32) | ((ArrayKind::U8 as u64) << 16) | (u64::from(heap::ARRAY) << 8)
}

pub(super) fn run(
    storage: Storage,
    check: bool,
    entry: unsafe extern "C" fn(i32, *mut Buffer) -> i32,
) {
    let mut buffer = Buffer {
        header: 0,
        bytes: [0; CAPACITY as usize],
    };
    let initial = match storage {
        Storage::Vacant => 0,
        Storage::Initialized => 3, // None
        Storage::Nested => 4,
    };
    measure(storage.case(), check, |n| {
        buffer.header = header(n);
        buffer.bytes[..n as usize].fill(initial);
        // SAFETY: the initialized prefix covers the full advertised capacity.
        unsafe { entry(n, &raw mut buffer) }
    });
    assert_eq!(buffer.header, header(CAPACITY));
    let expected = if storage == Storage::Nested {
        [1, 2, 3, 4]
    } else {
        [1, 3, 2, 3]
    };
    for chunk in buffer.bytes.as_chunks::<4>().0 {
        assert_eq!(chunk, &expected);
    }
}
