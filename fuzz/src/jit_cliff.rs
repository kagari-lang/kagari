//! Multi-kernel metamorphic JIT cliff detector (`verify cliff`).
//!
//! Exercises realistic hot kernels (scalar arithmetic, struct fields, array/Buffer scans,
//! inline leaf helpers, monomorphized generics, payload `enum match`) under semantic-preserving
//! perturbations across `SIZES = [16, 64, 256]`, catching VM fallbacks, helper slow-paths,
//! inlining cliffs, and allocation cliffs using deterministic zero-noise counters.

use std::fmt::Write as _;

use kagari_base::cancellation::CancellationToken;
use kagari_runtime::compact::jit::InvocationWork;

use crate::{
    differential::compile,
    execution::{Route, link, reseal, run_i32_call},
};

const SIZES: [i32; 3] = [16, 64, 256];

#[derive(Clone, Copy, Debug)]
pub enum Kernel {
    ScalarArith,
    StructFields,
    ArrayBufferScan,
    InlineHelper,
    GenericSpec,
    EnumMatch,
}

impl Kernel {
    pub const ALL: [Self; 6] = [
        Self::ScalarArith,
        Self::StructFields,
        Self::ArrayBufferScan,
        Self::InlineHelper,
        Self::GenericSpec,
        Self::EnumMatch,
    ];

    pub fn name(self) -> &'static str {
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
pub enum Perturbation {
    UnusedDecls,
    ColdScalarBranch,
    ColdAllocBranch,
    ColdFormat,
    ColdFuture,
    ExtraTemps,
    ExtractedHelper,
}

impl Perturbation {
    pub const ALL: [Self; 7] = [
        Self::UnusedDecls,
        Self::ColdScalarBranch,
        Self::ColdAllocBranch,
        Self::ColdFormat,
        Self::ColdFuture,
        Self::ExtraTemps,
        Self::ExtractedHelper,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::UnusedDecls => "unused-decls",
            Self::ColdScalarBranch => "cold-scalar-branch",
            Self::ColdFormat => "cold-string-interp",
            Self::ColdFuture => "cold-future",
            Self::ColdAllocBranch => "cold-alloc-branch",
            Self::ExtraTemps => "extra-temps",
            Self::ExtractedHelper => "extracted-helper",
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

fn kernel_source(kernel: Kernel, operand: i32, perturbation: Option<Perturbation>) -> String {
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

    let accumulate = |step_expr: &str| match perturbation {
        Some(Perturbation::ExtraTemps) => format!(
            "        val t0 = {step_expr};\n\
             \x20       val t1 = {{ val inner = t0 + 0; inner ^ 0 }};\n\
             \x20       acc = acc + t1;\n"
        ),
        Some(Perturbation::ExtractedHelper) => {
            format!("        acc = extracted_step(acc, {step_expr});\n")
        }
        _ => format!("        acc = acc + ({step_expr});\n"),
    };

    let mut out = String::with_capacity(1024);
    out.push_str("use core::cmp::{PartialEq, PartialOrd};\n");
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

fn assert_no_cliff(
    label: &str,
    kernel: Kernel,
    perturbation: Perturbation,
    metrics: &[(InvocationWork, InvocationWork); 3],
) {
    let counters = |w: InvocationWork| {
        [
            ("runtime-entry", w.runtime_entries),
            ("private-entry", w.private_entries),
            ("helper", w.helpers as u64),
            ("native-call", w.native_calls as u64),
            ("native-leaf", w.leaves as u64),
            ("allocation", w.allocations as u64),
            ("allocated-byte", w.allocated_bytes as u64),
            ("collection", w.collections as u64),
        ]
    };

    for (idx, (name, _)) in counters(metrics[0].0).into_iter().enumerate() {
        let base_vals = metrics.map(|(b, _)| counters(b)[idx].1);
        let changed_vals = metrics.map(|(_, c)| counters(c)[idx].1);
        let excess = [0, 1, 2].map(|s| changed_vals[s].saturating_sub(base_vals[s]));

        // 1. Hot-loop invariants on BOTH baseline and perturbed:
        //    no counter (except `helpers` on ArrayBufferScan if buffer read/write uses a runtime helper)
        //    should grow linearly with N unless baseline already does, and perturbed MUST NEVER
        //    add N-dependent growth over baseline!
        let excess_growing = excess[0] < excess[1] && excess[1] < excess[2];
        assert!(
            !excess_growing,
            "JIT-CLIFF {label} ({} + {}): `{name}` grew linearly with N={SIZES:?} after perturbation! base={base_vals:?} changed={changed_vals:?} excess={excess:?}",
            kernel.name(),
            perturbation.name()
        );

        // 2. Zero-allocation guarantee inside all 6 hot loops:
        //    allocations/bytes/collections must be constant (independent of loop size N)!
        if matches!(name, "allocation" | "allocated-byte" | "collection") {
            let base_grows = base_vals[0] < base_vals[1] && base_vals[1] < base_vals[2];
            let changed_grows =
                changed_vals[0] < changed_vals[1] && changed_vals[1] < changed_vals[2];
            assert!(
                !base_grows && !changed_grows,
                "JIT-CLIFF {label} ({} + {}): `{name}` grew with loop size N={SIZES:?}! base={base_vals:?} changed={changed_vals:?}",
                kernel.name(),
                perturbation.name()
            );
        }

        // 3. Inlining cliff check: `private_entries` must not grow linearly with N on Optimized JIT
        //    for InlineHelper / GenericSpec / ExtractedHelper!
        if name == "private-entry" {
            let changed_grows =
                changed_vals[0] < changed_vals[1] && changed_vals[1] < changed_vals[2];
            assert!(
                !changed_grows,
                "JIT-CLIFF {label} ({} + {}): inlining cliff — `private_entries` grew with N={SIZES:?}! base={base_vals:?} changed={changed_vals:?}",
                kernel.name(),
                perturbation.name()
            );
        }
    }
}

/// Compare every kernel against each perturbation with the same operand.
pub fn run_seed(seed: u64) -> CliffReport {
    let cancel = CancellationToken::default();
    let operand = ((seed % 19) as i32) + 1;
    let mut report = CliffReport::default();

    for kernel in Kernel::ALL {
        let base_src = kernel_source(kernel, operand, None);
        let base_prod = compile(&base_src, &cancel);
        let base_vm = link(reseal(&base_prod, &cancel), Route::Vm, &cancel).expect("link base VM");
        let base_jit =
            link(reseal(&base_prod, &cancel), Route::Jit, &cancel).unwrap_or_else(|err| {
                panic!("JIT-CLIFF baseline {} rejected JIT: {err}", kernel.name())
            });

        // Verify Opt JIT strictly reduces or matches Unopt JIT private_entries on InlineHelper / GenericSpec.
        if matches!(kernel, Kernel::InlineHelper | Kernel::GenericSpec) {
            let unopt = link(reseal(&base_prod, &cancel), Route::Unoptimized, &cancel)
                .expect("link unopt JIT");
            let opt_run = run_i32_call(&base_jit, "kernel", (64, operand, false), &cancel);
            let unopt_run = run_i32_call(&unopt, "kernel", (64, operand, false), &cancel);
            assert!(
                opt_run.actual_native && unopt_run.actual_native,
                "JIT-CLIFF {} opt/unopt native check",
                kernel.name()
            );
            assert!(
                opt_run.work.private_entries < unopt_run.work.private_entries,
                "JIT-CLIFF {}: Opt JIT did not inline relative to Unopt JIT (opt={} unopt={})",
                kernel.name(),
                opt_run.work.private_entries,
                unopt_run.work.private_entries
            );
            report.inline_witnesses += 1;
            report.jit_runs += 2;
        }

        for perturbation in Perturbation::ALL {
            let changed_src = kernel_source(kernel, operand, Some(perturbation));
            let changed_prod = compile(&changed_src, &cancel);
            let changed_vm =
                link(reseal(&changed_prod, &cancel), Route::Vm, &cancel).expect("link changed VM");
            let changed_jit = link(changed_prod, Route::Jit, &cancel).unwrap_or_else(|err| {
                panic!(
                    "JIT-CLIFF {} + {} rejected JIT: {err}",
                    kernel.name(),
                    perturbation.name()
                )
            });

            if matches!(
                perturbation,
                Perturbation::ColdFormat | Perturbation::ColdFuture
            ) {
                let args = (16, operand, true);
                let expected = run_i32_call(&changed_vm, "kernel", args, &cancel);
                let actual = run_i32_call(&changed_jit, "kernel", args, &cancel);
                assert!(
                    actual.actual_native
                        && actual.events["vm"] == 0
                        && expected.equivalent(&actual),
                    "JIT-CLIFF taken {kernel:?} + {perturbation:?} {:?}",
                    actual.events
                );
                assert!(
                    actual.work.allocations >= args.0 as usize,
                    "missing cold construction {kernel:?} + {perturbation:?}"
                );
                report.taken_checks += 1;
                report.jit_runs += 1;
            }

            let metrics = SIZES.map(|size| {
                let args = (size, operand, false);
                let expected = run_i32_call(&base_vm, "kernel", args, &cancel);
                let vm_changed = run_i32_call(&changed_vm, "kernel", args, &cancel);
                assert!(
                    expected.equivalent(&vm_changed),
                    "JIT-CLIFF invalid perturbation {} + {} at size={size}",
                    kernel.name(),
                    perturbation.name()
                );

                let measure = |prog, tag: &str| {
                    let warm = run_i32_call(prog, "kernel", args, &cancel);
                    let actual = run_i32_call(prog, "kernel", args, &cancel);
                    assert!(
                        actual.actual_native && actual.events["vm"] == 0,
                        "JIT-CLIFF VM fallback on {} + {} ({tag}) size={size}: events={}",
                        kernel.name(),
                        perturbation.name(),
                        actual.events
                    );
                    assert!(
                        expected.equivalent(&actual),
                        "JIT-CLIFF VM/JIT divergence on {} + {} ({tag}) size={size}",
                        kernel.name(),
                        perturbation.name()
                    );
                    assert_eq!(
                        warm.work,
                        actual.work,
                        "JIT-CLIFF counter drift on {} + {} ({tag}) size={size}",
                        kernel.name(),
                        perturbation.name()
                    );
                    actual.work
                };

                let base_w = measure(&base_jit, "base");
                let changed_w = measure(&changed_jit, "perturbed");
                if matches!(
                    perturbation,
                    Perturbation::ColdFormat | Perturbation::ColdFuture
                ) {
                    assert_eq!(
                        (
                            changed_w.helpers,
                            changed_w.allocations,
                            changed_w.collections
                        ),
                        (base_w.helpers, base_w.allocations, base_w.collections),
                        "JIT-CLIFF untaken {kernel:?} + {perturbation:?} size={size}"
                    );
                }
                report.jit_runs += 4;
                (base_w, changed_w)
            });

            assert_no_cliff("seed", kernel, perturbation, &metrics);
            report.pairs_checked += 1;
        }
    }

    report
}
