//! Manual ownership/allocation probes; no elapsed-time or RSS attribution.
use super::*;
#[cfg(test)]
use crate::test_support::bytecode::load_bytecode;
use crate::{
    diagnostics::allocations::{self, Counts},
    frame::types::arguments::TypeArgument,
    module::{StructLayoutRef, retention::RetentionOrigin},
};
use kagari_bytecode::instruction::StructId;
use kagari_types::ty::{Ty, TyKind};
use std::slice;

#[derive(Clone, Copy, Debug)]
enum Retain {
    None,
    Layout,
    Type,
    Native,
}

enum Holder {
    None,
    Layout(StructLayoutRef),
    Type(TypeArgument),
    Native(InstalledNativeFunction),
}

#[derive(Debug)]
struct ProvenanceResult {
    modules_registered: usize,
    payloads_alive: usize,
    after_retirement: Counts,
    after_holders: Counts,
}

fn provenance_lifecycle(
    input: &BytecodeProgram,
    count: usize,
    retain: Retain,
) -> (ProvenanceResult, Counts) {
    allocations::measure(|| {
        let mut runtime = runtime();
        let current_program = load_bytecode(&mut runtime, "provenance", input.clone()).unwrap();
        let mut current = runtime.select_program(&current_program).unwrap();
        let mut holders = Vec::with_capacity(count);
        let mut graphs = Vec::with_capacity(count);
        let mut keys = Vec::with_capacity(count);
        let mut native_owners = Vec::with_capacity(count);
        for _ in 0..count {
            keys.push(current.key());
            graphs.push(
                current
                    .verified_program()
                    .modules()
                    .iter()
                    .map(Arc::downgrade)
                    .collect::<Vec<_>>(),
            );
            let holder = match retain {
                Retain::None => Holder::None,
                Retain::Layout => Holder::Layout(current.struct_layout(StructId::new(0)).unwrap()),
                Retain::Type => {
                    let nominal = Ty::structure(NominalTy {
                        declaration: current.bytecode.structures[0].declaration.clone(),
                        arguments: vec![],
                        associated_types: Default::default(),
                    });
                    Holder::Type(
                        runtime
                            .resolve_type_arguments(&current, slice::from_ref(&nominal))
                            .unwrap()
                            .remove(0),
                    )
                }
                Retain::Native => {
                    let product = product(execute, Arc::default());
                    native_owners.push(Arc::downgrade(&product.owner));
                    // SAFETY: fixed fixture code implements this exact Unit body and ABI.
                    let installed = unsafe {
                        runtime.install_native_function(&current, product, RetentionOrigin::Current)
                    }
                    .unwrap();
                    assert_unit(&mut runtime, &installed);
                    Holder::Native(installed)
                }
            };
            holders.push(holder);
            let candidate = runtime
                .stage_reload_program(&current_program, None, input.clone())
                .unwrap();
            runtime.publish_staged_reload(candidate).unwrap();
            current = runtime.select_program(&current_program).unwrap();
        }
        runtime.collect_garbage().unwrap();
        let modules_registered = keys
            .iter()
            .filter(|key| runtime.modules().loaded(**key).is_some())
            .count();
        let payloads_alive = graphs
            .iter()
            .flatten()
            .filter(|weak| weak.upgrade().is_some())
            .count();
        assert_eq!(
            modules_registered,
            if matches!(retain, Retain::Native) {
                count
            } else {
                0
            }
        );
        assert_eq!(
            payloads_alive,
            if matches!(retain, Retain::None) {
                0
            } else {
                count
            }
        );
        let after_retirement = allocations::current().unwrap();
        for holder in &holders {
            match holder {
                Holder::None => {}
                Holder::Layout(layout) => {
                    assert!(layout.layout().fields.is_empty());
                    assert!(runtime.validate_executable_module(layout.module()).is_err());
                }
                Holder::Type(argument) => {
                    let TyKind::Struct(nominal) = argument.ty().kind() else {
                        panic!("nominal argument")
                    };
                    assert_eq!(nominal.declaration.name(), Some("Record"));
                }
                Holder::Native(installed) => {
                    // Retaining executable backing does not pin ordinary call selection.
                    let failure = runtime.invoke_native_function(installed).unwrap_err();
                    let BackendInvocationError::RuntimeFailure(error) = failure.error else {
                        panic!("stale native product must fail checked target admission")
                    };
                    assert_eq!(error.kind(), RuntimeErrorKind::ModuleValidation);
                    assert_eq!(
                        error.to_string(),
                        "module validation failed: installed native product does not match the current call target"
                    );
                }
            }
        }
        drop(holders);
        runtime.collect_garbage().unwrap();
        assert!(
            keys.iter()
                .all(|key| runtime.modules().loaded(*key).is_none())
        );
        assert!(graphs.iter().flatten().all(|weak| weak.upgrade().is_none()));
        assert!(native_owners.iter().all(|weak| weak.upgrade().is_none()));
        let after_holders = allocations::current().unwrap();
        drop((graphs, keys, native_owners, current, runtime));
        ProvenanceResult {
            modules_registered,
            payloads_alive,
            after_retirement,
            after_holders,
        }
    })
}

#[test]
#[ignore = "manual RL03 type/code ownership matrix; release, --nocapture"]
fn type_only_provenance_retention_probe() {
    let input = program_with_record("Record");
    for count in [1, 16, 128] {
        for retain in [Retain::None, Retain::Layout, Retain::Type, Retain::Native] {
            let (result, total) = provenance_lifecycle(&input, count, retain);
            assert_eq!(
                total.net_bytes, 0,
                "all runtime/type/callable owners dropped"
            );
            println!(
                "RL03_PROVENANCE count={count} retain={retain:?} registered={} payloads={} after_retirement={:?} after_holders={:?} total={total:?}",
                result.modules_registered,
                result.payloads_alive,
                result.after_retirement,
                result.after_holders
            );
        }
    }
}
