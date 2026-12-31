use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::word::{Opcode, ResultSlot};
use kagari_core_source::include_foundation;
use kagari_exec::abi::native_call::EXECUTION_CANCELLATION;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use std::sync::Arc;

use crate::{
    api::compact_fixture::{compile_fixture, foundation, stripped_product},
    code::tests::patch,
    heap::{GcHeap, GcSlot, storage::ShortLiteral},
    native::binding::{NativeInvoker, PreparedNativeResult, PreparedRefResult},
    vm::{
        Argument, Fault, RuntimeLimits, Value, Vm,
        publication::SharedProgram,
        scratch::Registers,
        tests::{function, link_core_fixture},
    },
};

#[test]
fn sealed_slice_consumes_only_admitted_windows_and_commits_after_success() {
    let cancel = CancellationToken::default();
    let file = SourceFile::new(
        "compact-kernel-string-slice.kgr",
        include_str!("../../../../tests/fixtures/compact-kernel-string-slice.kgr"),
    );
    let product = stripped_product(compile_fixture(file, None, &[], &cancel), &cancel);
    let id = function(&product, "slice_bytes").1;
    let program = link_core_fixture(product, &cancel);
    let body = program
        .revision
        .function(program.function_ref(&id).unwrap())
        .unwrap();
    let op = body
        .suffix(body.entry_pc)
        .iter()
        .find(|op| op.opcode() == Opcode::CallNative)
        .unwrap();
    let linked = program
        .revision
        .native_call(op.extension().function_target());
    let NativeInvoker::StringSlice(thunk) = linked.invoker else {
        panic!("expected sealed adapter")
    };
    let Some(ResultSlot::Ref(dst)) = op.direct_result() else {
        panic!("expected reference")
    };
    let (r, s, dst) = (op.a() as usize, op.b() as usize, dst as usize);
    let mut heap = GcHeap::new();
    let [nr, ns] = body.frame_extent(false);
    let mut banks = Registers {
        refs: &mut vec![GcSlot::NULL; nr],
        scalars: &mut vec![0; ns],
    };
    let old = ShortLiteral::lookup("x").unwrap().slot();
    let source = ShortLiteral::lookup("a").unwrap().slot();
    banks.refs[dst] = old;
    banks.refs[r] = source;
    banks.scalars[s + 1] = 1;
    let mut wrapped = linked.clone();
    let PreparedNativeResult::Ref { vtable, .. } = &mut wrapped.result else {
        unreachable!()
    };
    *vtable = Some(0);
    let mut encoded = linked.clone();
    let PreparedNativeResult::Ref { encoding, .. } = &mut encoded.result else {
        unreachable!()
    };
    *encoding = PreparedRefResult::ScalarResult { error_variants: 1 };
    // Reuse the very same record with a different installed adapter.
    let mut plain = linked.clone();
    plain.invoker = NativeInvoker::Plain(thunk);
    for (candidate, no_reentry_failure) in [
        (&plain, true),
        (&wrapped, true),
        (&encoded, true),
        (linked, false),
    ] {
        assert!(
            !banks
                .try_native(&mut heap, candidate, op, body, no_reentry_failure, &cancel)
                .unwrap()
        );
        assert_eq!((banks.refs[r], banks.refs[dst]), (source, old));
    }
    banks.scalars[s + 1] = u64::MAX;
    if EXECUTION_CANCELLATION {
        let stopped = CancellationToken::default();
        stopped.cancel();
        assert!(matches!(
            banks.try_native(&mut heap, linked, op, body, true, &stopped),
            Err(Fault::Cancelled)
        ));
        assert_eq!((banks.refs[r], banks.refs[dst]), (source, old));
    }
    assert!(matches!(
        banks.try_native(&mut heap, linked, op, body, true, &cancel),
        Err(Fault::StringSliceOutOfBounds {
            start: 0,
            end: u64::MAX
        })
    ));
    assert_eq!((banks.refs[r], banks.refs[dst]), (GcSlot::NULL, old));
    banks.refs[r] = source;
    banks.scalars[s + 1] = 1;
    assert!(
        banks
            .try_native(&mut heap, linked, op, body, true, &cancel)
            .unwrap()
    );
    assert_eq!((banks.refs[r], banks.refs[dst]), (GcSlot::NULL, source));
    assert_eq!(heap.live_bytes(), 0);
}

#[test]
fn replacing_a_slice_call_selects_the_new_installed_adapter() {
    const URI: &str = "compact-kernel-string-slice.kgr";
    const SOURCE: &str = include_str!("../../../../tests/fixtures/compact-kernel-string-slice.kgr");
    let cancel = CancellationToken::default();
    let draft = compile_fixture(SourceFile::new(URI, SOURCE), None, &[], &cancel);
    let product = stripped_product(draft, &cancel);
    let id = function(&product, "slice_bytes").1;
    let initial = link_core_fixture(product, &cancel);
    let entry = initial.bind_named(&id).unwrap();
    let shared = Arc::new(SharedProgram::new(initial));
    let mut vm = Vm::actor(shared.clone(), RuntimeLimits::default());
    let check = |vm: &mut Vm, expected: &str| {
        let Value::Ref(root) = vm
            .run_named(&entry, &[Argument::Scalar(0), Argument::Scalar(1)], &cancel)
            .unwrap()
        else {
            panic!("expected String")
        };
        let slot = vm.heap.root_slot(root.root()).unwrap();
        // SAFETY: the result remains rooted in this actor.
        assert_eq!(unsafe { vm.heap.string(slot) }.unwrap(), expected);
    };
    check(&mut vm, "a");
    let changed = SOURCE.replace(".slice(start, end)", ".trim()");
    for (from, to, expected) in [
        (SOURCE, changed.as_str(), "aé🙂z"),
        (changed.as_str(), SOURCE, "a"),
    ] {
        let next = patch::edit_with(&shared.committed(), URI, from, to, &cancel, |file| {
            let root = file.id();
            let sources = include_foundation(SourceSnapshot::single_file(file), &cancel).unwrap();
            sources
                .project_modules(
                    |file| {
                        let module = file.module_identity();
                        (file.id() == root || foundation(module, &[])).then(|| module.clone())
                    },
                    sources.packages().clone(),
                    &cancel,
                )
                .unwrap()
        });
        shared.publish(next).unwrap();
        check(&mut vm, expected);
    }
}
