use std::sync::Arc;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::verify::VerifiedCompactProgram;
use kagari_compiler::{
    bytecode::compact_emit,
    source::{
        admission::CheckedCompilation, lower::instances::MirLoweringOptions, program::lower_program,
    },
};
use kagari_core_source::include_foundation;
use kagari_exec::ids::FunctionRef;
use kagari_mir::passes::OptLevel;
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::{scalar::BuiltinType, ty::Ty};

use crate::{
    code::{Bindings, NamedEntry, Published},
    compact::jit::{JitMode, JitPreparationConfig},
    task::Completion,
    vm::{
        Argument, Value, Vm,
        driver::join::{ColdJoin, JoinHandle},
        tests::{core_native, function},
    },
};

use super::BranchIdentityShim;

pub(super) fn program() -> (Published, FunctionRef) {
    let cancel = CancellationToken::default();
    let file = Arc::new(SourceFile::new(
        "scheduler-jit.kgr",
        include_str!("../../../../tests/fixtures/compact-kernel-scheduler-jit.kgr"),
    ));
    let root = file.id();
    let sources = include_foundation(SourceSnapshot::single_file(file), &cancel).unwrap();
    let checked = SemanticDb::default()
        .snapshot(sources, &cancel)
        .unwrap()
        .check_program(root, &cancel)
        .unwrap();
    let input = CheckedCompilation::from_program(&checked, &cancel).unwrap();
    let mir = lower_program(&input, &MirLoweringOptions::default()).unwrap();
    let verified = VerifiedCompactProgram::new(
        compact_emit::emit_with_level(&mir, OptLevel::None, &cancel).unwrap(),
        &cancel,
    )
    .unwrap();
    let (identity, _) = function(&verified, "identity");
    let jit = JitPreparationConfig::new(
        JitMode::Eager,
        Arc::new(BranchIdentityShim(identity)),
        false,
    );
    let staged = Published::link_initial(
        verified,
        Bindings {
            native: Some(Arc::new(core_native(&cancel))),
            ..Bindings::default()
        },
        &jit,
        &cancel,
    )
    .unwrap();
    (staged, identity)
}

pub(super) fn start_pair(vm: &mut Vm, factory: &NamedEntry) -> (JoinHandle, [Completion; 2]) {
    let cancel = CancellationToken::default();
    let [(left, a), (right, b)] = [17, 25].map(|seed| {
        let (pending, complete) = vm.pending_future(Ty::builtin(BuiltinType::I32)).unwrap();
        let Value::Ref(future) = vm
            .run_named(
                factory,
                &[Argument::Ref(&pending), Argument::Scalar(seed)],
                &cancel,
            )
            .unwrap()
        else {
            panic!("expected a cold branch");
        };
        (future, complete)
    });
    let joined = vm.start_join(ColdJoin::new([&left, &right])).unwrap();
    (joined, [a, b])
}
