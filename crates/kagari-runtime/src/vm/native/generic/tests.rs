use std::{
    any::TypeId,
    mem::size_of,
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
use kagari_exec::{
    declarations::{
        TypeDeclaration, TypeDef, TypeDefKind,
        host::{HostReflectionPolicy, HostTypeOwnership, HostTypePolicy},
    },
    exec_types::named::NamedContract,
    ids::FunctionRef,
};

use kagari_types::{
    callable::Signature,
    declaration::Param,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
};

use crate::{
    code::{
        ClosureTarget, StagedProgram,
        tests::{add_body, emit, empty_product, verify},
    },
    heap::{
        GcError, GcHeap,
        callables::Callable,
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

use super::{GenericCtx, GenericOutput, GenericValue, PendingRoot, Scope, ValueData};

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
        closures: Default::default(),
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
fn reference_callbacks_survive_collection_without_leasing_external_roots() {
    let cancel = CancellationToken::default();
    let mut product = empty_product("generic-callback-roots");
    let element = Ty::builtin(BuiltinType::I32);
    let array = Ty::array(Box::new(element.clone()));
    let index = add_body(&mut product, "make_numbers", array.clone());
    let NamedContract::Function(decl) =
        &mut product.modules[0].contract.named_declarations[0].contract
    else {
        panic!("expected a named function");
    };
    decl.signature.params.push(Param {
        name: "first".into(),
        ty: element.clone(),
        mutable: false,
    });
    product.update_evidence.bodies[index]
        .signature
        .params
        .push(element.clone());
    let body = &mut product.functions[index];
    let identity = body.identity.clone();
    body.signature.params.push(element.clone());
    body.refs.push(SlotType::Value(array.clone()));
    body.scalars
        .extend([SlotType::Value(element.clone()), SlotType::Value(element)]);
    body.max_out_scalars = 2;
    emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 0 });
    emit(body, Opcode::LoadImmI, Operands::Imm { dst: 1, imm: 8 });
    emit(body, Opcode::MoveToOutScalar, Operands::Ab { a: 3, b: 1 });
    emit(
        body,
        Opcode::MakeArrayScalar,
        Operands::MakeArray {
            dst: 0,
            base: 2,
            count: 2,
        },
    );
    emit(body, Opcode::ReturnRef, Operands::A { a: 0 });
    let linked = StagedProgram::link(verify(product), &cancel).unwrap();
    let slot = linked.function_ref(&identity).unwrap();
    let target = ClosureTarget::Named(slot);
    let mut vm = Vm::dedicated(linked.image, Limits::default());
    vm.adopt().unwrap();
    let baseline = vm.heap.live_bytes();
    let signature = || PreparedCallbackSignature {
        params: Box::new([builtin(BuiltinType::I32, 3)]),
        result: PreparedValue {
            ty: array.clone(),
            token: 1,
            storage: None,
        },
    };
    let prepared = PreparedGenericCall {
        invoke: uninvoked,
        params: Box::new([]),
        result: builtin(BuiltinType::Unit, 0),
        callbacks: Box::new([signature()]),
        closures: [(2, signature())].into(),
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
            let input = cx.mint(ValueData { token: 3, carrier: LaneValue::Scalar(3), storage: None });
            let first = cx
                .with_temp_value(|inner| inner.invoke_selected(0, &[&input]).map(Some))
                .unwrap()
                .unwrap();
            assert_eq!(cx.execution.heap.scoped_base(), base + 1);
            let before_scratch = cx.execution.heap.live_bytes();
            let scratch_bytes = 1024 * size_of::<usize>();
            let surviving_bytes = cx.with_index_scratch(1024, |inner| {
                assert_eq!(inner.execution.heap.live_bytes(), before_scratch + scratch_bytes);
                assert_eq!(inner.index_scratch_get(1023)?, 0);
                inner.index_scratch_set(1023, 41)?;
                assert!(matches!(inner.index_scratch_get(1024), Err(NativeFault::Heap(GcError::InvalidIndex))));
                let callable = named_callable(inner, slot, 2)?;
                assert!(matches!(inner.invoke_closure(&first, &[]),
                    Err(NativeFault::Execution(error)) if matches!(error.fault, Fault::InvalidCallable)));
                assert!(matches!(inner.invoke_closure(&callable, &[]),
                    Err(NativeFault::Failed("wrong generic Native callback arity"))));
                let wrong = inner.mint(ValueData { token: 4, carrier: LaneValue::Scalar(3), storage: None });
                assert!(matches!(inner.invoke_closure(&callable, &[&wrong]),
                    Err(NativeFault::Failed("generic Native value has the wrong exact type or output shape"))));
                let before_nested = inner.execution.heap.live_bytes();
                let nested_bytes = 3 * size_of::<usize>();
                let after_nested = inner.with_index_scratch(3, |nested| {
                    assert_eq!(nested.execution.heap.live_bytes(), before_nested + nested_bytes);
                    assert_eq!(nested.index_scratch_get(2)?, 0);
                    nested.index_scratch_set(2, 73)?;
                    // Ballast can disappear only if the closure's allocation sweeps.
                    nested.execution.heap.alloc_leaf(0, &[0; 128])?;
                    nested.execution.heap.collect_after_next_allocation();
                    let second = nested.with_temp_value(|call| {
                        assert_eq!(call.index_scratch_get(2)?, 73);
                        call.invoke_closure(&callable, &[&input]).map(Some)
                    })?.unwrap();
                    let after = nested.execution.heap.live_bytes();
                    let array_bytes = before_scratch - baseline;
                    assert_eq!(after, before_nested + nested_bytes + array_bytes);
                    assert_eq!(nested.index_scratch_get(2)?, 73);
                    assert_eq!(nested.execution.heap.scoped_base(), base + 3);
                    for carrier in [nested.carrier(&first)?, nested.carrier(&second)?] {
                        let LaneValue::Ref(root) = carrier else {
                            panic!("expected a scoped reference");
                        };
                        let heap = &nested.execution.heap;
                        // SAFETY: both references are rooted in active scopes.
                        assert_eq!(unsafe { heap.scalars(heap.scoped_slot(root)) }?, &[3, 8]);
                    }
                    Ok(after - nested_bytes)
                })?;
                assert_eq!(inner.execution.heap.live_bytes(), after_nested);
                assert_eq!(inner.index_scratch_get(1023)?, 41);
                Ok(after_nested - scratch_bytes)
            }).unwrap();
            assert_eq!(cx.execution.heap.live_bytes(), surviving_bytes);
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

fn named_callable<'scope>(
    cx: &mut GenericCtx<'scope, '_>,
    slot: FunctionRef,
    token: u32,
) -> Result<GenericValue<'scope>, NativeFault> {
    let mut root = PendingRoot::new(cx.execution, true)?;
    // SAFETY: the named target belongs to this image and has no captures.
    let value = unsafe {
        root.execution
            .heap
            .alloc_callable(Callable::Named(slot), &[], &[])
    }?;
    root.set(value);
    let index = root.keep();
    drop(root);
    Ok(cx.mint(ValueData {
        token,
        carrier: LaneValue::Ref(index),
        storage: None,
    }))
}

#[test]
fn index_scratch_checks_budget_and_refunds_errors_and_unwind() {
    let cancel = CancellationToken::default();
    let linked =
        StagedProgram::link(verify(empty_product("generic-index-scratch")), &cancel).unwrap();
    let mut vm = Vm::dedicated(linked.image, Limits::default());
    vm.heap = GcHeap::with_limit(9 * size_of::<usize>());
    let prepared = PreparedGenericCall {
        invoke: uninvoked,
        params: Box::new([]),
        result: builtin(BuiltinType::Unit, 0),
        callbacks: Box::new([]),
        closures: Default::default(),
    };
    vm.with_execution([0, 0], &cancel, |execution| {
        let mut cx = GenericCtx {
            execution, prepared: &prepared, selected: &[], bases: [0, 0],
            scope: Scope::new(None, None).unwrap(),
        };
        let error = cx.with_index_scratch::<()>(usize::MAX, |_| panic!("overflow must not run"));
        assert!(matches!(error, Err(NativeFault::Heap(GcError::LayoutOverflow))));
        let unwind = catch_unwind(AssertUnwindSafe(|| {
            let _ = cx.with_index_scratch::<()>(6, |outer| {
                outer.index_scratch_set(0, 19)?;
                let over_limit = outer.with_index_scratch::<()>(4, |_| panic!("over-budget scope must not run"));
                assert!(matches!(over_limit, Err(NativeFault::Execution(error))
                    if matches!(error.fault, Fault::Heap(GcError::LimitExceeded))));
                assert!(matches!(outer.with_index_scratch(3, |inner| {
                    assert_eq!(inner.index_scratch_get(0)?, 0);
                    inner.index_scratch_set(0, 17)?;
                    let full_bytes = 9 * size_of::<usize>();
                    assert_eq!(inner.execution.heap.live_bytes(), full_bytes);
                    inner.with_index_scratch(0, |empty| {
                        assert!(matches!(empty.index_scratch_get(0), Err(NativeFault::Heap(GcError::InvalidIndex))));
                        assert_eq!(empty.execution.heap.live_bytes(), full_bytes);
                        Ok(())
                    })?;
                    assert_eq!(inner.index_scratch_get(0)?, 17);
                    Err::<(), _>(NativeFault::Failed("staging aborted"))
                }), Err(NativeFault::Failed("staging aborted"))));
                assert_eq!(outer.index_scratch_get(0)?, 19);
                assert_eq!(outer.execution.heap.live_bytes(), 6 * size_of::<usize>());
                panic!("unwind index scratch");
            });
        }));
        assert_eq!(unwind.unwrap_err().downcast_ref::<&str>(), Some(&"unwind index scratch"));
        assert!(matches!(cx.index_scratch_get(0), Err(NativeFault::Heap(GcError::InvalidIndex))));
        assert_eq!(cx.execution.heap.live_bytes(), 0);
        let cancelled = cx.with_index_scratch(9, |inner| {
            inner.cancel().cancel();
            inner.check_cancel()
        });
        assert!(matches!(cancelled, Err(NativeFault::Execution(error)) if matches!(error.fault, Fault::Cancelled)));
        assert_eq!(cx.execution.heap.live_bytes(), 0);
        let denied = cx.with_index_scratch::<()>(1, |_| panic!("cancelled scope must not run"));
        assert!(matches!(denied, Err(NativeFault::Execution(error)) if matches!(error.fault, Fault::Cancelled)));
    });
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
        closures: Default::default(),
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
        closures: Default::default(),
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
