//! Called i32 addition under register and stack argument pressure.
//! The outer host takes n directly. Only the private ABI is matched:
//! context, typed arguments, then a result word and a PC/status word.
//! No observer counters, Runtime context reads or actor publication.
use super::{
    define_control,
    kernels::{increment, on_failure, overflow, private_i32, private_overflow, private_return},
};
use cranelift_codegen::ir::{
    FuncRef, InstBuilder, Value,
    condcodes::IntCC,
    types::{I32, I64},
};
use cranelift_frontend::FunctionBuilder;
use cranelift_module::{FuncId, Module};
use std::{collections::HashMap, iter};

pub(super) struct Case {
    pub(super) name: &'static str,
    pub(super) cold: &'static str,
    pub(super) once: &'static str,
    width: usize,
}

pub(super) const CASES: [Case; 2] = [
    Case {
        name: "pressure26",
        cold: "cold26",
        once: "once26",
        width: 26,
    },
    Case {
        name: "pressure27",
        cold: "cold27",
        once: "once27",
        width: 27,
    },
];

impl Case {
    pub(super) fn check(
        &self,
        run: impl Fn(i32) -> i32,
        cold: impl Fn(i32) -> i32,
        once: impl Fn(i32) -> i32,
    ) {
        assert_eq!(run(-1), 0);
        assert_eq!(run(65_535), 2_147_450_880);
        let (run_pc, cold_pc) = if self.width == 26 { (57, 63) } else { (59, 65) };
        assert_eq!(run(65_536), overflow(run_pc));
        assert_eq!(cold(-7), -6);
        assert_eq!(cold(3), 6);
        assert_eq!(cold(65_536), overflow(cold_pc));
        assert_eq!(once(i32::MAX), overflow(0));
        assert_eq!(once(i32::MAX - 7), overflow(2));
    }
}

fn step(b: &mut FunctionBuilder, args: &[Value], []: [FuncRef; 0]) {
    let x = &args[1..];
    let mut value = x[0];
    let operands = if x.len() == 1 {
        vec![b.ins().iconst(I32, 1)]
    } else {
        let last = x.len() - 1;
        vec![x[7], x[6], x[last], x[last - 1], x[3], x[4]]
    };
    for (pc, &operand) in operands.iter().enumerate() {
        let (next, failed) = if pc % 2 == 0 {
            b.ins().sadd_overflow(value, operand)
        } else {
            b.ins().ssub_overflow(value, operand)
        };
        private_overflow(b, failed, pc);
        value = next;
    }
    private_return(b, value, operands.len() as i64);
}

fn invoke(b: &mut FunctionBuilder, target: FuncRef, i: Value, width: usize) -> Value {
    let mut args = vec![b.ins().iconst(I64, 0), i];
    args.extend((1..width).map(|index| b.ins().iconst(I32, index as i64)));
    private_i32(b, target, &args)
}

fn define_step(module: &mut impl Module, width: usize) -> FuncId {
    let inputs = iter::once(I64).chain(iter::repeat_n(I32, width));
    define_control(module, &format!("step{width}"), inputs, [I64; 2], [], step)
}

pub(super) fn define<const LATCH: bool>(
    module: &mut impl Module,
    ids: &mut HashMap<&'static str, FuncId>,
) {
    let narrow = define_step(module, 1);
    for Case {
        name,
        width,
        cold,
        once,
    } in CASES
    {
        let wide = define_step(module, width);
        // Before the sum each trailing argument occupies one constant
        // and one move. The cold entry has six extra prefix instructions.
        let sum_fault = i64::from(overflow(2 * width + 5));
        let run = define_control(module, name, [I32], [I32], [wide], |b, args, [wide]| {
            let total =
                increment::<true, LATCH>(b, args[0], sum_fault, |b, i| invoke(b, wide, i, width));
            b.ins().return_(&[total]);
        });
        ids.insert(name, run);

        // Independent controls run outside the timed loop. The negative
        // arm calls the wide target once. The one-shot entry also accepts
        // near-limit inputs that the checked sum would never reach.
        let cold_id = define_control(
            module,
            cold,
            [I32],
            [I32],
            [wide, narrow],
            |b, args, [wide, narrow]| {
                let n = args[0];
                let negative = b.ins().icmp_imm_s(IntCC::SignedLessThan, n, 0);
                on_failure(b, negative, |b| {
                    let value = invoke(b, wide, n, width);
                    b.ins().return_(&[value]);
                });
                let sum_fault = i64::from(overflow(2 * width + 11));
                let total =
                    increment::<true, LATCH>(b, n, sum_fault, |b, i| invoke(b, narrow, i, 1));
                b.ins().return_(&[total]);
            },
        );
        ids.insert(cold, cold_id);
        let once_id = define_control(module, once, [I32], [I32], [wide], |b, args, [wide]| {
            let value = invoke(b, wide, args[0], width);
            b.ins().return_(&[value]);
        });
        ids.insert(once, once_id);
    }
}
