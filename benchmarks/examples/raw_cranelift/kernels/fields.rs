//! Direct calls across a proven nonwriting relay. Private results carry
//! a value and a status. The outer sum is nonnegative on the checked input,
//! so it can return the original negative status in the result register.
use super::{counted, field};
use cranelift_codegen::ir::{FuncRef, InstBuilder, Value, types::I32};
use cranelift_frontend::FunctionBuilder;

fn fail_if(b: &mut FunctionBuilder, failed: Value, results: &[Value]) {
    let failure = b.create_block();
    let ok = b.create_block();
    b.set_cold_block(failure);
    b.ins().brif(failed, failure, &[], ok, &[]);
    b.switch_to_block(failure);
    b.ins().return_(results);
    b.switch_to_block(ok);
}

fn add<const CHECKED: bool>(
    b: &mut FunctionBuilder,
    left: Value,
    right: Value,
    failure: &[Value],
) -> Value {
    if !CHECKED {
        return b.ins().iadd(left, right);
    }
    let (value, overflow) = b.ins().sadd_overflow(left, right);
    fail_if(b, overflow, failure);
    value
}

fn call(b: &mut FunctionBuilder, target: FuncRef, args: &[Value]) -> [Value; 2] {
    let inst = b.ins().call(target, args);
    b.inst_results(inst).try_into().unwrap()
}

pub(super) fn emit<const CHECKED: bool, const LATCH: bool>(
    b: &mut FunctionBuilder,
    name: &str,
    args: &[Value],
    target: Option<FuncRef>,
) {
    let zero = b.ins().iconst(I32, 0);
    match name {
        "fields_leaf" => {
            let one = b.ins().iconst(I32, 1);
            let fault = b.ins().iconst(I32, -1);
            let value = add::<CHECKED>(b, args[1], one, &[zero, fault]);
            b.ins().return_(&[value, zero]);
        }
        "fields_relay" => {
            let returned = call(b, target.unwrap(), args);
            b.ins().return_(&returned);
        }
        "fields_score" => {
            let hp = field(b, args[0], 8);
            let [amount, status] = call(b, target.unwrap(), &args[1..]);
            if CHECKED {
                fail_if(b, status, &[zero, status]);
            }
            let twice_fault = b.ins().iconst(I32, -2);
            let score_fault = b.ins().iconst(I32, -3);
            let twice = add::<CHECKED>(b, hp, hp, &[zero, twice_fault]);
            let score = add::<CHECKED>(b, twice, amount, &[zero, score_fault]);
            b.ins().return_(&[score, zero]);
        }
        "fields_direct" => {
            let player = args[1];
            let fault = b.ins().iconst(I32, -4);
            let [sum] = counted::<LATCH, _>(b, args[0], [zero], |b, i, [sum]| {
                let [score, status] = call(b, target.unwrap(), &[player, player, i]);
                if CHECKED {
                    fail_if(b, status, &[status]);
                }
                [add::<CHECKED>(b, sum, score, &[fault])]
            });
            b.ins().return_(&[sum]);
        }
        _ => unreachable!(),
    }
}
