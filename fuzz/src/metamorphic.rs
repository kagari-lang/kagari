//! Compare work on semantically equivalent hot kernels.

pub(crate) mod work;

use self::work::{PHASES, SIZES, counters, sample};
use std::fmt::Write;

use kagari_base::cancellation::CancellationToken;
use kagari_runtime::compact::jit::InvocationWork;
use serde_json::{Value, json};

use crate::{
    differential::compile,
    execution::{Outcome, Route, kernel_calls, link, observation, reseal},
};

pub const MAX_INPUT_BYTES: usize = 32;

pub fn check_input(data: &[u8], emit: impl FnMut(Value)) -> Option<()> {
    replay_input(data, emit, |_, _, _| {})
}

pub fn replay_input(
    data: &[u8],
    mut emit: impl FnMut(Value),
    mut capture: impl FnMut(i32, &str, &str),
) -> Option<()> {
    let Some((&selector, rest)) = data.split_first().filter(|_| data.len() <= MAX_INPUT_BYTES)
    else {
        emit(observation(
            "generate",
            "source",
            "skipped",
            "rewrite",
            json!(data.len()),
        ));
        return None;
    };
    let operand = i32::from(rest.first().copied().unwrap_or_default() % 17) + 1;
    let family = usize::from(selector % 4);
    let contract = ["unused-declaration", "cold-branch", "temporaries", "helper"][family];
    // Each additional byte adds a signed term to the loop. At most 30 terms
    // of magnitude (255 + 17) * 64 over 256 iterations fit comfortably in i32.
    let mut expression = String::from("i + operand");
    let (mut slope, mut bias) = (1, operand);
    // Keep the left-associated expression below the inference depth limit.
    for group in rest.get(1..).unwrap_or_default().chunks(8) {
        expression.push_str(" + (0");
        for &term in group {
            let factor = i32::from(term >> 2) + 1;
            let add = term & 1 == 0;
            let plus_operand = term & 2 == 0;
            let sign = if add { '+' } else { '-' };
            let inner = if plus_operand { '+' } else { '-' };
            write!(expression, " {sign} (i {inner} operand) * {factor}").unwrap();
            let signed = if add { factor } else { -factor };
            slope += signed;
            bias += signed * if plus_operand { operand } else { -operand };
        }
        expression.push(')');
    }
    let cancel = CancellationToken::default();
    let baseline = source(operand, &expression, None);
    let changed = source(operand, &expression, Some(family));
    let reference = compile(&baseline, &cancel);
    let variant = compile(&changed, &cancel);
    let vm = link(reseal(&reference, &cancel), Route::Vm, &cancel).expect("link baseline VM");
    let v_vm = link(reseal(&variant, &cancel), Route::Vm, &cancel).expect("link transformed VM");
    let native = link(reference, Route::Jit, &cancel).unwrap_or_else(|error| {
        panic!("VERIFY backend metamorphic-baseline-path {contract} {error}")
    });
    let v_native = link(variant, Route::Jit, &cancel).unwrap_or_else(|error| {
        panic!("VERIFY backend metamorphic-transformed-path {contract} {error}")
    });
    let metrics = SIZES.map(|size| {
        capture(size, &baseline, &changed);
        emit(observation(
            "equivalence",
            "vm",
            "started",
            contract,
            json!({"size": size}),
        ));
        let args = (size, operand, false);
        let [expected] = kernel_calls(&vm, args, &cancel);
        let [transformed] = kernel_calls(&v_vm, args, &cancel);
        assert_eq!(
            expected.outcome,
            Outcome::Return(json!({"i32": size * bias + slope * size * (size - 1) / 2})),
            "VERIFY execute metamorphic-independent-result {contract}"
        );
        assert!(
            expected.equivalent(&transformed),
            "VERIFY equivalence metamorphic-invalid-rewrite {contract}"
        );
        emit(observation(
            "equivalence",
            "vm",
            "pass",
            contract,
            json!({"size": size}),
        ));
        let base = sample(&native, args, &expected, contract, &cancel);
        let changed = sample(&v_native, args, &expected, contract, &cancel);
        for (phase, (a, b)) in PHASES.into_iter().zip(base.iter().zip(&changed)) {
            emit(observation(
                "measure",
                "jit",
                "pass",
                contract,
                json!({"size": size, "phase": phase, "base": a.events, "transformed": b.events}),
            ));
        }
        (base.map(|run| run.work), changed.map(|run| run.work))
    });
    for (i, phase) in PHASES.into_iter().enumerate() {
        check_work(
            &format!("{contract} {phase}"),
            family,
            &metrics.map(|(a, b)| (a[i], b[i])),
        );
    }
    emit(observation(
        "performance",
        "jit",
        "pass",
        contract,
        json!({"sizes": SIZES}),
    ));
    Some(())
}

fn check_work(contract: &str, family: usize, work: &[(InvocationWork, InvocationWork); 3]) {
    for (index, (name, _)) in counters(work[0].0).into_iter().enumerate() {
        let allowance =
            u64::from(family == 3 && matches!(name, "runtime-entry" | "private-entry" | "helper"));
        let excess = work.map(|(base, changed)| {
            counters(changed)[index]
                .1
                .saturating_sub(counters(base)[index].1)
        });
        if excess.iter().any(|&delta| delta > allowance) {
            // A one-off budget violation is not evidence of size-dependent work.
            let reason = if excess[0] < excess[1] && excess[1] < excess[2] {
                "growth"
            } else {
                "budget"
            };
            panic!(
                "VERIFY measure metamorphic-{name}-{reason} {contract} sizes={SIZES:?} excess={excess:?} {work:?}"
            );
        }
    }
}

fn source(operand: i32, expression: &str, rewrite: Option<usize>) -> String {
    let declarations = match rewrite {
        Some(0) => "fn unused() -> i32 { 91 }",
        Some(3) => "fn finish(value: i32) -> i32 { value }",
        _ => "",
    };
    let update = match rewrite {
        Some(2) => format!("val next = {expression}; sum += next;"),
        _ => format!("sum += {expression};"),
    };
    let finish = match rewrite {
        Some(1) => "if cold { -99 } else { sum }",
        Some(3) => "finish(sum)",
        _ => "sum",
    };
    format!(
        "
use core::cmp::PartialOrd;
{declarations}
pub fn kernel(n: i32, operand: i32, cold: bool) -> i32 {{
    var i = 0;
    var sum = 0;
    while i < n {{
        {update}
        i += 1;
    }};
    {finish}
}}
fn main() -> i32 {{ kernel({}, {operand}, false) }}
",
        SIZES[0]
    )
}

#[test]
#[should_panic(expected = "VERIFY measure metamorphic-allocation-growth temporaries")]
fn measure_rejects_allocations_that_grow_with_loop_size() {
    let work = SIZES.map(|size| {
        let base = InvocationWork {
            allocations: 1,
            allocated_bytes: 16,
            ..InvocationWork::default()
        };
        let changed = InvocationWork {
            allocations: size as usize,
            allocated_bytes: 16 * size as usize,
            ..base
        };
        (base, changed)
    });
    check_work("temporaries", 2, &work);
}

#[test]
#[should_panic(expected = "VERIFY measure metamorphic-allocation-budget temporaries")]
fn measure_distinguishes_constant_overhead_from_growth() {
    let base = InvocationWork::default();
    let changed = InvocationWork {
        allocations: 1,
        ..base
    };
    check_work("temporaries", 2, &[(base, changed); 3]);
}
