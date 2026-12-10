use std::{
    any::TypeId,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{
    program::SlotType,
    word::{Opcode, Operands},
};
use kagari_exec::declarations::{
    TypeDeclaration, TypeDef, TypeDefKind,
    host::{HostReflectionPolicy, HostTypeOwnership, HostTypePolicy},
};

use kagari_types::{
    callable::Signature,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

use crate::{
    code::{
        ClosureTarget, StagedProgram,
        tests::{add_body, emit, empty_product, verify},
    },
    heap::{
        GcHeap,
        storage::native::lanes::{LaneKind, LaneValue},
    },
    host::{HostBindings, HostFault, HostStore},
    native::{
        binding::{
            NativeFault, NativeInvoker, PreparedCallback, PreparedNativeCall, PreparedNativeResult,
            storage::PreparedStorage,
        },
        generic::{PreparedCallbackSignature, PreparedGenericCall, PreparedValue},
        managed::NativeTarget,
    },
    vm::{Execution, Fault, Limits, Scratch, Vm},
};

use super::{GenericCtx, GenericOutput, PendingRoot, Scope, ValueData};

fn uninvoked<'scope>(_: &mut GenericCtx<'scope, '_>) -> Result<GenericOutput<'scope>, NativeFault> {
    panic!("test calls the checked context directly")
}

#[test]
fn child_scopes_recycle_roots_and_promotion_preserves_the_owner_credential() {
    let cancel = CancellationToken::default();
    let staged = StagedProgram::link(verify(empty_product("generic-scope")), &cancel).unwrap();
    let mut vm = Vm::dedicated(staged.image, Limits::default());
    let expected = PreparedValue {
        ty: Ty::native_object(NominalTy {
            declaration: NativeTarget::new("generic-scope", &[], "Owner").declaration(),
            arguments: vec![Ty::builtin(BuiltinType::I32)],
            associated_types: Default::default(),
        }),
        token: 0,
        storage: Some(Arc::new(PreparedStorage {
            tag: 1,
            payload: TypeId::of::<u32>(),
            lanes: Box::new([Ty::builtin(BuiltinType::I32), Ty::builtin(BuiltinType::I32)]),
            kinds: Box::new([LaneKind::I32, LaneKind::I32]),
            tokens: Box::new([1, 1]),
        })),
    };
    let prepared = PreparedGenericCall {
        invoke: uninvoked,
        params: Box::new([]),
        result: expected,
        callbacks: Box::new([]),
    };
    vm.with_execution([0, 0], &cancel, |execution| {
        let base = execution.heap.scoped_base();
        execution.with_temp_roots(|execution| {
            let mut cx = GenericCtx {
                execution,
                prepared: &prepared,
                selected: &[],
                bases: [0, 0],
                scope: Scope::new(None, None).unwrap(),
            };
            let owner = cx
                .with_temp_value(|inner| inner.alloc(42_u32).map(Some))
                .unwrap()
                .unwrap();
            assert_eq!(cx.execution.heap.scoped_base(), base + 1);
            let lane = cx.lane(&owner, 0).unwrap();
            assert!(matches!(
                cx.check_lane(&owner, lane, 1),
                Err(NativeFault::Failed(_))
            ));
            for _ in 0..32 {
                cx.with_temp_scope(|inner| {
                    let other = inner.alloc(9_u32)?;
                    assert!(matches!(
                        inner.len::<u32>(&other, lane),
                        Err(NativeFault::Failed(_))
                    ));
                    assert_eq!(inner.len::<u32>(&owner, lane)?, 0);
                    Ok(())
                })
                .unwrap();
                assert_eq!(cx.execution.heap.scoped_base(), base + 1);
            }
            let panic = catch_unwind(AssertUnwindSafe(|| {
                let _ = cx.with_exclusive::<u32>(&owner, |guarded| {
                    assert_eq!(guarded.len::<u32>(&owner, lane)?, 0);
                    let _transient = guarded.alloc(5_u32)?;
                    panic!("unwind guarded scope");
                });
            }));
            assert_eq!(
                panic.unwrap_err().downcast_ref::<&str>(),
                Some(&"unwind guarded scope"),
            );
            assert_eq!(cx.execution.heap.scoped_base(), base + 1);
            cx.with_probe::<u32>(&owner, |guarded| {
                assert!(matches!(
                    guarded.mark_structural::<u32>(&owner),
                    Err(NativeFault::Failed(_))
                ));
                assert_eq!(guarded.revision::<u32>(&owner)?, 0);
                Ok(None)
            })
            .unwrap();
            cx.mark_structural::<u32>(&owner).unwrap();
            assert_eq!(cx.revision::<u32>(&owner).unwrap(), 1);
            assert_eq!(cx.read::<u32, _>(&owner, |data| *data).unwrap(), 42);
        });
        assert_eq!(execution.heap.scoped_base(), base);
    });
}

#[test]
fn selected_reference_callbacks_survive_collection_without_leasing_external_roots() {
    let cancel = CancellationToken::default();
    let mut product = empty_product("generic-callback-roots");
    let element = Ty::builtin(BuiltinType::I32);
    let array = Ty::array(Box::new(element.clone()));
    let index = add_body(&mut product, "make_numbers", array.clone());
    let body = &mut product.functions[index];
    let identity = body.identity.clone();
    body.refs.push(SlotType::Value(array.clone()));
    body.scalars.push(SlotType::Value(element));
    body.max_out_scalars = 2;
    for (out, imm) in [(1, 3), (2, 8)] {
        emit(body, Opcode::LoadImmI, Operands::Imm { dst: 0, imm });
        emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: out, b: 0 });
    }
    emit(
        body,
        Opcode::MakeArrayScalar,
        Operands::MakeArray {
            dst: 0,
            base: 1,
            count: 2,
        },
    );
    emit(body, Opcode::ReturnRef, Operands::A { a: 0 });
    let linked = StagedProgram::link(verify(product), &cancel).unwrap();
    let target = ClosureTarget::Named(linked.function_ref(&identity).unwrap());
    let mut vm = Vm::dedicated(linked.image, Limits::default());
    vm.adopt().unwrap();
    let baseline = vm.heap.live_bytes();
    let prepared = PreparedGenericCall {
        invoke: uninvoked,
        params: Box::new([]),
        result: builtin(BuiltinType::Unit, 0),
        callbacks: Box::new([PreparedCallbackSignature {
            params: Box::new([]),
            result: PreparedValue {
                ty: array,
                token: 1,
                storage: None,
            },
        }]),
    };
    vm.with_execution([0, 0], &cancel, |execution| {
        let base = execution.heap.scoped_base();
        execution.with_temp_roots(|execution| {
            let mut cx = GenericCtx {
                execution,
                prepared: &prepared,
                selected: &[PreparedCallback::Script(target)],
                bases: [0, 0],
                scope: Scope::new(None, None).unwrap(),
            };
            let first = cx
                .with_temp_value(|inner| inner.invoke_selected(0, &[]).map(Some))
                .unwrap()
                .unwrap();
            assert_eq!(cx.execution.heap.scoped_base(), base + 1);
            cx.with_temp_scope(|inner| {
                // This unowned ballast can disappear only if the second array
                // allocation actually traces and sweeps the heap.
                inner.execution.heap.alloc_leaf(0, &[0; 128])?;
                let before = inner.execution.heap.live_bytes();
                inner.execution.heap.collect_after_next_allocation();
                let second = inner.invoke_selected(0, &[])?;
                assert!(inner.execution.heap.live_bytes() < before);
                assert_eq!(inner.execution.heap.scoped_base(), base + 2);
                for carrier in [inner.carrier(&first)?, inner.carrier(&second)?] {
                    let LaneValue::Ref(root) = carrier else {
                        panic!("expected a scoped reference");
                    };
                    let heap = &inner.execution.heap;
                    // SAFETY: both references are rooted in active scopes.
                    assert_eq!(unsafe { heap.scalars(heap.scoped_slot(root)) }?, &[3, 8]);
                }
                Ok(())
            })
            .unwrap();
            assert_eq!(cx.execution.heap.scoped_base(), base + 1);
        });
        assert_eq!(execution.heap.scoped_base(), base);
        let scratch = &execution.scratch;
        assert!(scratch.refs.is_empty());
        assert!(scratch.scalars.is_empty());
        assert!(scratch.frames.is_empty());
        assert!(scratch.images.is_empty());
    });
    // SAFETY: no execution or scoped roots remain. Both arrays must be dead.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert_eq!(vm.heap.live_bytes(), baseline);
    assert_eq!(first_lease(&mut vm.heap), first_lease(&mut GcHeap::new()));
}

fn first_lease(heap: &mut GcHeap) -> String {
    let probe = heap.alloc_leaf(0, &[]).unwrap();
    // SAFETY: probe is freshly allocated and no collection intervenes.
    let root = unsafe { heap.root(probe) }.unwrap();
    // Compare opaque identities on fresh slabs rather than parsing Root's debug
    // representation. Even a released lease advances the first slot's generation.
    format!("{root:?}")
}

#[test]
fn generic_admission_rejects_a_noncanonical_scalar_in_the_outgoing_bank() {
    let cancel = CancellationToken::default();
    let staged = StagedProgram::link(verify(empty_product("generic-scalar")), &cancel).unwrap();
    let mut vm = Vm::dedicated(staged.image, Limits::default());
    let prepared = Arc::new(PreparedGenericCall {
        invoke: uninvoked,
        params: Box::new([builtin(BuiltinType::Bool, 0)]),
        result: builtin(BuiltinType::Unit, 1),
        callbacks: Box::new([]),
    });
    let linked = PreparedNativeCall {
        invoker: NativeInvoker::Generic(Arc::clone(&prepared)),
        selected: Box::new([]),
        signature: Signature {
            params: vec![prepared.params[0].ty.clone()],
            result: prepared.result.ty.clone(),
        },
        argument_counts: [0, 1],
        result: PreparedNativeResult::Unit,
    };
    vm.with_execution([0, 1], &cancel, |execution| {
        // Bypass ordinary entry ingress to model a malformed staged Bool. The
        // provider never reads this argument and must not run in the first place.
        execution.scratch.scalars.push(2);
        let result = execution.with_temp_roots(|execution| {
            execution.invoke_generic(&linked, &prepared, [0, 0], None)
        });
        assert!(matches!(
            result,
            Err(Fault::Native(NativeFault::InvalidScalar))
        ));
    });
}

fn builtin(ty: BuiltinType, token: u32) -> PreparedValue {
    PreparedValue {
        ty: Ty::builtin(ty),
        token,
        storage: None,
    }
}

#[test]
fn reference_lane_rejects_a_scoped_host_reachable_through_an_opaque_owner() {
    let cancel = CancellationToken::default();
    let staged = StagedProgram::link(verify(empty_product("generic-host")), &cancel).unwrap();
    let mut vm = Vm::dedicated(staged.image, Limits::default());
    let mut bindings = HostBindings::default();
    let module = DefinitionId::root(ModuleIdentity::single_file("generic-host")).unwrap();
    let decl = module
        .child(DefinitionKind::HostType, "Borrowed", 0)
        .unwrap();
    let schema = bindings
        .install_type::<i32>(TypeDeclaration {
            declaration: decl,
            definition: TypeDef {
                name: "Borrowed".into(),
                kind: TypeDefKind::Host(HostTypePolicy {
                    ownership: HostTypeOwnership::HostRoot,
                    reflection: HostReflectionPolicy::Hidden,
                }),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
        })
        .unwrap();
    let element = Ty::structure(NominalTy {
        declaration: module.child(DefinitionKind::Struct, "Opaque", 0).unwrap(),
        arguments: vec![],
        associated_types: Default::default(),
    });
    let prepared = PreparedGenericCall {
        invoke: uninvoked,
        params: Box::new([]),
        result: PreparedValue {
            ty: Ty::native_object(NominalTy {
                declaration: NativeTarget::new("generic-host", &[], "Owner").declaration(),
                arguments: vec![element.clone()],
                associated_types: Default::default(),
            }),
            token: 0,
            storage: Some(Arc::new(PreparedStorage {
                tag: 1,
                payload: TypeId::of::<()>(),
                lanes: Box::new([element]),
                kinds: Box::new([LaneKind::Ref]),
                tokens: Box::new([1]),
            })),
        },
        callbacks: Box::new([]),
    };
    let mut host = HostStore::new(&bindings);
    host.scope_host(&schema, &mut 17_i32, |access, scoped| {
        let handle = access.admit_scoped(&scoped, schema.ty()).unwrap();
        let mut scratch = Scratch::default();
        let mut execution = Execution {
            image: &vm.active, scratch: &mut scratch, heap: &mut vm.heap,
            statics: &mut vm.statics, limits: vm.limits, cancel: &cancel,
            host: Some(access), tasks: None, before_instruction: None,
        };
        execution.with_temp_roots(|execution| {
            let mut cx = GenericCtx {
                execution, prepared: &prepared, selected: &[], bases: [0, 0],
                scope: Scope::new(None, None).unwrap(),
            };
            let owner = cx.alloc(()).unwrap();
            let lane = cx.lane(&owner, 0).unwrap();
            cx.resize::<()>(&owner, &[(lane, 1)]).unwrap();
            let mut root = PendingRoot::new(cx.execution, true).unwrap();
            let proxy = root.execution.heap.alloc_host_handle(handle).unwrap();
            // SAFETY: the proxy is live in this heap and neither allocation nor
            // publication collects. An opaque traced aggregate (not a tuple) is
            // sufficient to exercise retention independently of storage shape.
            let opaque = unsafe { root.execution.heap.alloc(0, &[proxy], &[]) }.unwrap();
            root.set(opaque);
            let index = root.keep();
            drop(root);
            assert!(cx.execution.reject_host_storage(&[opaque]).is_ok());
            let value = cx.mint(ValueData { token: 1, carrier: LaneValue::Ref(index), storage: None });
            assert!(matches!(
                cx.push::<()>(&owner, lane, &value),
                Err(NativeFault::Execution(error)) if matches!(error.fault, Fault::Host(HostFault::ScopedRetention))
            ));
            assert_eq!(cx.len::<()>(&owner, lane).unwrap(), 0);
        });
    }).unwrap();
}
