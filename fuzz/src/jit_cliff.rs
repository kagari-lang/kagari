//! Multi-kernel metamorphic JIT cliff detector (`verify cliff`).
//!
//! Exercises realistic hot kernels (scalar arithmetic, struct fields, array/Buffer scans,
//! inline leaf helpers, monomorphized generics, payload `enum match`) under semantic-preserving
//! perturbations across `SIZES = [16, 64, 256]`, catching VM fallbacks, helper slow-paths,
//! inlining cliffs, and allocation cliffs using deterministic zero-noise counters.

pub mod scan;

#[cfg(test)]
mod tests;

use std::{array, fmt::Write as _};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::verify::VerifiedCompactProgram;
use kagari_runtime::compact::{Program, jit::InvocationWork};

use crate::{
    differential::compile,
    execution::{Outcome, Route, Run, kernel_calls, link, reseal},
    metamorphic::work::{PHASES, SIZES, counters, sample},
};

#[derive(Clone, Copy, Debug)]
enum Kernel {
    ScalarArith,
    StructFields,
    ArrayBufferScan,
    InlineHelper,
    GenericSpec,
    EnumMatch,
}

impl Kernel {
    const ALL: [Self; 6] = [
        Self::ScalarArith,
        Self::StructFields,
        Self::ArrayBufferScan,
        Self::InlineHelper,
        Self::GenericSpec,
        Self::EnumMatch,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::ScalarArith => "scalar-arith",
            Self::StructFields => "struct-fields",
            Self::ArrayBufferScan => "array-buffer-scan",
            Self::InlineHelper => "inline-helper",
            Self::GenericSpec => "generic-spec",
            Self::EnumMatch => "enum-match",
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Perturbation {
    UnusedDecls,
    ColdScalarBranch,
    ColdAllocBranch,
    ColdFormat,
    ColdFuture,
    ExtraTemps,
    ExtractedHelper,
    DiagnosticArgument,
    NestedGuard,
}

impl Perturbation {
    const ALL: [Self; 9] = [
        Self::UnusedDecls,
        Self::ColdScalarBranch,
        Self::ColdAllocBranch,
        Self::ColdFormat,
        Self::ColdFuture,
        Self::ExtraTemps,
        Self::ExtractedHelper,
        Self::DiagnosticArgument,
        Self::NestedGuard,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::UnusedDecls => "unused-decls",
            Self::ColdScalarBranch => "cold-scalar-branch",
            Self::ColdFormat => "cold-string-interp",
            Self::ColdFuture => "cold-future",
            Self::ColdAllocBranch => "cold-alloc-branch",
            Self::ExtraTemps => "extra-temps",
            Self::ExtractedHelper => "extracted-helper",
            Self::DiagnosticArgument => "diagnostic-argument",
            Self::NestedGuard => "nested-guard",
        }
    }
}

#[derive(Default)]
pub struct CliffReport {
    pub pairs_checked: u64,
    pub jit_runs: u64,
    pub inline_witnesses: u64,
    pub taken_checks: u64,
}

fn kernel_source(
    kernel: Kernel,
    seed: u64,
    operand: i32,
    perturbation: Option<Perturbation>,
) -> String {
    // The seed determines a reproducible expression tree and call shape.
    // Seed zero preserves the original six workloads.
    let bits = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let mut declarations = String::new();
    let mut args = String::new();
    let extra_decls = match perturbation {
        Some(Perturbation::UnusedDecls) => {
            "struct UnusedBox { val u0: i32, val u1: i64 }\n\
             enum UnusedKind { Alpha, Beta(i32) }\n\
             fn unused_helper(z: i32) -> i32 { z * 31 + 7 }\n"
        }
        Some(Perturbation::ColdFuture) => "async fn delayed(x: i32) -> i32 { x + 1 }\n",
        Some(Perturbation::ColdAllocBranch) => "struct ColdBox { var x: i32, var y: i32 }\n",
        Some(Perturbation::ExtractedHelper) => {
            "fn extracted_step(acc: i32, step: i32) -> i32 { acc + step }\n"
        }
        Some(Perturbation::DiagnosticArgument) => {
            let mut params = String::new();
            let mut message = String::from("invalid");
            for i in 0..=bits >> 62 {
                let ty = if i == 0 || bits & (1 << i) == 0 {
                    args.push_str(", \"bounds\"");
                    "String"
                } else {
                    args.push_str(", operand");
                    "i32"
                };
                write!(params, ", msg{i}: {ty}").unwrap();
                write!(message, " {{msg{i}}}").unwrap();
            }
            writeln!(declarations, "fn keep(x: i32, lo: i32, hi: i32{params}) -> i32 {{ if lo > hi {{ panic(\"{message}\"); }}; x }}").unwrap();
            &declarations
        }
        Some(Perturbation::NestedGuard) => {
            let (a, b) = if seed & 1 == 0 {
                ("lo > hi", "x > 0")
            } else {
                ("x > 0", "lo > hi")
            };
            // The deferred increment requires proof that the inner miss
            // cannot execute. Avoid relying on the poll-only shortcut.
            writeln!(declarations, "fn keep(x: i32, lo: i32, hi: i32) -> i32 {{ if {a} {{ if {b} {{ panic(\"bounds\"); }}; }}; x + lo }}").unwrap();
            &declarations
        }
        _ => "",
    };

    let cold_stmt = match perturbation {
        Some(Perturbation::ColdFormat) => {
            r#"        if cold { val msg = "err:{i:04X}:{operand}"; acc = acc + (msg.len() as i32); };
"#
        }
        Some(Perturbation::ColdFuture) => {
            "        if cold { val pending = delayed(i); acc = acc + 1; };\n"
        }
        Some(Perturbation::ColdScalarBranch) => "        if cold { acc = acc + i * 3; };\n",
        Some(Perturbation::ColdAllocBranch) => {
            "        if cold { val cb = ColdBox { x: i, y: acc }; acc = acc + cb.x; };\n"
        }
        _ => "",
    };

    let accumulate = |step: &str| {
        let mut step_expr = step.to_owned();
        // Terms are bounded by 31, with at most three extra terms. Use
        // the same arithmetic tree on both sides of every rewrite.
        for i in 0..((bits >> 8) & 3) {
            let op = ["+", "-", "^", "+"][(bits >> (12 + 2 * i) & 3) as usize];
            let name = if bits & (1 << (20 + i)) == 0 {
                "i"
            } else {
                "operand"
            };
            let mask = 1 + (bits >> (24 + 5 * i)) % 31;
            step_expr = format!("({step_expr}) {op} ({name} & {mask})");
        }
        match perturbation {
            Some(Perturbation::DiagnosticArgument) => {
                format!("        acc += keep({step_expr}, operand, operand + 127{args});\n")
            }
            Some(Perturbation::NestedGuard) => {
                format!("        acc += keep({step_expr}, 0, 150);\n")
            }
            Some(Perturbation::ExtraTemps) => format!(
                "        val t0 = {step_expr};\n\
             \x20       val t1 = {{ val inner = t0 + 0; inner ^ 0 }};\n\
             \x20       acc = acc + t1;\n"
            ),
            Some(Perturbation::ExtractedHelper) => {
                format!("        acc = extracted_step(acc, {step_expr});\n")
            }
            _ => format!("        acc = acc + ({step_expr});\n"),
        }
    };

    let mut out = String::with_capacity(1024);
    out.push_str("use core::cmp::{PartialEq, PartialOrd};\n");
    if matches!(
        perturbation,
        Some(Perturbation::DiagnosticArgument | Perturbation::NestedGuard)
    ) {
        out.push_str("use core::panic::panic;\nuse alloc::string::String;\n");
    }
    match kernel {
        Kernel::ScalarArith => {
            let _ = write!(
                out,
                "{extra_decls}\
                 pub fn kernel(limit: i32, operand: i32, cold: bool) -> i32 {{\n\
                 \x20   var i = 0;\n\
                 \x20   var acc = 0;\n\
                 \x20   while i < limit {{\n\
                 {cold_stmt}\
                 {}\
                 \x20       i = i + 1;\n\
                 \x20   }};\n\
                 \x20   acc\n\
                 }}\n\
                 fn main() -> i32 {{ kernel(16, {operand}, false) }}\n",
                accumulate("i * 3 + operand")
            );
        }
        Kernel::StructFields => {
            let _ = write!(
                out,
                "struct Body {{ var x: i32, var y: i32, var acc: i32 }}\n\
                 {extra_decls}\
                 pub fn kernel(limit: i32, operand: i32, cold: bool) -> i32 {{\n\
                 \x20   val body = Body {{ x: operand, y: 3, acc: 0 }};\n\
                 \x20   var i = 0;\n\
                 \x20   var acc = 0;\n\
                 \x20   while i < limit {{\n\
                 {cold_stmt}\
                 \x20       body.x = body.x + 1;\n\
                 \x20       body.y = body.y + (i & 7);\n\
                 {}\
                 \x20       body.acc = acc;\n\
                 \x20       i = i + 1;\n\
                 \x20   }};\n\
                 \x20   body.acc\n\
                 }}\n\
                 fn main() -> i32 {{ kernel(16, {operand}, false) }}\n",
                accumulate("body.x + body.y")
            );
        }
        Kernel::ArrayBufferScan => {
            let _ = write!(
                out,
                "use alloc::buffer::Buffer;\n\
                 {extra_decls}\
                 pub fn kernel(limit: i32, operand: i32, cold: bool) -> i32 {{\n\
                 \x20   val arr = [operand, operand + 1, operand + 2, operand + 3];\n\
                 \x20   val buf: Buffer<i32> = Buffer::new(4u64);\n\
                 \x20   buf.write(0u64, operand);\n\
                 \x20   buf.write(1u64, operand + 2);\n\
                 \x20   buf.write(2u64, operand + 4);\n\
                 \x20   buf.write(3u64, operand + 6);\n\
                 \x20   var i = 0;\n\
                 \x20   var acc = 0;\n\
                 \x20   while i < limit {{\n\
                 {cold_stmt}\
                 \x20       val slot = (i & 3) as u64;\n\
                 \x20       val v = arr[slot] + buf.read(slot);\n\
                 \x20       arr[slot] = arr[slot] + 1;\n\
                 {}\
                 \x20       i = i + 1;\n\
                 \x20   }};\n\
                 \x20   acc\n\
                 }}\n\
                 fn main() -> i32 {{ kernel(16, {operand}, false) }}\n",
                accumulate("v")
            );
        }
        Kernel::InlineHelper => {
            let _ = write!(
                out,
                "fn mix(a: i32, b: i32) -> i32 {{ a * 3 + b }}\n\
                 fn step_vec(i: i32, operand: i32) -> i32 {{ mix(i, operand) + 1 }}\n\
                 {extra_decls}\
                 pub fn kernel(limit: i32, operand: i32, cold: bool) -> i32 {{\n\
                 \x20   var i = 0;\n\
                 \x20   var acc = 0;\n\
                 \x20   while i < limit {{\n\
                 {cold_stmt}\
                 {}\
                 \x20       i = i + 1;\n\
                 \x20   }};\n\
                 \x20   acc\n\
                 }}\n\
                 fn main() -> i32 {{ kernel(16, {operand}, false) }}\n",
                accumulate("step_vec(i, operand)")
            );
        }
        Kernel::GenericSpec => {
            let _ = write!(
                out,
                "struct Tag {{ val id: i32 }}\n\
                 fn fold_spec<T>(acc: i32, i: i32, operand: i32) -> i32 {{\n\
                 \x20   acc + i * 2 + operand\n\
                 }}\n\
                 {extra_decls}\
                 pub fn kernel(limit: i32, operand: i32, cold: bool) -> i32 {{\n\
                 \x20   var i = 0;\n\
                 \x20   var acc = 0;\n\
                 \x20   while i < limit {{\n\
                 {cold_stmt}\
                 \x20       val next = fold_spec::<Tag>(0, i, operand);\n\
                 {}\
                 \x20       i = i + 1;\n\
                 \x20   }};\n\
                 \x20   acc\n\
                 }}\n\
                 fn main() -> i32 {{ kernel(16, {operand}, false) }}\n",
                accumulate("next")
            );
        }
        Kernel::EnumMatch => {
            let _ = write!(
                out,
                "enum Mode {{ Idle, Active(i32), Boost(i32, i32) }}\n\
                 {extra_decls}\
                 pub fn kernel(limit: i32, operand: i32, cold: bool) -> i32 {{\n\
                 \x20   val m0 = Mode::Idle;\n\
                 \x20   val m1 = Mode::Active(operand);\n\
                 \x20   val m2 = Mode::Boost(operand, 5);\n\
                 \x20   var i = 0;\n\
                 \x20   var acc = 0;\n\
                 \x20   while i < limit {{\n\
                 {cold_stmt}\
                 \x20       val picked = if (i & 3) == 0 {{ m0 }} else if (i & 1) == 0 {{ m1 }} else {{ m2 }};\n\
                 \x20       val delta = match picked {{\n\
                 \x20           Mode::Idle => 1,\n\
                 \x20           Mode::Active(x) => x + i,\n\
                 \x20           Mode::Boost(x, y) => x + y + i,\n\
                 \x20       }};\n\
                 {}\
                 \x20       i = i + 1;\n\
                 \x20   }};\n\
                 \x20   acc\n\
                 }}\n\
                 fn main() -> i32 {{ kernel(16, {operand}, false) }}\n",
                accumulate("delta")
            );
        }
    }
    out
}

type Work = [[InvocationWork; SIZES.len()]; PHASES.len()];

struct KernelProgram {
    vm: Program,
    jit: Program,
}

impl KernelProgram {
    fn new(source: &str, cancel: &CancellationToken) -> Self {
        Self::from_product(compile(source, cancel), cancel)
    }

    fn from_product(product: VerifiedCompactProgram, cancel: &CancellationToken) -> Self {
        Self {
            vm: link(reseal(&product, cancel), Route::Vm, cancel).expect("link kernel VM"),
            jit: link(product, Route::Jit, cancel).expect("link kernel JIT"),
        }
    }

    fn reference(&self, operand: i32, cancel: &CancellationToken) -> [Run; 3] {
        SIZES.map(|n| {
            let [run] = kernel_calls(&self.vm, (n, operand, false), cancel);
            assert!(
                matches!(run.outcome, Outcome::Return(_)),
                "kernel VM {n}: {:?}",
                run.outcome
            );
            run
        })
    }

    fn measure(
        &self,
        case: &str,
        operand: i32,
        expected: &[Run; 3],
        cancel: &CancellationToken,
    ) -> Work {
        let by_size = array::from_fn::<_, 3, _>(|i| {
            sample(
                &self.jit,
                (SIZES[i], operand, false),
                &expected[i],
                case,
                cancel,
            )
            .map(|r| r.work)
        });
        array::from_fn(|phase| by_size.map(|runs| runs[phase]))
    }
}

fn verify_rewrite(case: &str, base: &[Run; 3], variant: &[Run; 3]) {
    for (size, (a, b)) in SIZES.into_iter().zip(base.iter().zip(variant)) {
        assert!(
            a.equivalent(b),
            "JIT-CLIFF invalid rewrite {case} n={size} {:?} vs {:?}",
            a.outcome,
            b.outcome
        );
    }
}

/// These kernels have fixed setup and no transfers or allocations in the
/// hot loop. Check the base independently so a shared regression cannot
/// disappear in the difference. A late step is as relevant as steady growth.
fn assert_flat(case: &str, work: &Work) {
    for (phase, row) in PHASES.into_iter().zip(work) {
        for (index, (name, first)) in counters(row[0]).into_iter().enumerate() {
            let values = row.map(|run| counters(run)[index].1);
            assert_eq!(
                values, [first; 3],
                "JIT-CLIFF {case} {phase} {name} sizes={SIZES:?} work={values:?}"
            );
        }
    }
}

fn check_taken(program: &KernelProgram, operand: i32, case: &str, cancel: &CancellationToken) {
    let args = (SIZES[0], operand, true);
    let [expected] = kernel_calls(&program.vm, args, cancel);
    let [actual] = kernel_calls(&program.jit, args, cancel);
    assert!(
        matches!(expected.outcome, Outcome::Return(_))
            && actual.actual_native
            && actual.events["vm"] == 0
            && expected.equivalent(&actual),
        "JIT-CLIFF taken {case} {}",
        actual.events
    );
    assert!(
        actual.work.allocations >= args.0 as usize,
        "missing cold construction {case}"
    );
}

/// Compare each kernel against the same workload with one rewrite.
pub fn run_seed(seed: u64) -> CliffReport {
    matrix(seed, |_, _, _| {})
}

fn matrix(seed: u64, mut record: impl FnMut(&str, &str, &Work)) -> CliffReport {
    let cancel = CancellationToken::default();
    let operand = ((seed % 19) as i32) + 1;
    let mut report = CliffReport::default();

    for kernel in Kernel::ALL {
        let source = kernel_source(kernel, seed, operand, None);
        let product = compile(&source, &cancel);
        let unoptimized = matches!(kernel, Kernel::InlineHelper | Kernel::GenericSpec).then(|| {
            link(reseal(&product, &cancel), Route::Unoptimized, &cancel).expect("link unoptimized")
        });
        let program = KernelProgram::from_product(product, &cancel);
        let case = format!("seed={seed}/{}", kernel.name());
        let expected = program.reference(operand, &cancel);
        let base = program.measure(&case, operand, &expected, &cancel);
        assert_flat(&case, &base);
        record(&case, &source, &base);
        report.jit_runs += 4 * SIZES.len() as u64;
        if let Some(unopt) = unoptimized {
            let [control] = kernel_calls(&unopt, (SIZES[1], operand, false), &cancel);
            assert!(
                control.actual_native
                    && control.events["vm"] == 0
                    && expected[1].equivalent(&control)
            );
            assert!(
                base[0][1].private_entries < control.work.private_entries,
                "JIT-CLIFF inline witness {case}"
            );
            report.inline_witnesses += 1;
            report.jit_runs += 1;
        }
        for perturbation in Perturbation::ALL {
            let case = format!("{case}/{}", perturbation.name());
            let changed = kernel_source(kernel, seed, operand, Some(perturbation));
            let program = KernelProgram::new(&changed, &cancel);
            let vm = program.reference(operand, &cancel);
            verify_rewrite(&case, &expected, &vm);
            let work = program.measure(&case, operand, &vm, &cancel);
            assert_flat(&case, &work);
            report.jit_runs += 4 * SIZES.len() as u64;
            if matches!(
                perturbation,
                Perturbation::ColdFormat | Perturbation::ColdFuture
            ) {
                check_taken(&program, operand, &case, &cancel);
                for (a, b) in base.iter().flatten().zip(work.iter().flatten()) {
                    assert_eq!(
                        (a.helpers, a.allocations, a.collections),
                        (b.helpers, b.allocations, b.collections),
                        "JIT-CLIFF untaken {case}"
                    );
                }
                report.taken_checks += 1;
                report.jit_runs += 1;
            }
            record(&case, &changed, &work);
            report.pairs_checked += 1;
        }
    }
    report
}
