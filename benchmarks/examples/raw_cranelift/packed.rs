//! Two passes over optional flags or full-width integers in a Buffer or array.
//! Each accessed value is local, so use its storage representation directly.
//! Storage is reserved once outside timing. Each call includes writing the
//! header and initializing the active bytes, but no allocator, GC or OOM path.
use super::{
    Object, define_control,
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
use std::{fmt::Debug, mem::offset_of};

const CAPACITY: i32 = 10_000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Storage {
    Vacant,
    Initialized,
    Nested,
    WideArray,
    WideBuffer,
    Receipts,
}

impl Storage {
    pub(super) fn case(self) -> (&'static str, i32, i32) {
        let name = match self {
            Self::Vacant => "packed",
            Self::Initialized => "fixed",
            Self::Nested => return ("niche", CAPACITY, CAPACITY * 2),
            Self::WideArray => return ("wide_array", CAPACITY, 25_000_000),
            Self::Receipts => return ("receipts", CAPACITY, 25_000_000),
            Self::WideBuffer => return ("wide_buffer", CAPACITY, 49_995_000),
        };
        (name, CAPACITY, CAPACITY)
    }
}

type Buffer<T> = Object<[T; CAPACITY as usize]>;
type Entry = unsafe extern "C" fn(i32, *mut u8) -> i32;

fn fault(b: &mut FunctionBuilder, failed: Value, trap: JitTrap, pc: usize) {
    on_failure(b, failed, |b| {
        let status = b.ins().iconst(I32, i64::from(trap.status(pc).unwrap()));
        b.ins().return_(&[status]);
    });
}

fn wide_address(b: &mut FunctionBuilder, data: Value, position: Value) -> Value {
    let offset = b.ins().imul_imm_u(position, ArrayKind::Wide.width() as i64);
    b.ins().iadd(data, offset)
}

fn write_wide(b: &mut FunctionBuilder, data: Value, i: Value, absent: Option<Value>) {
    let position = b.ins().sextend(I64, i);
    let address = wide_address(b, data, position);
    let (payload, code) = match absent {
        Some(none) => (b.ins().iconst(I64, 0), none),
        None => (position, b.ins().iconst(I8, 1)),
    };
    store_wide(b, address, payload, code);
}

fn store_wide(b: &mut FunctionBuilder, address: Value, payload: Value, code: Value) {
    b.ins()
        .store(MemFlagsData::new().with_notrap(), payload, address, 0);
    b.ins().store(MemFlagsData::trusted(), code, address, 8);
}

fn update_readings(b: &mut FunctionBuilder, data: Value, i: Value, none: Value) {
    let even = b.create_block();
    let odd = b.create_block();
    let clear = b.create_block();
    let next = b.create_block();
    let low = b.ins().band_imm_u(i, 1);
    b.ins().brif(low, odd, &[], even, &[]);
    b.switch_to_block(odd);
    // At 3 mod 4 the original Some(i64::MIN) must survive untouched.
    let second = b.ins().band_imm_u(i, 2);
    b.ins().brif(second, next, &[], clear, &[]);
    for (block, absent) in [(even, None), (clear, Some(none))] {
        b.switch_to_block(block);
        write_wide(b, data, i, absent);
        b.ins().jump(next, &[]);
    }
    b.switch_to_block(next);
}

fn wide_points(b: &mut FunctionBuilder, data: Value, position: Value, storage: Storage) -> Value {
    // Both lanes are initialized, even for None. Only the tag is aligned.
    let address = wide_address(b, data, position);
    let payload = b
        .ins()
        .load(I64, MemFlagsData::new().with_notrap(), address, 0);
    let code = b.ins().load(I8, MemFlagsData::trusted(), address, 8);
    if matches!(storage, Storage::WideBuffer | Storage::Receipts) {
        let vacant = b.ins().icmp_imm_u(IntCC::Equal, code, 0);
        fault(
            b,
            vacant,
            JitTrap::Trap,
            if storage == Storage::Receipts { 46 } else { 37 },
        );
    }
    let present = b.ins().icmp_imm_u(IntCC::Equal, code, 1);
    let narrowed = b.ins().ireduce(I32, payload);
    let zero = b.ins().iconst(I32, 0);
    if storage == Storage::Receipts {
        // Unsigned MAX - x is the complement for every x. Reconstruct
        // the sequence before comparing the full 64-bit result.
        let sequence = b.ins().bnot(payload);
        let mismatch = b.ins().icmp(IntCC::NotEqual, sequence, position);
        let failed = b.ins().bmask(I32, mismatch);
        return b.ins().select(present, narrowed, failed);
    }
    let score = if storage == Storage::WideArray {
        let sentinel = b.ins().icmp_imm_s(IntCC::Equal, payload, i64::MIN);
        let two = b.ins().iconst(I32, 2);
        b.ins().select(sentinel, two, narrowed)
    } else {
        narrowed
    };
    b.ins().select(present, score, zero)
}

pub(super) fn define<const LATCH: bool>(module: &mut impl Module, storage: Storage) -> FuncId {
    // Compact fault PCs from the corresponding stripped fixtures.
    let sum = match storage {
        Storage::Vacant => 59,
        Storage::Initialized => 52,
        Storage::Nested => 72,
        Storage::WideArray => 62,
        Storage::WideBuffer => 48,
        Storage::Receipts => 67,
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
            let data = b.ins().iadd_imm_s(buffer, i64::from(heap::HEADER));
            let zero = b.ins().iconst(I32, 0);
            let one = b.ins().iconst(I32, 1);
            let none = match storage {
                Storage::WideArray | Storage::WideBuffer | Storage::Receipts => {
                    b.ins().iconst(I8, 2)
                }
                Storage::Nested => b.ins().iconst(I32, 4),
                Storage::Vacant | Storage::Initialized => b.ins().iconst(I32, 3),
            };
            counted::<LATCH, _>(b, n, [], |b, i, []| {
                // An admitted count is in 0..=CAPACITY. Thus i < n proves
                // both the store index and the following i32 increment.
                if storage == Storage::WideArray {
                    update_readings(b, data, i, none);
                    return [];
                }
                if storage == Storage::Receipts {
                    let position = b.ins().sextend(I64, i);
                    let address = wide_address(b, data, position);
                    let odd = b.ins().band_imm_u(i, 1);
                    let code = b.ins().iconst(I8, 1);
                    let code = b.ins().select(odd, code, none);
                    let distance = b.ins().bnot(position);
                    let payload = b.ins().select(odd, position, distance);
                    store_wide(b, address, payload, code);
                    return [];
                }
                if storage == Storage::WideBuffer {
                    write_wide(b, data, i, None);
                    return [];
                }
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
                // The forward loop proves 0 <= i < n.
                let ordinal = b.ins().sextend(I64, i);
                let address = b.ins().iadd(data, ordinal);
                b.ins().store(MemFlagsData::trusted(), byte, address, 0);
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
            // The reverse loop enters with 0 < i <= n and decrements
            // before reading. Retain vacancy and checked addition.
            let index = b.ins().isub(i, one);
            let position = b.ins().sextend(I64, index);
            let points = if matches!(
                storage,
                Storage::WideArray | Storage::WideBuffer | Storage::Receipts
            ) {
                wide_points(b, data, position, storage)
            } else {
                let address = b.ins().iadd(data, position);
                let raw = b.ins().load(I8, MemFlagsData::trusted(), address, 0);
                if storage == Storage::Vacant {
                    let vacant = b.ins().icmp_imm_u(IntCC::Equal, raw, 0);
                    fault(b, vacant, JitTrap::Trap, 46);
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
                b.ins().select(absent, zero, present)
            };
            let (total, failed) = b.ins().sadd_overflow(count, points);
            fault(b, failed, JitTrap::Overflow, sum);
            advance(b, index, total);
            b.switch_to_block(done);
            b.ins().return_(&[result]);
        },
    )
}

fn exercise<T: Copy + Default + Debug + PartialEq>(
    storage: Storage,
    check: bool,
    entry: Entry,
    kind: ArrayKind,
    initialize: impl Fn(&mut [T]),
    expected: impl Fn(usize) -> T,
) {
    assert_eq!(kind.width(), size_of::<T>());
    assert_eq!(offset_of!(Buffer<T>, tail), heap::HEADER as usize);
    let header =
        |n: i32| ((n as u64) << 32) | ((kind as u64) << 16) | (u64::from(heap::ARRAY) << 8);
    let mut buffer = Buffer {
        header: 0,
        tail: [T::default(); CAPACITY as usize],
    };
    measure(storage.case(), check, |n| {
        buffer.header = header(n);
        initialize(&mut buffer.tail[..n as usize]);
        // SAFETY: the initialized prefix covers the full advertised capacity.
        unsafe { entry(n, (&raw mut buffer).cast()) }
    });
    assert_eq!(buffer.header, header(CAPACITY));
    for (i, &actual) in buffer.tail.iter().enumerate() {
        assert_eq!(actual, expected(i), "slot {i}");
    }
}

fn wide_element(payload: i64, code: u8) -> [u8; 9] {
    let mut bytes = [0; 9];
    bytes[..8].copy_from_slice(&payload.to_ne_bytes());
    bytes[8] = code;
    bytes
}

pub(super) fn run(storage: Storage, check: bool, entry: Entry) {
    let initial = match storage {
        Storage::WideBuffer | Storage::Receipts => {
            // Match the heap's byte clear. Filling one nine-byte element at
            // a time would charge a second store loop to the control.
            return exercise(
                storage,
                check,
                entry,
                ArrayKind::Wide,
                |tail: &mut [[u8; 9]]| tail.as_flattened_mut().fill(0),
                |i| {
                    if storage == Storage::Receipts && i % 2 == 0 {
                        wide_element(!(i as i64), 2)
                    } else {
                        wide_element(i as i64, 1)
                    }
                },
            );
        }
        Storage::WideArray => {
            let sentinel = wide_element(i64::MIN, 1);
            return exercise(
                storage,
                check,
                entry,
                ArrayKind::Wide,
                |tail| tail.fill(sentinel),
                |i| match i % 4 {
                    1 => wide_element(0, 2),
                    3 => sentinel,
                    _ => wide_element(i as i64, 1),
                },
            );
        }
        Storage::Vacant => 0_u8,
        Storage::Initialized => 3, // None
        Storage::Nested => 4,
    };
    let expected = if storage == Storage::Nested {
        [1, 2, 3, 4]
    } else {
        [1, 3, 2, 3]
    };
    exercise(
        storage,
        check,
        entry,
        ArrayKind::U8,
        |tail| tail.fill(initial),
        |i| expected[i % 4],
    );
}
