use super::{compile, function_ref, instructions, opcode_pc, release_lowering};
use kagari::{
    JitMode, Runtime,
    engine::{
        core_engine,
        source::{SourceSession, prepare},
        with_jit,
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::CompactArtifact, native::jit, verify::VerifiedCompactProgram, word::Opcode,
};
use kagari_codegen::compact::guards::Guards;
#[cfg(all(feature = "aot-build", target_pointer_width = "64"))]
use kagari_codegen_llvm::{Unsupported, emit_ir};
use kagari_exec::{jit::JitInstruction, numeric_exec::payload::operation::ScalarOperation};
use kagari_runtime::{
    compact::{ArrayRoot, ExecutionError, Parameters, Program, ValueType},
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;
use kagari_types::{
    arithmetic::{IntegerBinaryOp, OverflowPolicy},
    scalar::IntegerType,
};

use std::fmt::{Debug, Write};

const INTEGERS: &str = include_str!("../fixtures/embedding/jit/scalar-integers.kgr");
const FLOATS: &str = include_str!("../fixtures/embedding/jit/scalar-floats.kgr");
const CFG: &str = include_str!("../fixtures/embedding/jit/scalar-cfg.kgr");

const OVERFLOW: &str = "integer overflow";
const DIVISION_BY_ZERO: &str = "integer division by zero";
const REMAINDER_BY_ZERO: &str = "integer remainder by zero";
const SHIFT_OUT_OF_RANGE: &str = "integer shift out of range";

struct Backends {
    native: (Program, Runtime),
    interpreter: (Program, Runtime),
    cancel: CancellationToken,
}

impl Backends {
    fn link(product: VerifiedCompactProgram, cancel: CancellationToken) -> Self {
        let reference = VerifiedCompactProgram::new(product.program().clone(), &cancel).unwrap();
        let engine = core_engine(&cancel).unwrap();
        let interpreter = engine.link(reference, &cancel).unwrap();
        let native = with_jit(engine, JitMode::Eager)
            .unwrap()
            .link(product, &cancel)
            .unwrap();
        let actor = native.runtime(Default::default());
        let reference_actor = interpreter.runtime(Default::default());
        Self {
            native: (native, actor),
            interpreter: (interpreter, reference_actor),
            cancel,
        }
    }

    fn call<A, R>(&mut self, name: &str, args: A) -> [Result<R, ExecutionError>; 2]
    where
        A: Copy + for<'a> Parameters<Inputs<'a> = A>,
        R: ValueType,
    {
        let (native, actor) = &mut self.native;
        let (reference, interpreter) = &mut self.interpreter;
        let native_func = native.bind::<A, R>(name).unwrap();
        let reference_func = reference.bind::<A, R>(name).unwrap();
        let entries = actor.jit_entries();
        let actual = actor.call_with_cancel(native_func, args, &self.cancel);
        assert_eq!(
            actor.jit_entries(),
            entries + 1,
            "{name} did not enter JIT (error: {:?})",
            actual.as_ref().err()
        );
        let expected = interpreter.call_with_cancel(reference_func, args, &self.cancel);
        assert_eq!(interpreter.jit_entries(), 0, "{name}");
        [actual, expected]
    }

    fn returns<A, R>(&mut self, name: &str, args: A, expected: R)
    where
        A: Copy + for<'a> Parameters<Inputs<'a> = A>,
        R: ValueType + Copy + Debug + PartialEq,
    {
        let actual = self.call::<A, R>(name, args).map(Result::unwrap);
        assert_eq!(actual, [expected; 2], "{name}");
    }

    fn shifts(&mut self) {
        for (count, expected) in [(0i16, -128i8), (7, -1), (8, -128), (9, -64), (256, -128)] {
            self.returns("signed_shift", (i8::MIN, count), expected);
        }
        self.traps::<_, i8>("signed_shift", (i8::MIN, -1i16), SHIFT_OUT_OF_RANGE);
        self.returns("unsigned_shift", (1u64 << 63, 63u64), 1u64);
        self.returns("unsigned_shift", (1u64 << 63, 1u64 << 32), 1u64 << 63);
        self.returns("unsigned_shift", (1u64 << 63, u64::MAX), 1u64);
        self.returns("shift_update", ((1i64 << 32) + 9,), 2u8);
        self.traps::<_, u8>("shift_update", (i64::MIN,), SHIFT_OUT_OF_RANGE);
    }

    fn traps<A, R>(&mut self, name: &str, args: A, message: &str) -> usize
    where
        A: Copy + for<'a> Parameters<Inputs<'a> = A>,
        R: ValueType + Debug,
    {
        let [native, interpreter] = self.call::<A, R>(name, args).map(|result| {
            let error = result.expect_err(name);
            assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap, "{name}");
            assert_eq!(error.to_string(), message, "{name}");
            error
        });
        let native = native.location().expect("native trap has a word PC");
        let interpreter = interpreter
            .location()
            .expect("interpreted trap has a word PC");
        assert_eq!(interpreter.function().declaration.name(), Some(name));
        assert_eq!(native.function(), interpreter.function(), "{name}");
        assert_eq!(native.word_pc(), interpreter.word_pc(), "{name}");
        native.word_pc()
    }
}

pub(super) fn stripped(
    product: VerifiedCompactProgram,
    cancel: &CancellationToken,
) -> VerifiedCompactProgram {
    let bytes = CompactArtifact::from_verified(product, cancel)
        .unwrap()
        .to_bytes(cancel)
        .unwrap();
    CompactArtifact::from_bytes(&bytes, cancel)
        .unwrap()
        .into_parts()
        .0
}

#[test]
fn source_free_checked_add_follows_the_guarded_value() {
    let cancel = CancellationToken::default();
    let source = include_str!("../fixtures/embedding/jit/checked-ranges.kgr");
    let product = stripped(
        compile("memory:///checked-ranges.kgr", source, &cancel),
        &cancel,
    );
    let image = jit::project_image(&product, &cancel).unwrap();
    let names = ["bare", "cold", "nested", "changed", "remember"];
    #[cfg(all(feature = "aot-build", target_pointer_width = "64"))]
    {
        let checked = names.map(|name| {
            let body = jit::project(&product, function_ref(&product, name), &cancel).unwrap();
            let module = emit_ir(&[Some(body)], Unsupported::Reject, &cancel).unwrap();
            assert_eq!(module.selected, [true]);
            module.ir.contains("@llvm.uadd.with.overflow.i64")
        });
        assert_eq!(checked, [false, false, false, true, false]);
    }
    let additions = names.map(|name| {
        let body = image[function_ref(&product, name).index()]
            .as_ref()
            .unwrap();
        let mut adds = body
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .filter_map(|op| match op {
                JitInstruction::Numeric {
                    pc,
                    op:
                        ScalarOperation::Integer {
                            domain: IntegerType::U64,
                            op: IntegerBinaryOp::Add,
                        },
                    ..
                } => Some(*pc),
                _ => None,
            });
        let pc = adds.next().expect("one checked u64 addition");
        assert_eq!(adds.next(), None, "{name}");
        (pc, Guards::derive(body, &cancel).unwrap().fits(pc))
    });
    let mut backends = Backends::link(product, cancel);
    backends.returns("bare", (3u64,), 4u64);
    backends.returns("bare", (u64::MAX,), 0u64);
    // Passing i to a separate join does not consume the proof for i + 1.
    backends.returns("remember", (19i32, true), 18u64);
    backends.returns("remember", (19i32, false), 0u64);
    for ((program, actor), jit) in [
        (&mut backends.native, true),
        (&mut backends.interpreter, false),
    ] {
        let make = program.bind::<(u64,), ArrayRoot<u64>>("make").unwrap();
        let cold = program.bind::<(u64, ArrayRoot<u64>), u64>("cold").unwrap();
        let nested = program
            .bind::<(u64, ArrayRoot<u64>, bool), u64>("nested")
            .unwrap();
        let changed = program
            .bind::<(u64, ArrayRoot<u64>, bool), u64>("changed")
            .unwrap();
        let items = actor.call(make, (u64::MAX,)).unwrap();
        let before = actor.jit_entries();
        assert_eq!(actor.call(cold, (3, &items)).unwrap(), 4);
        assert_eq!(actor.call(nested, (3, &items, true)).unwrap(), 4);
        assert_eq!(actor.call(nested, (3, &items, false)).unwrap(), 0);
        assert_eq!(actor.call(nested, (4, &items, true)).unwrap(), u64::MAX);
        // The other incoming value can overflow. The earlier store is committed.
        let error = actor.call(changed, (3, &items, false)).unwrap_err();
        assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
        assert_eq!(error.to_string(), OVERFLOW);
        assert_eq!(error.location().unwrap().word_pc(), additions[3].0);
        assert_eq!(actor.call(cold, (4, &items)).unwrap(), 3);
        assert_eq!(actor.jit_entries() - before, if jit { 6 } else { 0 });
    }
    assert_eq!(
        additions.map(|(_, fits)| fits),
        [true, true, true, false, true]
    );
}

#[test]
fn source_free_wrapping_keeps_exact_width_and_independent_scalar_traps() {
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let mut lowering = release_lowering(&cancel);
    lowering.overflow = OverflowPolicy::Wrapping;
    let load = |source| {
        let checked = session
            .compile_source(SourceFile::new("memory:///wrap.kgr", source))
            .unwrap();
        stripped(prepare(&checked, &lowering).unwrap(), &cancel)
    };
    let product = load(INTEGERS);
    // The offline producer has no source settings and uses canonical calls.
    let offline = jit::project(&product, function_ref(&product, "mul_wide"), &cancel).unwrap();
    assert_eq!(offline.overflow, OverflowPolicy::Wrapping);
    let mut backends = Backends::link(product, cancel.clone());
    backends.returns("add_byte", (u8::MAX, 1u8), 0u8);
    backends.returns("negate_byte", (i8::MIN,), i8::MIN);
    backends.returns("sub_word", (i16::MIN, 1i16), i16::MAX);
    backends.returns("sub_unsigned_word", (0u16, 1u16), u16::MAX);
    backends.returns("mul_word", (i16::MIN, -1i16), i16::MIN);
    backends.returns("mul_wide", (1u64 << 63, 2u64), 0u64);
    backends.returns("shared_factor", (1u64 << 63,), 0u64);
    // A wrapping sum can become negative before signed remainder.
    backends.returns("signed_chain", (i64::MAX, false), (i64::MIN + 2) % 97);
    for (rem, reason) in [(false, DIVISION_BY_ZERO), (true, REMAINDER_BY_ZERO)] {
        let pc = backends.traps::<_, i64>("signed_div_rem", (i64::MIN, 0i64, rem), reason);
        assert_eq!(
            backends.traps::<_, i64>("signed_div_rem", (i64::MIN, -1i64, rem), OVERFLOW),
            pc
        );
    }
    backends.shifts();

    let mixed = load(include_str!("../fixtures/embedding/jit/mixed-calls.kgr"));
    let remainder = opcode_pc(&mixed, "checked", Opcode::NumericBinary);
    let mut calls = Backends::link(mixed, cancel.clone());
    for (program, actor) in [&mut calls.interpreter, &mut calls.native] {
        let tree = program.bind::<(i32,), i32>("amplify").unwrap();
        assert_eq!(
            actor.call_with_cancel(tree, (5,), &cancel).unwrap(),
            1_600_000_000i32.wrapping_mul(2)
        );
        let outer = program.bind::<(i32, i32), i32>("outer").unwrap();
        actor.call_with_cancel(outer, (5, 7), &cancel).unwrap();
        let before = actor.jit_entries();
        // The discarded multiply can disappear. The live sum wraps inside
        // the substitution. A later zero divisor still faults in the leaf.
        assert_eq!(
            actor
                .call_with_cancel(outer, (i32::MAX, 7), &cancel)
                .unwrap(),
            i32::MAX.wrapping_add(7) % 7
        );
        if before > 0 {
            assert_eq!(actor.jit_entries(), before + 1);
        }
        let error = actor
            .call_with_cancel(outer, (i32::MAX, 0), &cancel)
            .unwrap_err();
        assert_eq!(error.to_string(), REMAINDER_BY_ZERO);
        let at = error.location().unwrap();
        assert_eq!(at.function().declaration.name(), Some("checked"));
        assert_eq!(at.word_pc(), remainder);
    }
    assert!(calls.native.1.jit_entries() > 0);
    assert_eq!(calls.interpreter.1.jit_entries(), 0);

    let product = load(CFG);
    opcode_pc(&product, "until_equal", Opcode::ForLoopNeI32);
    opcode_pc(&product, "counted_wide", Opcode::ForLoopI64);
    let mut backends = Backends::link(product, cancel);
    backends.returns("until_equal", (i32::MAX - 1, i32::MIN + 2), 2i32);
    backends.returns("counted_wide", (i64::MAX, i64::MIN + 7), 5i64);
}

#[test]
fn scalar_integer_ops_preserve_width_signedness_and_trap_sites() {
    let cancel = CancellationToken::default();
    let product = compile("memory:///jit-integers.kgr", INTEGERS, &cancel);
    let shared = instructions(&product, "shared_factor");
    let immediate_pcs: Vec<_> = shared
        .iter()
        .filter(|op| op.opcode == Opcode::NumericBinaryImm)
        .map(|op| op.start_pc)
        .collect();
    assert_eq!(immediate_pcs.len(), 3);
    assert!(
        !shared
            .iter()
            .any(|op| matches!(op.opcode, Opcode::LoadConst | Opcode::LoadConstWide))
    );
    let mut backends = Backends::link(product, cancel);

    backends.returns("add_byte", (127u8, 1u8), 128u8);
    backends.returns("offset_sum", (-1i64, i64::MAX), i64::MAX - 1);
    backends.returns("offset_sum", (i64::MIN, 0i64), i64::MIN);
    assert_ne!(
        backends.traps::<_, i64>("offset_sum", (0i64, -1i64), OVERFLOW),
        backends.traps::<_, i64>("offset_sum", (-1i64, -1i64), OVERFLOW)
    );
    backends.returns("ordered_sub", (i32::MIN, 0), i32::MIN);
    backends.returns("ordered_sub", (7i32, 7i32), 0i32);
    backends.returns("ordered_sub", (i32::MAX, 0), i32::MAX / 2);
    assert_ne!(
        backends.traps::<_, i32>("ordered_sub", (i32::MIN, 1), OVERFLOW),
        backends.traps::<_, i32>("ordered_sub", (i32::MAX, -1), OVERFLOW)
    );
    backends.traps::<_, u8>("add_byte", (u8::MAX, 1u8), OVERFLOW);
    backends.returns("negate_byte", (-127i8,), 127i8);
    backends.traps::<_, i8>("negate_byte", (i8::MIN,), OVERFLOW);
    backends.returns("sub_word", (i16::MIN, -1i16), i16::MIN + 1);
    backends.traps::<_, i16>("sub_word", (i16::MIN, 1i16), OVERFLOW);
    backends.returns("sub_unsigned_word", (u16::MAX, 1u16), u16::MAX - 1);
    backends.traps::<_, u16>("sub_unsigned_word", (0u16, 1u16), OVERFLOW);
    backends.returns("mul_word", (-16_384i16, 2i16), i16::MIN);
    backends.traps::<_, i16>("mul_word", (i16::MIN, -1i16), OVERFLOW);
    backends.returns("mul_wide", (1u64 << 62, 2u64), 1u64 << 63);
    backends.traps::<_, u64>("mul_wide", (1u64 << 63, 2u64), OVERFLOW);

    backends.returns("shared_factor", ((1u64 << 63) - 1,), (1u64 << 62) - 1);
    assert_eq!(
        backends.traps::<_, u64>("shared_factor", (1u64 << 63,), OVERFLOW),
        immediate_pcs[0]
    );

    // Either operation can cross the sign bit. Compare the exact
    // first failing PC with the interpreter on both sides of zero.
    for (negative, expected) in [(false, i64::MAX % 97), (true, i64::MIN)] {
        backends.returns("signed_chain", (i64::MAX - 3, negative), expected);
        let [first, second] = [i64::MAX, i64::MAX - 1]
            .map(|input| backends.traps::<_, i64>("signed_chain", (input, negative), OVERFLOW));
        assert_ne!(first, second);
    }

    let [div_pc, rem_pc] = [
        (false, -3i64, DIVISION_BY_ZERO),
        (true, -1i64, REMAINDER_BY_ZERO),
    ]
    .map(|(remainder, expected, zero)| {
        let name = "signed_div_rem";
        backends.returns(name, (-7i64, 2i64, remainder), expected);
        let pc = backends.traps::<_, i64>(name, (i64::MIN, 0i64, remainder), zero);
        assert_eq!(
            backends.traps::<_, i64>(name, (i64::MIN, -1i64, remainder), OVERFLOW),
            pc,
            "zero and overflow must identify the same operation"
        );
        pc
    });
    assert_ne!(div_pc, rem_pc);

    for (remainder, expected, zero) in [
        (false, 0x7fff_ffff_ffff_ffffu64, DIVISION_BY_ZERO),
        (true, 1u64, REMAINDER_BY_ZERO),
    ] {
        let name = "unsigned_div_rem";
        backends.returns(name, (u64::MAX, 2u64, remainder), expected);
        backends.traps::<_, u64>(name, (u64::MAX, 0u64, remainder), zero);
    }

    let last_word = u32::MAX / 7 * 7;
    let last_wide = u64::MAX / 11 * 11;
    for (offset, count) in [
        (last_word, last_wide),
        (last_word, last_wide + 1),
        (last_word + 1, u64::MAX),
        (0, 1),
    ] {
        backends.returns(
            "divisibility",
            (offset, count),
            offset.is_multiple_of(7) && !count.is_multiple_of(11),
        );
    }
    backends.returns("unsigned_less", (0x8000_0000u32, 1u32), false);
    backends.returns(
        "bitwise_mix",
        (0x8000_00ffu32, 0x0f0fu32, 4u8),
        0xffff_0000u32,
    );
    backends.shifts();

    backends.returns("narrow", (0x8000_0000_0000_00ffu64,), -1i8);
    backends.returns("widen_signed", (-2i16,), u64::MAX - 1);
    backends.returns("bool_to_byte", (true,), 1u8);

    // Preserve the actual hash bits across all three integer carriers,
    // including unsigned u32 in the I64 slot and sign extension of i32.
    let [native, reference] = backends
        .call::<_, i64>("hash_widths", (i32::MIN, u32::MAX, u64::MAX, true))
        .map(Result::unwrap);
    assert_eq!(native, reference);
}

#[test]
fn scalar_float_ops_preserve_ieee_values_and_conversion_boundaries() {
    const TWO63: f64 = (1u64 << 63) as f64;
    const TWO64: f64 = TWO63 * 2.0;

    let cancel = CancellationToken::default();
    let product = compile("memory:///jit-floats.kgr", FLOATS, &cancel);
    let mut backends = Backends::link(product, cancel);

    backends.returns("arithmetic_f32", (2.5f32, 4.0f32, -1.0f32), -1.625f32);
    backends.returns(
        "arithmetic_f32",
        (0.0f32, 0.0f32, 1.0f32),
        f32::NEG_INFINITY,
    );
    assert_eq!(
        backends
            .call::<_, f32>("remainder_f32", (-4.0f32, 2.0f32))
            .map(|result| result.unwrap().to_bits()),
        [(-0.0f32).to_bits(); 2]
    );
    for (input, offset, expected) in [
        (0.0, -0.0, -0.0),
        (-0.0, -0.0, 0.0),
        (f64::from_bits(1), 0.0, -f64::from_bits(1)),
        (f64::INFINITY, 1.0, f64::NEG_INFINITY),
    ] {
        assert_eq!(
            backends
                .call::<_, f64>("reflect", (input, offset))
                .map(|r| r.unwrap().to_bits()),
            [expected.to_bits(); 2]
        );
    }
    for input in [f64::INFINITY, f64::from_bits(0x7ff0_0000_0000_0001)] {
        assert!(
            backends
                .call::<_, f64>("reflect", (input, f64::INFINITY))
                .into_iter()
                .all(|r| r.unwrap().is_nan())
        );
    }
    backends.returns("remainder_f64", (-f64::MAX, 3.0f64), -2.0f64);
    backends.returns("unordered", (f64::NAN, 1.0f64), true);
    backends.returns("unordered", (-1.0f64, 1.0f64), false);
    backends.returns("unordered", (1.0f64, -1.0f64), false);
    backends.returns("equal", (-0.0f64, 0.0f64), true);
    backends.returns("equal", (f64::NAN, f64::NAN), false);

    for (value, expected) in [
        (TWO63 - 1024.0, i64::MAX - 1023),
        (TWO63, i64::MAX),
        (-TWO63, i64::MIN),
        (f64::NEG_INFINITY, i64::MIN),
        (-42.75, -42),
        (f64::NAN, 0),
    ] {
        backends.returns("f64_to_i64", (value,), expected);
    }
    for (value, expected) in [
        (TWO64 - 2048.0, u64::MAX - 2047),
        (TWO64, u64::MAX),
        (-1.0, 0),
        (-0.0, 0),
        (f64::NAN, 0),
    ] {
        backends.returns("f64_to_u64", (value,), expected);
    }
    for (value, expected) in [(42.75f32, 42u8), (256.0, 255), (f32::NAN, 0)] {
        backends.returns("f32_to_u8", (value,), expected);
    }
    assert_eq!(
        backends
            .call::<_, f32>("f64_to_f32", (-0.0f64,))
            .map(|result| result.unwrap().to_bits()),
        [(-0.0f32).to_bits(); 2]
    );
    assert_eq!(
        backends
            .call::<_, f64>("f32_to_f64", (-0.0f32,))
            .map(|result| result.unwrap().to_bits()),
        [(-0.0f64).to_bits(); 2]
    );
    backends.returns("f64_to_f32", (16_777_217.0f64,), 16_777_216.0f32);
    backends.returns("i64_to_f64", (i64::MIN,), -TWO63);
    // Just above the halfway point between adjacent f32s; an intermediate f64
    // would round this to the midpoint and then round down to the even f32.
    let above_halfway = (1u64 << 63) + (1u64 << 39) + 1;
    let next_f32 = f32::from_bits((TWO63 as f32).to_bits() + 1);
    backends.returns("u64_to_f32", (above_halfway,), next_f32);
}

#[test]
fn dense_signed_columns_share_a_join_across_real_and_expanded_calls() {
    // More keys than the entire expansion budget. Alternate byte and
    // full-width data after one odd-sized column. Keep the selector live.
    let columns = [
        ("small_code", [7, 211, 255]),
        ("wide_code", [301, -78901, 70000]),
    ];
    let mut source = String::new();
    for (name, values) in columns {
        writeln!(source, "pub fn {name}(k: i32) -> i32 {{ val v = match k {{").unwrap();
        for (i, v) in values.into_iter().enumerate() {
            let keys = (0..87)
                .rev()
                .map(|n| (n * 3 + i as i32 - 130).to_string())
                .collect::<Vec<_>>()
                .join(" | ");
            writeln!(source, "{keys} => {v},").unwrap();
        }
        source.push_str("_ => 123456789, }; v + k }\n");
    }
    source.push_str("pub fn decode_both(k: i32) -> i32 { small_code(k) ^ wide_code(k) }\n");
    // A second caller reuses the same first inline scope, then expands
    // the same lookup again with a different selector.
    source
        .push_str("pub fn decode_pair(a: i32, b: i32) -> i32 { small_code(a) - small_code(b) }\n");
    let cancel = CancellationToken::default();
    let product = compile("memory:///columns.kgr", &source, &cancel);
    let bytes = CompactArtifact::from_verified(product, &cancel)
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    let product = CompactArtifact::from_bytes(&bytes, &cancel)
        .unwrap()
        .into_parts()
        .0;
    for (name, _) in columns {
        opcode_pc(&product, name, Opcode::Switch);
    }
    let mut backends = Backends::link(product, cancel);
    backends.returns(
        "decode_pair",
        (-130i32, 131i32),
        (7 - 130) - (123456789 + 131),
    );
    for (name, values) in columns {
        for k in -130..=130 {
            backends.returns(name, (k,), values[((k + 130) % 3) as usize] + k);
        }
        for k in [-131, 131, i32::MIN] {
            backends.returns(name, (k,), 123456789 + k);
        }
    }
    let add = backends.traps::<_, i32>("small_code", (i32::MAX,), OVERFLOW);
    let (program, actor) = &mut backends.native;
    let both = program.bind::<(i32,), i32>("decode_both").unwrap();
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    assert_eq!(actor.call(both, (-64,)).unwrap(), (7 - 64) ^ (301 - 64));
    actor.set_public_jit_entries(false);
    let seen = actor.take_backend_observation().unwrap();
    assert_eq!((seen.jit, seen.interpreted), (3, 0));
    let before = actor.jit_entries();
    assert_eq!(actor.call(both, (64,)).unwrap(), (255 + 64) ^ (70000 + 64));
    assert_eq!(actor.jit_entries() - before, 1);
    let error = actor.call(both, (i32::MAX,)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
    let at = error.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("small_code"));
    assert_eq!(at.word_pc(), add);
}

#[test]
fn scalar_cfg_reaches_switch_arms_returns_and_loop_exits() {
    let cancel = CancellationToken::default();
    let product = compile("memory:///jit-cfg.kgr", CFG, &cancel);
    opcode_pc(&product, "dense_dispatch", Opcode::Switch);
    opcode_pc(&product, "sparse_dispatch", Opcode::Switch);

    assert!(
        instructions(&product, "dense_dispatch")
            .iter()
            .filter(|op| op.opcode == Opcode::ReturnScalar)
            .count()
            > 1,
        "the early-return fixture must keep separate native exits"
    );
    opcode_pc(&product, "step_until", Opcode::JumpIfLtI32);
    opcode_pc(&product, "step_until", Opcode::JumpBack);
    opcode_pc(&product, "counted", Opcode::ForLoopI32);
    opcode_pc(&product, "until_equal", Opcode::JumpIfEqI32);
    let until_pc = opcode_pc(&product, "until_equal", Opcode::ForLoopNeI32);
    let wide_step_pc = opcode_pc(&product, "counted_wide", Opcode::ForLoopI64);
    let mut backends = Backends::link(product, cancel);

    for (value, enabled, expected) in [
        (-1i32, true, 101i32),
        (0, false, 103),
        (0, true, 7),
        (1, true, -127),
        (2, true, 25),
        (3, true, 32),
        (4, true, 131),
        (5, true, 123_456_794),
        (8, true, 123_456_797),
    ] {
        backends.returns("dense_dispatch", (value, enabled), expected);
    }
    backends.traps::<_, i32>("dense_dispatch", (i32::MAX, true), OVERFLOW);
    for (value, expected) in [
        (-100i32, 11i32),
        (-99, 15),
        (-98, 44),
        (7, 22),
        (1000, 33),
        (0, 44),
    ] {
        backends.returns("sparse_dispatch", (value,), expected);
    }
    for (start, expected) in [(-1i32, 0i32), (0, 42), (2, 3)] {
        backends.returns("choose_exit", (start,), expected);
    }
    backends.returns("step_until", (1i32, 6i32, 2i32), 7i32);
    backends.returns("counted", (3i32, 6i32), 12i32);
    backends.returns("until_equal", (2i32, 8i32), 3i32);
    backends.returns("until_equal", (8i32, 8i32), 0i32);
    assert_eq!(
        backends.traps::<_, i32>("until_equal", (i32::MAX - 2, i32::MAX - 1), OVERFLOW),
        until_pc,
        "skipping the sentinel continues to the next checked increment"
    );
    backends.returns("counted_wide", (2i64, 22i64), 27i64);
    assert_eq!(
        backends.traps::<_, i64>("counted_wide", (i64::MAX, i64::MAX), OVERFLOW),
        wide_step_pc,
        "a trapping step must report the ForLoop instruction, not its back edge"
    );

    // The selector and the fused step both cross real call boundaries.
    // An expanded step must still report a fault in the callee.
    let (program, actor) = &mut backends.native;
    let selected = program.bind::<(i32, i32), i32>("selected_count").unwrap();
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    assert_eq!(actor.call(selected, (-100, 5)).unwrap(), 3);
    actor.set_public_jit_entries(false);
    let entries = actor.take_backend_observation().unwrap();
    assert_eq!((entries.interpreted, entries.jit), (0, 3));
    let before = actor.jit_entries();
    assert_eq!(actor.call(selected, (7, 18)).unwrap(), 2);
    assert_eq!(actor.jit_entries() - before, 1);

    let error = actor.call(selected, (7, i32::MAX - 2)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(error.to_string(), OVERFLOW);
    let location = error.location().unwrap();
    assert_eq!(location.function().declaration.name(), Some("until_equal"));
    assert_eq!(location.word_pc(), until_pc);
    assert_eq!(actor.call(selected, (0, 42)).unwrap(), 1);
}
