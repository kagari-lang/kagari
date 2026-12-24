//! Separate the loop length from the structural dimension being scanned.
//! Vary one source dimension at a time and keep the expected sum independent
//! of both the generated implementation and the optimizer's thresholds.

use super::{KernelProgram, Work, matrix};
use crate::{
    execution::{Outcome, kernel_calls},
    metamorphic::work::{PHASES, SIZES, counters},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::Opcode;
use kagari_runtime::compact::jit::InvocationWork;
use serde_json::{Value, json};
use std::{
    env::{self, consts},
    fmt::Write,
};

#[derive(Clone, Copy)]
enum Axis {
    Scalars,
    References,
    Depth,
    Operations,
    Deferred,
    Guards,
    Siblings,
}

impl Axis {
    const ALL: [Self; 7] = [
        Self::Scalars,
        Self::References,
        Self::Depth,
        Self::Operations,
        Self::Deferred,
        Self::Guards,
        Self::Siblings,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Scalars => "scalar-parameters",
            Self::References => "reference-parameters",
            Self::Depth => "helper-depth",
            Self::Operations => "checked-adds",
            Self::Deferred => "deferred-adds",
            Self::Guards => "conditional-exits",
            Self::Siblings => "unused-siblings",
        }
    }

    fn source(self, width: usize) -> String {
        let mut declarations = String::from("use core::cmp::{PartialEq, PartialOrd};\n");
        let mut params = String::new();
        let mut args = String::new();
        let mut body = String::new();
        let mut value = String::from("x");
        match self {
            Self::Scalars => {
                for i in 0..width {
                    write!(params, ", p{i}: i32").unwrap();
                    args.push_str(", zero");
                    writeln!(body, "val v{i} = {value} + p{i};").unwrap();
                    value = format!("v{i}");
                }
            }
            Self::References => {
                declarations.push_str("use core::panic::panic;\nuse alloc::string::String;\n");
                params.push_str(", fail: bool");
                args.push_str(", cold");
                body.push_str("if fail { panic(\"");
                for i in 0..width {
                    write!(params, ", msg{i}: String").unwrap();
                    write!(args, ", \"r{i}\"").unwrap();
                    write!(body, "{{msg{i}}}").unwrap();
                }
                body.push_str("\"); };\n");
            }
            Self::Depth => {
                // Keep the addition after the call to exclude tail restarts.
                for i in 1..width {
                    writeln!(
                        declarations,
                        "fn layer{i}(x: i32, k: i32) -> i32 {{ {value} + k }}"
                    )
                    .unwrap();
                    value = format!("layer{i}(x, k)");
                }
            }
            Self::Operations | Self::Deferred => {
                if matches!(self, Self::Deferred) {
                    declarations.push_str("use core::panic::panic;\nuse alloc::string::String;\n");
                    params.push_str(", fail: bool, msg: String");
                    args.push_str(", cold, \"r0\"");
                    body.push_str("if fail { panic(\"{msg}\"); };\n");
                }
                for i in 0..width {
                    writeln!(body, "val v{i} = {value} + k;").unwrap();
                    value = format!("v{i}");
                }
            }
            Self::Guards => {
                for i in 1..=width {
                    writeln!(body, "if x == -{i} {{ return k; }}").unwrap();
                }
            }
            Self::Siblings => {
                for i in 0..width {
                    writeln!(declarations, "fn sibling{i}(x: i32) -> i32 {{ x + {i} }}").unwrap();
                }
            }
        }
        format!(
            "{declarations}
fn step(x: i32, k: i32{params}) -> i32 {{
    {body}
    {value} ^ k
}}

pub fn kernel(n: i32, operand: i32, cold: bool) -> i32 {{
    val zero = operand - 1;
    var i = 0;
    var sum = 0;
    while i < n {{
        sum += step(i, zero{args});
        i += 1;
    }}
    sum
}}

fn main() -> i32 {{ kernel(16, 1, false) }}
"
        )
    }

    fn measure(self, width: usize, cancel: &CancellationToken) -> (String, Work) {
        let case = format!("{}/{}", self.name(), width);
        let source = self.source(width);
        let program = KernelProgram::new(&source, cancel);
        let expected = program.reference(1, cancel);
        for (n, run) in SIZES.into_iter().zip(&expected) {
            assert_eq!(
                run.outcome,
                Outcome::Return(json!({"i32": n*(n-1)/2})),
                "invalid scan {case} n={n}"
            );
        }
        let work = program.measure(&case, 1, &expected, cancel);
        (source, work)
    }
}

fn series(row: &[InvocationWork; 3], index: usize) -> [u64; 3] {
    row.map(|sample| counters(sample)[index].1)
}

fn transition(before: &Work, after: &Work) -> Option<Value> {
    for (phase, (a, b)) in PHASES.into_iter().zip(before.iter().zip(after)) {
        for (i, (metric, _)) in counters(a[0]).into_iter().enumerate() {
            let left = series(a, i);
            let right = series(b, i);
            if let Some(at) = left.iter().zip(right).position(|(&x, y)| x != y) {
                return Some(
                    json!({"phase":phase,"metric":metric,"before":left,"after":right,
                    "size":SIZES[at], "before_site":evidence(a[at]), "after_site":evidence(b[at])}),
                );
            }
        }
    }
    None
}

// Only the fixed grid belongs in the comparable profile. Refinement
// points necessarily differ when a boundary moves between revisions.
fn record(profile: &mut Value, case: &str, source: &str, work: &Work) {
    profile["sources"][case] = json!(source);
    for (phase, row) in PHASES.into_iter().zip(work) {
        profile["sites"][format!("{case}/{phase}")] = json!(row.map(evidence));
        for (index, (metric, _)) in counters(row[0]).into_iter().enumerate() {
            let key = format!("{case}/{phase}/{metric}");
            profile["work"][key] = json!(series(row, index));
        }
    }
}

fn evidence(sample: InvocationWork) -> Value {
    let helper = sample
        .first_helper
        .map(|(body, pc, op)| json!({"body":body, "word":pc, "opcode":op.to_string()}));
    let direct = sample.direct.map(|site| {
        json!({
            "body":site.body,"word":site.pc,"target":site.target,
            "expansion":site.expansion,"route":site.route,"miss":site.miss
        })
    });
    json!({"direct":direct,"first_helper":helper})
}

const COLD_CALL: &str = include_str!("../../tests/fixtures/jit_cliff/cold_call.kgr");

/// Hold the call signature and inputs fixed. The skipped loop can prevent
/// expansion, independently of where the cold operand is defined.
pub fn cold_calls(profile: &mut Value) {
    let cancel = CancellationToken::default();
    let disabled = env::var_os("KAGARI_JIT_NO_INLINE").is_some();
    let mode = if disabled { "no-inline" } else { "normal" };

    let (start, _) = COLD_CALL.split_once("    var r = x;").expect("step input");
    let (_, end) = COLD_CALL.split_once("    if fail {").expect("cold guard");
    let straight = format!("{start}    if fail {{{end}").replace("r + k", "x + k");
    for (shape, source) in [("loop", COLD_CALL.to_owned()), ("straight", straight)] {
        let mut before = None;
        for (operand, source) in [
            (
                "argument",
                source.replace("panic(\"bounds\")", "panic(msg)"),
            ),
            ("literal", source),
        ] {
            assert_eq!(source.contains("panic(\"bounds\")"), operand == "literal");
            let case = format!("cold-call/{mode}/{shape}/{operand}");
            let program = KernelProgram::new(&source, &cancel);
            let expected = program.reference(3, &cancel);
            for (n, run) in SIZES.into_iter().zip(&expected) {
                assert_eq!(
                    run.outcome,
                    Outcome::Return(json!({"i32": n*(n-1)/2+3*n})),
                    "{case}"
                );
            }
            let work = program.measure(&case, 3, &expected, &cancel);
            record(profile, &case, &source, &work);
            for (phase, row) in PHASES.into_iter().zip(work) {
                for (n, sample) in SIZES.into_iter().zip(row) {
                    let site = sample.direct.expect("expected kernel -> step direct site");
                    if phase == "first" && site.route == "checked" {
                        // The first bridge makes room for this fixed callee.
                        assert!(sample.helpers <= 1, "{case} n={n} {sample:?}");
                        let misses = sample.helpers as u64;
                        assert_eq!(sample.runtime_entries, 1 + misses, "{case} n={n}");
                        if site.expansion == "none" {
                            assert_eq!(sample.private_entries + misses, n as u64, "{case} n={n}");
                        } else if site.expansion == "partial" {
                            // A stale prefix check would still enter the residual core.
                            assert_eq!(sample.private_entries, 0, "{case} n={n}");
                        }
                    }
                    if phase == "warm" && site.expansion == "none" {
                        assert_eq!(
                            (
                                sample.runtime_entries,
                                sample.private_entries,
                                sample.helpers
                            ),
                            (1, n as u64, 0),
                            "{case} {phase}"
                        );
                    }
                    if disabled {
                        assert_eq!(site.expansion, "none", "{case} {phase}");
                    }
                    // The single direct edge is the only possible call helper on this path.
                    if let Some((body, pc, Opcode::CallDirect)) = sample.first_helper {
                        assert_eq!((body, pc), (site.body, site.pc), "{case} {phase}");
                        if site.route == "checked" {
                            assert!(site.miss.is_some(), "{case} {phase}");
                        }
                    } else {
                        assert_eq!(site.miss, None, "{case} {phase}");
                    }
                }
                profile["calls"][&case][phase] = json!({
                    "sites":profile["sites"][format!("{case}/{phase}")],
                    "runtime":row.map(|w| w.runtime_entries),
                    "private":row.map(|w| w.private_entries),
                    "helpers":row.map(|w| w.helpers),
                });
            }
            if let Some(control) = &before {
                profile["changes"][format!("{mode}/{shape}")] = json!(transition(control, &work));
            }
            before = Some(work);
            check_panic(&program, 3, "bounds", &cancel);
        }
    }
}

fn check_panic(program: &KernelProgram, k: i32, text: &str, cancel: &CancellationToken) {
    let args = (2, k, true);
    let [expected] = kernel_calls(&program.vm, args, cancel);
    assert!(
        matches!(&expected.outcome, Outcome::Fault {
        code: "KG_RUNTIME_SCRIPT_PANIC", message, location: Some(_)
    } if message.contains(text)),
        "{:?}",
        expected.outcome
    );
    for actual in kernel_calls::<2>(&program.jit, args, cancel) {
        assert!(
            actual.actual_native && actual.events["vm"] == 0 && actual.equivalent(&expected),
            "{:?} {}",
            actual.outcome,
            actual.events
        );
    }
}

/// Include the fixed seed controls alongside the independent width sweep.
/// Changed adjacent costs are findings, not an implicit language limit.
pub fn scan(mut profile: Value) -> (Value, Value) {
    let cancel = CancellationToken::default();
    profile["config"] =
        json!({"sizes":SIZES,"arch":consts::ARCH,"os":consts::OS,"debug":cfg!(debug_assertions)});
    cold_calls(&mut profile);
    matrix(0, |case, source, work| {
        record(&mut profile, case, source, work)
    });
    let mut boundaries = Vec::new();
    let mut measurements = 0;
    for axis in Axis::ALL {
        let mut previous = None;
        let max_power = match axis {
            Axis::Depth => 4,
            Axis::Operations | Axis::Siblings => 6,
            _ => 5,
        };
        let zero = matches!(axis, Axis::Deferred).then_some(0);
        for width in zero
            .into_iter()
            .chain((0..=max_power).map(|power| 1 << power))
        {
            let (source, work) = axis.measure(width, &cancel);
            measurements += 1;
            record(
                &mut profile,
                &format!("{}/{width}", axis.name()),
                &source,
                &work,
            );
            if let Some((left, mut prior)) = previous
                && transition(&prior, &work).is_some()
            {
                // Endpoints disagree. Check every intervening integer
                // rather than assuming the transfer count is monotone.
                for point in (left + 1)..=width {
                    let next = if point == width {
                        work
                    } else {
                        measurements += 1;
                        axis.measure(point, &cancel).1
                    };
                    if let Some(change) = transition(&prior, &next) {
                        boundaries.push(
                            json!({"axis":axis.name(),"from":point-1,"to":point,"change":change}),
                        );
                    }
                    prior = next;
                }
            }
            previous = Some((width, work));
        }
    }
    let fields = profile.as_object_mut().expect("scan profile");
    let report = json!({"sizes":SIZES,"width_samples":measurements,"boundaries":boundaries,
        "calls":fields.remove("calls"), "changes":fields.remove("changes")});
    (profile, report)
}

/// Fail closed on incomparable corpora or missing counters. Compare only
/// against a freshly generated current profile with known keys and types.
pub fn compare(baseline: &Value, current: &Value) -> Result<Vec<Value>, &'static str> {
    if baseline["config"] != current["config"] || baseline["sources"] != current["sources"] {
        return Err("different configuration or generated sources");
    }
    let old = baseline["work"]
        .as_object()
        .ok_or("missing baseline work")?;
    let new = current["work"].as_object().expect("generated profile");
    if old.len() != new.len() {
        return Err("different counter sets");
    }
    let mut changes = Vec::new();
    for (key, values) in new {
        let Some(previous) = old.get(key).and_then(Value::as_array) else {
            return Err("missing baseline series");
        };
        if previous.len() != SIZES.len() || previous.iter().any(|v| !v.is_u64()) {
            return Err("invalid baseline series");
        }
        if let Some(at) = previous
            .iter()
            .enumerate()
            .position(|(i, v)| values[i].as_u64().unwrap() > v.as_u64().unwrap())
        {
            let phase = key.rsplit_once('/').expect("generated metric").0;
            let mut change = json!({"case":key,"before":previous,"after":values,"size":SIZES[at]});
            change["before_site"] = baseline["sites"][phase][at].clone();
            change["after_site"] = current["sites"][phase][at].clone();
            changes.push(change);
        }
    }
    Ok(changes)
}

#[test]
fn taken_exit_distinguishes_the_argument_from_the_callee_literal() {
    let cancel = CancellationToken::default();
    let source = COLD_CALL.replace("panic(\"bounds\")", "panic(\"callee-only\")");
    let program = KernelProgram::new(&source, &cancel);
    check_panic(&program, 3, "callee-only", &cancel);
    check_panic(&program, -3, "bounds", &cancel);
}

#[test]
fn small_widths_keep_the_loop_free_of_transfers() {
    let cancel = CancellationToken::default();
    for axis in Axis::ALL {
        // A dynamic miss with a deferred checked commit still requires
        // physical admission. Only its zero-work case is frame-free.
        let widths: &[usize] = match axis {
            Axis::Deferred => &[0],
            Axis::Depth => &[1, 4],
            _ => &[1, 2],
        };
        for &width in widths {
            let (_, work) = axis.measure(width, &cancel);
            super::assert_flat(&format!("{}/{width}", axis.name()), &work);
        }
    }
}

#[test]
fn comparison_separates_first_use_and_refuses_unmatched_inputs() {
    let prior = json!({
        "config": {"sizes": SIZES},
        "sources": {"case":"source"},
        "sites":{"case/first":[null,null,{"word":7}]},
        "work":{"case/first/helper":[0,0,0],"case/warm/helper":[0,0,0]}
    });
    let mut next = prior.clone();
    assert!(compare(&prior, &next).unwrap().is_empty());
    next["sites"]["case/first"][2] = json!({"word":9});
    next["work"]["case/first/helper"] = json!([0, 0, 256]);
    assert_eq!(
        compare(&prior, &next).unwrap(),
        vec![
            json!({"case":"case/first/helper","before":[0,0,0],"after":[0,0,256],"size":256,
                "before_site":{"word":7},"after_site":{"word":9}})
        ]
    );
    assert!(compare(&next, &prior).unwrap().is_empty());
    next["sources"]["case"] = json!("changed");
    assert_eq!(
        compare(&prior, &next),
        Err("different configuration or generated sources")
    );
}
