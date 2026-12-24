use super::{Kernel, KernelProgram, Perturbation, assert_flat, kernel_source, verify_rewrite};
use crate::{
    differential::compile,
    execution::{Route, kernel_calls, link, reseal},
};
use kagari_base::cancellation::CancellationToken;

#[test]
fn repeated_literal_reads_attach_once_per_private_frame() {
    let cancel = CancellationToken::default();
    let source = include_str!("../../tests/fixtures/jit_cliff/literal_loop.kgr");
    let program = KernelProgram::new(source, &cancel);
    for n in [16, 256] {
        let args = (n, 2, false);
        let [expected] = kernel_calls(&program.vm, args, &cancel);
        let [first, warm] = kernel_calls(&program.jit, args, &cancel);
        for run in [&first, &warm] {
            assert!(
                run.actual_native && run.equivalent(&expected),
                "{:?}",
                run.events
            );
        }
        let w = warm.work;
        assert_eq!(
            (w.runtime_entries, w.private_entries, w.helpers),
            (1, 3, 3),
            "{w:?}"
        );
    }
}

#[test]
#[should_panic(expected = "JIT-CLIFF invalid rewrite control n=16")]
fn reject_a_changed_result_before_work_comparison() {
    let cancel = CancellationToken::default();
    let source = kernel_source(Kernel::ScalarArith, 0, 1, None);
    let different = source.replace("i * 3 + operand", "i * 3 - operand");
    let reference = KernelProgram::new(&source, &cancel).reference(1, &cancel);
    let changed = KernelProgram::new(&different, &cancel).reference(1, &cancel);
    verify_rewrite("control", &reference, &changed);
}

#[test]
#[should_panic(expected = "JIT-CLIFF unoptimized first private-entry")]
fn equivalent_native_calls_can_still_lose_inlining() {
    let cancel = CancellationToken::default();
    let base = kernel_source(Kernel::ScalarArith, 0, 1, None);
    let variant = kernel_source(
        Kernel::ScalarArith,
        0,
        1,
        Some(Perturbation::ExtractedHelper),
    );
    let expected = KernelProgram::new(&base, &cancel).reference(1, &cancel);
    let product = compile(&variant, &cancel);
    let control = KernelProgram {
        vm: link(reseal(&product, &cancel), Route::Vm, &cancel).unwrap(),
        jit: link(product, Route::Unoptimized, &cancel).unwrap(),
    };
    let changed = control.reference(1, &cancel);
    verify_rewrite("unoptimized", &expected, &changed);
    let work = control.measure("unoptimized", 1, &changed, &cancel);
    assert_flat("unoptimized", &work);
}
