use kagari::{
    Program, Runtime,
    engine::{
        core_engine,
        source::{SourceSession, prepare},
        with_jit,
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    verify::VerifiedCompactProgram,
    word::{DecodedInstruction, Opcode},
};
use kagari_compiler::source::lower::instances::MirLoweringOptions;
use kagari_exec::ids::FunctionRef;
use kagari_mir::passes::{OptLevel, PassOptions};
use kagari_runtime::{
    compact::{ExecutionError, Parameters, ValueType},
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;
use std::fmt::Debug;

const INTEGERS: &str = include_str!("../fixtures/embedding/jit/scalar-integers.kgr");
const FLOATS: &str = include_str!("../fixtures/embedding/jit/scalar-floats.kgr");
const CFG: &str = include_str!("../fixtures/embedding/jit/scalar-cfg.kgr");
const ARITHMETIC: &str =
    include_str!("../../../../benchmarks/lua-comparison/workloads/arithmetic.kgr");
const BRANCHES: &str = include_str!("../../../../benchmarks/lua-comparison/workloads/branches.kgr");

const OVERFLOW: &str = "integer overflow";
const DIVISION_BY_ZERO: &str = "integer division by zero";
const REMAINDER_BY_ZERO: &str = "integer remainder by zero";
const SHIFT_OUT_OF_RANGE: &str = "integer shift out of range";

fn compile(
    uri: &str,
    source: impl Into<String>,
    cancel: &CancellationToken,
) -> VerifiedCompactProgram {
    let session = SourceSession::core(None, cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new(uri, source))
        .unwrap();
    let lowering = MirLoweringOptions {
        optimization: PassOptions {
            level: OptLevel::Release,
            ..Default::default()
        },
        cancel: cancel.clone(),
        ..Default::default()
    };
    prepare(&checked, &lowering).unwrap_or_else(|err| panic!("prepare {uri}: {err}"))
}

fn instructions<'a>(product: &'a VerifiedCompactProgram, name: &str) -> &'a [DecodedInstruction] {
    let draft = product.program();
    let root = &draft.modules[draft.root.index()].identity;
    let index = draft
        .functions
        .iter()
        .position(|body| {
            let declaration = &body.identity.declaration;
            declaration.module() == root && declaration.name() == Some(name)
        })
        .unwrap_or_else(|| panic!("missing fixture body {name}"));
    product.instructions(FunctionRef::new(index)).unwrap()
}

fn opcode_pc(product: &VerifiedCompactProgram, name: &str, opcode: Opcode) -> usize {
    instructions(product, name)
        .iter()
        .find(|op| op.opcode == opcode)
        .unwrap_or_else(|| panic!("{name} did not lower to {opcode:?}"))
        .start_pc
}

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
        let native = with_jit(engine).unwrap().link(product, &cancel).unwrap();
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
        let actual = actor.call(native_func, args, &self.cancel);
        assert_eq!(
            actor.jit_entries(),
            entries + 1,
            "{name} did not enter JIT (error: {:?})",
            actual.as_ref().err()
        );
        let expected = interpreter.call(reference_func, args, &self.cancel);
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

#[test]
fn scalar_integer_ops_preserve_width_signedness_and_trap_sites() {
    let cancel = CancellationToken::default();
    let product = compile("memory:///jit-integers.kgr", INTEGERS, &cancel);
    let mut backends = Backends::link(product, cancel);

    backends.returns("add_byte", (127u8, 1u8), 128u8);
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

    backends.returns("unsigned_less", (0x8000_0000u32, 1u32), false);
    backends.returns(
        "bitwise_mix",
        (0x8000_00ffu32, 0x0f0fu32, 4u8),
        0xffff_0000u32,
    );
    backends.returns("signed_shift", (i8::MIN, 7i16), -1i8);
    for count in [-1i16, 8, 256] {
        backends.traps::<_, i8>("signed_shift", (i8::MIN, count), SHIFT_OUT_OF_RANGE);
    }
    backends.returns("unsigned_shift", (1u64 << 63, 63u64), 1u64);
    backends.traps::<_, u64>(
        "unsigned_shift",
        (1u64 << 63, 1u64 << 32),
        SHIFT_OUT_OF_RANGE,
    );

    backends.returns("narrow", (0x8000_0000_0000_00ffu64,), -1i8);
    backends.returns("widen_signed", (-2i16,), u64::MAX - 1);
    backends.returns("bool_to_byte", (true,), 1u8);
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
    let wide_step_pc = opcode_pc(&product, "counted_wide", Opcode::ForLoopI64);
    let mut backends = Backends::link(product, cancel);

    for (value, enabled, expected) in [
        (-1i32, true, 101i32),
        (0, false, 103),
        (0, true, 7),
        (1, true, 20),
        (2, true, 25),
        (3, true, 32),
        (4, true, 15),
        (5, true, 102),
    ] {
        backends.returns("dense_dispatch", (value, enabled), expected);
    }
    for (value, expected) in [(-100i32, 11i32), (7, 22), (1000, 33), (0, 44)] {
        backends.returns("sparse_dispatch", (value,), expected);
    }
    backends.returns("step_until", (1i32, 6i32, 2i32), 7i32);
    backends.returns("counted", (3i32, 6i32), 12i32);
    backends.returns("counted_wide", (2i64, 22i64), 27i64);
    assert_eq!(
        backends.traps::<_, i64>("counted_wide", (i64::MAX, i64::MAX), OVERFLOW),
        wide_step_pc,
        "a trapping step must report the ForLoop instruction, not its back edge"
    );
}

#[test]
fn benchmark_hot_bodies_enter_natively_without_calling_main() {
    for (uri, source, cases) in [
        (
            "memory:///jit-arithmetic.kgr",
            ARITHMETIC,
            [(0i32, 0i32), (50_000, 2_398_830)],
        ),
        (
            "memory:///jit-branches.kgr",
            BRANCHES,
            [(2i32, 60i32), (30_000, 775_385)],
        ),
    ] {
        // Expose only the existing hot body; main's __N__ substitution and call
        // are deliberately outside the direct-entry J02 boundary.
        let (run, _) = source.split_once("\nfn main()").unwrap();
        assert!(run.starts_with("fn run("));
        let source = format!("use core::cmp::PartialOrd;\n\npub {run}");
        let cancel = CancellationToken::default();
        let product = compile(uri, source, &cancel);
        let mut backends = Backends::link(product, cancel);
        for (n, expected) in cases {
            backends.returns("run", (n,), expected);
        }
    }
}
