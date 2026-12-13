use std::{
    mem::size_of,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{
    program::{SlotBank, SlotType},
    word::{Opcode, Operands},
};
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    declarations::{
        FnDecl, NativeDeclaration, TypeDeclaration, TypeDef, TypeDefKind,
        callable::CallableImplementation,
        host::{HostReflectionPolicy, HostTypeOwnership, HostTypePolicy},
    },
    exec_types::{
        ConcreteFunctionIdentity,
        named::{NamedContract, NamedDeclaration},
    },
    ids::FunctionRef,
    native_import::{NativeImport, binding_id},
    updates::SourceRecord,
};

use kagari_types::{
    callable::Signature,
    declaration::{FnSignatureCore, Param},
    language::binding::option,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
    visibility::Visibility,
};
use rstest::rstest;

use crate::{
    code::{
        Bindings, ClosureTarget, StagedProgram,
        aggregate::NativeOptionLayout,
        tests::{add_body, emit, empty_product, verify},
    },
    heap::{
        GcError, GcHeap,
        callables::Callable,
        storage::native::{
            NativeEdges, NativePayload,
            lanes::{LaneKind, LaneLayout, LaneValue},
        },
    },
    host::{HostBindings, HostFault, HostStore},
    native::{
        binding::{
            NativeBindings, NativeFault, NativeInvoker, PreparedCallback, PreparedNativeCall,
            PreparedNativeResult, PreparedRefResult, storage::scalar_kind,
        },
        generic::{
            GenericAdapter, GenericParam, GenericResult, Invoke, PreparedCallbackSignature,
            PreparedGenericCall, PreparedGenericResult, PreparedPair, PreparedParameter,
            PreparedValue,
            borrowed::{PreparedBorrow, Projection},
        },
        managed::NativeTarget,
    },
    vm::{Execution, Fault, Limits, Returned, Scratch, Vm},
};

use super::{
    GenericCtx, GenericOutput, GenericValue, PendingRoot, Scope, ValueData, cursor::CursorPosition,
};

fn uninvoked<'scope>(_: &mut GenericCtx<'scope, '_>) -> Result<GenericOutput<'scope>, NativeFault> {
    panic!("test calls the checked context directly")
}

#[test]
fn child_scopes_recycle_roots_and_promotion_preserves_the_owner_credential() {
    let cancel = CancellationToken::default();
    let staged = StagedProgram::link(verify(empty_product("generic-scope")), &cancel).unwrap();
    let mut vm = Vm::dedicated(staged.image, Limits::default());
    Arc::get_mut(&mut vm.active)
        .unwrap()
        .test_storage_mut()
        .install_test_storage::<u32>(
            1,
            Box::new([Ty::builtin(BuiltinType::I32), Ty::builtin(BuiltinType::I32)]),
            Box::new([LaneKind::I32, LaneKind::I32].map(LaneLayout::Prefix)),
        );
    let expected = PreparedValue {
        ty: Ty::native_object(NominalTy {
            declaration: NativeTarget::new("generic-scope", &[], "Owner").declaration(),
            arguments: vec![Ty::builtin(BuiltinType::I32)],
            associated_types: Default::default(),
        }),
        token: 0,
        kind: LaneKind::Ref,
    };
    let prepared = PreparedGenericCall {
        nominals: Default::default(),
        invoke: Invoke::Plain(uninvoked),
        params: Box::new([]),
        result: PreparedGenericResult::Single(expected),
        callbacks: Box::new([]),
        closures: Default::default(),
        arrays: Default::default(),
    };
    vm.with_execution([0, 0], &cancel, |execution| {
        let base = execution.heap.scoped_base();
        execution.with_temp_roots(|execution| {
            let mut identity = 0;
            let mut cx = GenericCtx {
                cursor: None,
                execution,
                prepared: &prepared,
                selected: &[],
                bases: [0, 0],
                scope: Scope::new(&mut identity, None, None),
            };
            let owner = cx
                .with_temp_value(|inner| inner.alloc(42_u32).map(Some))
                .unwrap()
                .unwrap();
            assert_eq!(cx.execution.heap.scoped_base(), base + 1);
            assert!(matches!(
                cx.bind_storage::<u32>(&owner, 1),
                Err(NativeFault::Storage(_))
            ));
            let owner = cx.bind_storage::<u32>(&owner, 2).unwrap();
            for _ in 0..32 {
                cx.with_temp_scope(|inner| {
                    let other = inner.alloc(9_u32)?;
                    let roots = inner.execution.heap.scoped_base();
                    let borrowed = inner.bind_storage::<u32>(&owner.value(), 2)?;
                    let other = inner.bind_storage::<u32>(&other, 2)?;
                    assert_eq!(inner.execution.heap.scoped_base(), roots);
                    assert_eq!(inner.read(&other, |n| *n)?, 9);
                    assert_eq!(inner.read(&borrowed, |n| *n)?, 42);
                    assert_eq!(inner.len(&borrowed, 0)?, 0);
                    Ok(())
                })
                .unwrap();
                assert_eq!(cx.execution.heap.scoped_base(), base + 1);
            }
            let panic = catch_unwind(AssertUnwindSafe(|| {
                let _ = cx.with_exclusive::<u32, ()>(&owner, |guarded| {
                    assert_eq!(guarded.len(&owner, 0)?, 0);
                    let _transient = guarded.alloc(5_u32)?;
                    panic!("unwind guarded scope");
                });
            }));
            assert_eq!(
                panic.unwrap_err().downcast_ref::<&str>(),
                Some(&"unwind guarded scope"),
            );
            assert_eq!(cx.execution.heap.scoped_base(), base + 1);
            cx.with_probe::<u32, _>(&owner, |guarded| {
                assert!(matches!(
                    guarded.mark_structural::<u32>(&owner),
                    Err(NativeFault::Failed(_))
                ));
                assert_eq!(guarded.revision::<u32>(&owner)?, 0);
                Ok(())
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
fn generic_array_reads_check_bounds_and_domains_and_root_replaced_elements() {
    let cancel = CancellationToken::default();
    let staged = StagedProgram::link(verify(empty_product("generic-array-read")), &cancel).unwrap();
    let mut vm = Vm::dedicated(staged.image, Limits::default());
    let boolean = builtin(BuiltinType::Bool, 2);
    let bool_array = PreparedValue {
        ty: Ty::array(Box::new(boolean.ty.clone())),
        token: 1,
        kind: LaneKind::Ref,
    };
    let prepared = PreparedGenericCall {
        nominals: Default::default(),
        invoke: Invoke::Plain(uninvoked),
        params: Box::new([]),
        result: PreparedGenericResult::Single(builtin(BuiltinType::Unit, 3)),
        callbacks: Box::new([]),
        closures: Default::default(),
        arrays: [(0, bool_array), (1, boolean)].into(),
    };
    vm.with_execution([0, 0], &cancel, |execution| {
        execution.with_temp_roots(|execution| {
            let mut identity = 0;
            let mut cx = GenericCtx {
                cursor: None,
                execution,
                prepared: &prepared,
                selected: &[],
                bases: [0, 0],
                scope: Scope::new(&mut identity, None, None),
            };
            let mut root = PendingRoot::new(cx.execution, true)?;
            // SAFETY: allocation cannot collect; the new outer array traces the
            // inner array and is published before any operation that can collect.
            let outer = unsafe {
                let heap = &mut root.execution.heap;
                let inner = heap.alloc(0, &[], &[1, 2])?;
                heap.alloc(0, &[inner], &[])?
            };
            root.set(outer);
            let index = root.keep();
            drop(root);
            let source = cx.mint(ValueData { token: 0, carrier: LaneValue::Ref(index) });
            assert_eq!(cx.array_len(&source)?, 1);
            let roots = cx.execution.heap.scoped_base();
            assert!(matches!(cx.array_get(&source, usize::MAX),
                Err(NativeFault::Execution(error)) if matches!(error.fault, Fault::ArrayIndexOutOfBounds)));
            assert_eq!(cx.execution.heap.scoped_base(), roots);
            cx.with_temp_scope(|row| {
                let saved = row.array_get(&source, 0)?;
                assert_eq!(row.execution.heap.scoped_base(), roots + 1);
                // SAFETY: the outer array and saved element are scoped roots.
                // Replacement happens without a borrowed tail or a running bank.
                unsafe {
                    let heap = &mut row.execution.heap;
                    let replacement = heap.alloc(0, &[], &[0])?;
                    heap.set_ref(outer, 0, replacement)?;
                    heap.collect(&[])?;
                }
                let original = row.array_get(&saved, 0)?;
                assert!(matches!(row.checked(&original, 2)?, LaneValue::Scalar(1)));
                assert!(matches!(row.array_get(&saved, 1), Err(NativeFault::InvalidScalar)));
                assert!(matches!(row.array_len(&original), Err(NativeFault::Failed(_))));
                let current = row.array_get(&source, 0)?;
                let value = row.array_get(&current, 0)?;
                assert!(matches!(row.checked(&value, 2)?, LaneValue::Scalar(0)));
                Ok(())
            })?;
            assert_eq!(cx.execution.heap.scoped_base(), roots);
            Ok::<_, NativeFault>(())
        }).unwrap();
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
        reference_count: 0,
        params: Box::new([builtin(BuiltinType::I32, 3)]),
        result: PreparedValue {
            ty: array.clone(),
            token: 1,
            kind: LaneKind::Ref,
        },
    };
    let prepared = PreparedGenericCall {
        nominals: Default::default(),
        invoke: Invoke::Plain(uninvoked),
        params: Box::new([]),
        result: PreparedGenericResult::Single(builtin(BuiltinType::Unit, 0)),
        callbacks: Box::new([signature()]),
        closures: [(2, signature())].into(),
        arrays: Default::default(),
    };
    vm.with_execution([0, 0], &cancel, |execution| {
        let base = execution.heap.scoped_base();
        execution.with_temp_roots(|execution| {
            let mut identity = 0;
            let mut cx = GenericCtx {
                cursor: None,
                execution,
                prepared: &prepared,
                selected: &[PreparedCallback::Script(target)],
                bases: [0, 0],
                scope: Scope::new(&mut identity, None, None),
            };
            let input = cx.mint(ValueData { token: 3, carrier: LaneValue::Scalar(3) });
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
                assert!(matches!(inner.callback(&first),
                    Err(NativeFault::Execution(error)) if matches!(error.fault, Fault::InvalidCallable)));
                let callback = inner.callback(&callable)?;
                assert!(matches!(callback.call(inner, &[]),
                    Err(NativeFault::Failed("wrong generic Native callback arity"))));
                let wrong = inner.mint(ValueData { token: 4, carrier: LaneValue::Scalar(3) });
                assert!(matches!(callback.call(inner, &[&wrong]),
                    Err(NativeFault::Failed("generic Native value has the wrong exact type or output shape"))));
                let before_nested = inner.execution.heap.live_bytes();
                let nested_bytes = 3 * size_of::<usize>();
                let after_nested = inner.with_index_scratch(3, |nested| {
                    assert_eq!(nested.execution.heap.live_bytes(), before_nested + nested_bytes);
                    assert_eq!(nested.index_scratch_get(2)?, 0);
                    nested.index_scratch_set(2, 73)?;
                    // Ballast can disappear only if the closure's allocation sweeps.
                    nested.execution.heap.collect_after_next_allocation();
                    nested.execution.heap.alloc_leaf(0, &[0; 128])?;
                    assert!(nested.execution.heap.collection_due_for(0));
                    let second = nested.with_temp_value(|call| {
                        assert_eq!(call.index_scratch_get(2)?, 73);
                        callback.call(call, &[&input]).map(Some)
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
        nominals: Default::default(),
        invoke: Invoke::Plain(uninvoked),
        params: Box::new([]),
        result: PreparedGenericResult::Single(builtin(BuiltinType::Unit, 0)),
        callbacks: Box::new([]),
        closures: Default::default(),
        arrays: Default::default(),
    };
    vm.with_execution([0, 0], &cancel, |execution| {
        let mut identity = 0;
        let mut cx = GenericCtx {
                cursor: None,
            execution, prepared: &prepared, selected: &[], bases: [0, 0],
            scope: Scope::new(&mut identity, None, None),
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
        if EXECUTION_CANCELLATION {
            assert!(matches!(cancelled, Err(NativeFault::Execution(error)) if matches!(error.fault, Fault::Cancelled)));
        } else {
            cancelled.unwrap();
        }
        assert_eq!(cx.execution.heap.live_bytes(), 0);
        let mut entered = false;
        let next = cx.with_index_scratch(1, |inner| {
            entered = true;
            inner.index_scratch_get(0)
        });
        assert_eq!(entered, !EXECUTION_CANCELLATION);
        if EXECUTION_CANCELLATION {
            assert!(matches!(next, Err(NativeFault::Execution(error)) if matches!(error.fault, Fault::Cancelled)));
        } else {
            assert_eq!(next.unwrap(), 0);
        }
        assert_eq!(cx.execution.heap.live_bytes(), 0);
    });
}

fn string_builder_image(cancel: &CancellationToken) -> StagedProgram {
    let mut product = empty_product("generic-string-builder");
    let module = &mut product.modules[0];
    let binding = binding_id(&module.identity, "build").unwrap();
    let result = Ty::builtin(BuiltinType::String);
    let function = FnDecl {
        host_policy: None,
        method_policy: Default::default(),
        implementation: CallableImplementation::Native(binding.clone()),
        signature: FnSignatureCore {
            name: "build".into(),
            generic_params: vec![],
            bounds: vec![],
            params: vec![],
            return_type: result.clone(),
        },
    };
    let declaration = NativeDeclaration {
        declaration: binding.clone(),
        function: function.clone(),
        concrete_result: None,
        callable_requirements: vec![],
    };
    let mut natives = NativeBindings::default();
    natives
        .bind_operation(
            declaration.clone(),
            GenericAdapter::plain(
                &[],
                GenericResult::Value(GenericParam::Builtin(BuiltinType::String)),
                uninvoked,
            ),
        )
        .unwrap();
    module.contract.named_declarations.push(NamedDeclaration {
        declaration: binding.clone(),
        visibility: Visibility::Private,
        ambiguous_local_body: None,
        contract: NamedContract::Function(function),
    });
    module.contract.native_declarations.push(declaration);
    module.native_imports.push(NativeImport {
        instance: ConcreteFunctionIdentity {
            declaration: binding.clone(),
            arguments: vec![],
            generated: None,
        },
        binding: binding.clone(),
        signature: Signature {
            params: vec![],
            result,
        },
        receiver_access: None,
        result_adapter: None,
        requirements: vec![],
        callables: vec![],
    });
    product.update_evidence.sources.push(SourceRecord {
        declaration: binding,
        tokens: vec![],
        inputs: vec![],
        calls: vec![],
        bodies: vec![],
    });
    StagedProgram::link_with_bindings(
        verify(product),
        Bindings {
            native: Some(Arc::new(natives)),
            ..Bindings::default()
        },
        cancel,
    )
    .unwrap()
}

#[test]
fn string_builder_keeps_loans_rooted_across_growth_and_refunds_unwind() {
    let text = "中".repeat(1500);
    let cancel = CancellationToken::default();
    let linked = string_builder_image(&cancel);
    let mut vm = Vm::dedicated(linked.image, Limits::default());
    let prepared = PreparedGenericCall {
        nominals: Default::default(),
        invoke: Invoke::Plain(uninvoked),
        params: Box::new([]),
        result: PreparedGenericResult::Single(builtin(BuiltinType::Unit, 0)),
        callbacks: Box::new([]),
        closures: Default::default(),
        arrays: Default::default(),
    };
    vm.with_execution([0, 0], &cancel, |execution| {
        execution.with_temp_roots(|execution| {
            let base = execution.heap.scoped_base();
            let mut identity = 0;
            let mut cx = GenericCtx {
                cursor: None,
                execution,
                prepared: &prepared,
                selected: &[],
                bases: [0, 0],
                scope: Scope::new(&mut identity, None, None),
            };
            let result = cx
                .with_string_builder(|builder| {
                    builder.append_text("[")?;
                    builder.with_temp_scope(|step| {
                        let source =
                            step.with_string_builder(|nested| nested.append_text(&text))?;
                        let live = step.execution.heap.live_bytes();
                        step.execution.heap.collect_after_next_allocation();
                        step.execution.heap.alloc_leaf(0, &[0; 128])?;
                        assert!(step.execution.heap.collection_due_for(0));
                        step.append_string(&source)?;
                        assert_eq!(step.execution.heap.live_bytes(), live + text.len());
                        Ok(())
                    })?;
                    assert_eq!(builder.execution.heap.scoped_base(), base);
                    builder.append_text("]")
                })
                .unwrap();
            assert_eq!(cx.execution.heap.scoped_base(), base + 1);
            cx.with_string(&result, |joined| assert_eq!(joined, format!("[{text}]")))
                .unwrap();
            let live = cx.execution.heap.live_bytes();
            assert!(
                catch_unwind(AssertUnwindSafe(|| {
                    let _ = cx.with_string_builder(|builder| {
                        builder.append_text("aborted")?;
                        panic!("unwind String builder");
                    });
                }))
                .is_err()
            );
            assert_eq!(cx.execution.heap.scoped_base(), base + 1);
            assert_eq!(cx.execution.heap.live_bytes(), live);
        });
    });
    // SAFETY: all running and temporary roots have been released.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert_eq!(vm.heap.live_bytes(), 0);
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

fn option_pair_call(first: PreparedValue, second: PreparedValue) -> PreparedGenericCall {
    PreparedGenericCall {
        nominals: Default::default(),
        invoke: Invoke::Plain(uninvoked),
        params: Box::new([]),
        result: PreparedGenericResult::OptionPair(PreparedPair {
            fields: [first, second],
            positions: [(SlotBank::Scalar, 0), (SlotBank::Ref, 0)],
            counts: [1, 1],
        }),
        callbacks: Box::new([]),
        closures: Default::default(),
        arrays: Default::default(),
    }
}

const PAIR_RESULT: PreparedNativeResult = PreparedNativeResult::Ref {
    encoding: PreparedRefResult::Option(NativeOptionLayout {
        some: 0,
        none: 1,
        payload_bank: SlotBank::Ref,
        inline: false,
    }),
    vtable: None,
};

struct SweepSignal(Option<CancellationToken>);

impl Drop for SweepSignal {
    fn drop(&mut self) {
        if let Some(cancel) = &self.0 {
            cancel.cancel();
        }
    }
}

// SAFETY: only a Rust cancellation token is retained; Drop does not reenter the heap.
unsafe impl NativePayload for SweepSignal {
    const EDGES: Option<NativeEdges<Self>> = None;
}

#[test]
fn option_pair_roots_the_tuple_at_the_second_allocation_and_refunds_failures() {
    let staged = StagedProgram::link(
        verify(empty_product("generic-pair-root")),
        &CancellationToken::default(),
    )
    .unwrap();
    let prepared = option_pair_call(
        builtin(BuiltinType::Bool, 1),
        PreparedValue {
            ty: Ty::array(Box::new(Ty::builtin(BuiltinType::I32))),
            token: 2,
            kind: LaneKind::Ref,
        },
    );
    for (pressure, interrupt) in [(false, false), (true, false), (true, true)] {
        let cancel = CancellationToken::default();
        let mut vm = Vm::dedicated(Arc::clone(&staged.image), Limits::default());
        let heap = GcHeap::with_limit(4096);
        let field_bytes = heap.upcoming_tail_bytes(0, 1).unwrap();
        let pair_bytes = heap.upcoming_tail_bytes(1, 1).unwrap();
        let option_bytes = heap.upcoming_tail_bytes(1, 0).unwrap();
        let ballast_bytes = if pressure {
            heap.upcoming_native_bytes::<SweepSignal>()
        } else {
            0
        };
        assert!(ballast_bytes >= option_bytes || !pressure);
        // This fits the checked fields and the pair exactly. Only the Option
        // poll can run GC: it must retain the pair and reclaim the ballast.
        vm.heap = GcHeap::with_limit(field_bytes + ballast_bytes + pair_bytes);
        if pressure {
            vm.heap
                .alloc_native(0, SweepSignal(interrupt.then(|| cancel.clone())))
                .unwrap();
        }
        vm.with_execution([0, 0], &cancel, |execution| {
            let base = execution.heap.scoped_base();
            execution.with_temp_roots(|execution| {
                let mut identity = 0;
                let mut other = 0;
                let mut cx = GenericCtx {
                    cursor: None,
                    execution,
                    prepared: &prepared,
                    selected: &[],
                    bases: [0, 0],
                    scope: Scope::new(&mut identity, None, None),
                };
                let mut root = PendingRoot::new(cx.execution, true).unwrap();
                let field = root.execution.heap.alloc_leaf(0, &[42]).unwrap();
                root.set(field);
                let index = root.keep();
                drop(root);
                let scalar = cx.mint(ValueData {
                    token: 1,
                    carrier: LaneValue::Scalar(1),
                });
                let reference = cx.mint(ValueData {
                    token: 2,
                    carrier: LaneValue::Ref(index),
                });
                if !pressure {
                    let wrong = cx.mint(ValueData {
                        token: 3,
                        carrier: LaneValue::Scalar(1),
                    });
                    let invalid = cx.mint(ValueData {
                        token: 1,
                        carrier: LaneValue::Scalar(2),
                    });
                    let output = |first| GenericOutput::OptionPair(Some([first, reference]));
                    assert!(matches!(
                        cx.materialize(PAIR_RESULT, output(wrong)),
                        Err(Fault::Native(NativeFault::Failed(_)))
                    ));
                    assert!(matches!(
                        cx.materialize(PAIR_RESULT, output(invalid)),
                        Err(Fault::Native(NativeFault::InvalidScalar))
                    ));
                    let mut foreign = reference;
                    foreign.scope = Scope::new(&mut other, None, None).id;
                    assert!(matches!(
                        cx.materialize(
                            PAIR_RESULT,
                            GenericOutput::OptionPair(Some([scalar, foreign]))
                        ),
                        Err(Fault::Native(NativeFault::Failed(
                            "generic Native value is outside its scope"
                        )))
                    ));
                    assert!(matches!(
                        cx.materialize(PAIR_RESULT, GenericOutput::Option(None)),
                        Err(Fault::Native(NativeFault::Failed(_)))
                    ));
                }
                assert_eq!(cx.execution.heap.live_bytes(), field_bytes + ballast_bytes);
                assert_eq!(cx.execution.heap.scoped_base(), base + 1);

                let result = cx.materialize(
                    PAIR_RESULT,
                    GenericOutput::OptionPair(Some([scalar, reference])),
                );
                assert_eq!(cx.execution.heap.scoped_base(), base + 1);
                let heap = &cx.execution.heap;
                if !pressure {
                    assert!(matches!(result, Err(Fault::Heap(GcError::LimitExceeded))));
                    assert_eq!(heap.live_bytes(), field_bytes + pair_bytes);
                } else if interrupt && EXECUTION_CANCELLATION {
                    assert!(matches!(result, Err(Fault::Cancelled)));
                    assert!(cancel.check().is_err());
                } else {
                    let Returned::Ref(option) = result.unwrap() else {
                        panic!("expected reference");
                    };
                    assert_eq!(heap.live_bytes(), field_bytes + pair_bytes + option_bytes);
                    // SAFETY: the result has not crossed another safepoint.
                    unsafe {
                        let [pair] = heap.refs(option).unwrap() else {
                            panic!("expected Some payload");
                        };
                        assert_eq!(heap.tuple_refs(*pair).unwrap(), &[field]);
                        assert_eq!(heap.scalars(*pair).unwrap(), &[1]);
                        assert_eq!(heap.scalars(field).unwrap(), &[42]);
                    }
                }
            });
            assert_eq!(execution.heap.scoped_base(), base);
        });
        // SAFETY: execution and its temporary roots have exited.
        unsafe { vm.heap.collect(&[]) }.unwrap();
        assert_eq!(vm.heap.live_bytes(), 0);
        assert_eq!(first_lease(&mut vm.heap), first_lease(&mut GcHeap::new()));
    }
}

#[rstest]
#[case::wide(BuiltinType::U64, false)]
#[case::narrow(BuiltinType::U32, cfg!(target_pointer_width = "64"))]
fn string_cursor_commit_waits_for_option_publication_and_the_final_cancel_check(
    #[case] item: BuiltinType,
    #[case] inline: bool,
) {
    fn next<'scope>(cx: &mut GenericCtx<'scope, '_>) -> Result<GenericOutput<'scope>, NativeFault> {
        let owner = cx.arg(0)?;
        let owner = cx.bind_storage::<CursorPosition>(&owner, 1)?;
        let before = cx.read(&owner, |position: &CursorPosition| *position)?;
        let offset = match before {
            CursorPosition::Start => 0,
            CursorPosition::At(offset) => offset,
            CursorPosition::Done => return Ok(GenericOutput::Option(None)),
        };
        let scalar = cx.mint(ValueData {
            token: 2,
            carrier: LaneValue::Scalar(offset as u64),
        });
        cx.finish_string_cursor(
            owner,
            before,
            if offset == 2 {
                CursorPosition::Done
            } else {
                CursorPosition::At(offset + 1)
            },
            GenericOutput::Option(Some(scalar)),
        )
    }

    let cancel = CancellationToken::default();
    let staged = StagedProgram::link(verify(empty_product("cursor-commit")), &cancel).unwrap();
    let mut vm = Vm::dedicated(staged.image, Limits::default());
    Arc::get_mut(&mut vm.active)
        .unwrap()
        .test_storage_mut()
        .install_test_storage::<CursorPosition>(
            0,
            Box::new([Ty::builtin(BuiltinType::String)]),
            Box::new([LaneLayout::Prefix(LaneKind::Ref)]),
        );
    let heap = GcHeap::with_limit(4096);
    let owner_bytes = heap
        .upcoming_lane_native_bytes::<CursorPosition>(&[LaneLayout::Prefix(LaneKind::Ref)])
        .unwrap();
    let option_bytes = heap.upcoming_tail_bytes(0, 1).unwrap();
    vm.heap = GcHeap::with_limit(owner_bytes + option_bytes);
    let owner = vm
        .heap
        .alloc_lane_native(
            0,
            CursorPosition::Start,
            &[LaneLayout::Prefix(LaneKind::Ref)],
        )
        .unwrap();
    // SAFETY: the cursor was just allocated and subsequent calls can collect.
    let lease = unsafe { vm.heap.root(owner) }.unwrap();
    let alias = lease.clone();
    let ballast = vm.heap.alloc_leaf(0, &[0]).unwrap();
    // SAFETY: the freshly allocated ballast must survive the first quota poll.
    let blocker = unsafe { vm.heap.root(ballast) }.unwrap();
    let owner_type = Ty::native_object(NominalTy {
        declaration: NativeTarget::new("cursor-commit", &[], "Cursor").declaration(),
        arguments: Vec::new(),
        associated_types: Default::default(),
    });
    let payload = builtin(item, 2);
    let option_ty = option(payload.ty.clone());
    let prepared = Arc::new(PreparedGenericCall {
        nominals: Default::default(),
        invoke: Invoke::Plain(next),
        params: Box::new([PreparedParameter {
            offset: 0,
            value: PreparedValue {
                ty: owner_type.clone(),
                token: 0,
                kind: LaneKind::Ref,
            },
        }]),
        result: PreparedGenericResult::Single(payload),
        callbacks: Box::new([]),
        closures: Default::default(),
        arrays: Default::default(),
    });
    let linked = PreparedNativeCall {
        payload_tags: Box::default(),
        invoker: NativeInvoker::Generic(Arc::clone(&prepared)),
        selected: Box::new([]),
        signature: Signature {
            params: vec![owner_type],
            result: option_ty,
        },
        argument_counts: [1, 0],
        result: PreparedNativeResult::Ref {
            encoding: PreparedRefResult::Option(NativeOptionLayout {
                some: 0,
                none: 1,
                payload_bank: SlotBank::Scalar,
                inline,
            }),
            vtable: None,
        },
    };
    let mut pull = |lease, cancel: &CancellationToken, cancel_after_publish| {
        let slot = vm.heap.root_slot(lease).unwrap();
        vm.with_execution([1, 0], cancel, |execution| {
            execution.scratch.refs.push(slot);
            execution.with_temp_roots(|execution| {
                execution.invoke_generic(&linked, &prepared, [0, 0], None, |execution, returned| {
                    let Returned::Ref(result) = returned else {
                        panic!("expected an Option")
                    };
                    assert_eq!(result.is_inline(), inline);
                    let mut scalar = 0;
                    // SAFETY: no collection intervenes before publication.
                    let value = unsafe {
                        let heap = &execution.heap;
                        match (
                            heap.layout_tag(result)?,
                            heap.value_scalars(result, &mut scalar)?,
                        ) {
                            (0, [item]) => Some(*item),
                            (1, []) => None,
                            _ => panic!("invalid Option tag or payload"),
                        }
                    };
                    if cancel_after_publish {
                        cancel.cancel();
                    }
                    Ok(value)
                })
            })
        })
    };
    if !inline {
        assert!(matches!(
            pull(&lease, &cancel, true),
            Err(Fault::Heap(GcError::LimitExceeded))
        ));
        assert!(
            cancel.check().is_ok(),
            "the publication callback must not run"
        );
        drop(blocker);
    }
    let next = if EXECUTION_CANCELLATION {
        assert!(matches!(pull(&alias, &cancel, true), Err(Fault::Cancelled)));
        0
    } else {
        assert_eq!(pull(&alias, &cancel, true).unwrap(), Some(0));
        1
    };
    let retry = CancellationToken::default();
    assert_eq!(pull(&alias, &retry, false).unwrap(), Some(next));
    for offset in next + 1..=2 {
        assert_eq!(pull(&lease, &retry, false).unwrap(), Some(offset));
    }
    assert_eq!(pull(&alias, &retry, false).unwrap(), None);
}

#[test]
fn generic_admission_rejects_a_noncanonical_scalar_in_the_outgoing_bank() {
    let cancel = CancellationToken::default();
    let staged = StagedProgram::link(verify(empty_product("generic-scalar")), &cancel).unwrap();
    let mut vm = Vm::dedicated(staged.image, Limits::default());
    let prepared = Arc::new(PreparedGenericCall {
        nominals: Default::default(),
        invoke: Invoke::Plain(|cx| Ok(GenericOutput::Value(cx.arg(1)?))),
        params: Box::new([
            PreparedParameter {
                offset: 0,
                value: builtin(BuiltinType::Bool, 0),
            },
            PreparedParameter {
                offset: 1,
                value: builtin(BuiltinType::Unit, 1),
            },
        ]),
        result: PreparedGenericResult::Single(builtin(BuiltinType::Unit, 1)),
        callbacks: Box::new([]),
        closures: Default::default(),
        arrays: Default::default(),
    });
    let linked = PreparedNativeCall {
        payload_tags: Box::default(),
        invoker: NativeInvoker::Generic(Arc::clone(&prepared)),
        selected: Box::new([]),
        signature: Signature {
            params: vec![
                Ty::builtin(BuiltinType::Bool),
                Ty::builtin(BuiltinType::Unit),
            ],
            result: prepared.result.single().unwrap().ty.clone(),
        },
        argument_counts: [0, 2],
        result: PreparedNativeResult::Unit,
    };
    let owner = vm
        .heap
        .alloc_lane_native(1, (), &[LaneLayout::Prefix(LaneKind::U32)])
        .unwrap();
    let borrow = PreparedBorrow {
        projection: Projection {
            lane: 0,
            call: |lane| {
                assert!(lane.is_empty()?);
                lane.scalar(())
            },
        },
        params: Box::new([LaneKind::Bool]),
        result: LaneKind::Unit,
        tag: 1,
        kind: LaneKind::U32,
    };
    vm.with_execution([1, 2], &cancel, |execution| {
        // Bypass ordinary ingress. Even the unused Bool must be canonical.
        // Unit is a zero word in the bank but a distinct carrier in the adapter.
        let invoke = |execution: &mut Execution<'_>| {
            execution.with_temp_roots(|execution| {
                execution
                    .invoke_generic(&linked, &prepared, [0, 0], None, |_, returned| Ok(returned))
            })
        };
        execution.scratch.scalars.extend([1, 1]);
        assert!(matches!(
            invoke(execution),
            Err(Fault::Native(NativeFault::InvalidScalar))
        ));
        execution.scratch.scalars[1] = 0;
        assert!(matches!(invoke(execution), Ok(Returned::Unit)));
        execution.scratch.scalars[0] = 2;
        assert!(matches!(
            invoke(execution),
            Err(Fault::Native(NativeFault::InvalidScalar))
        ));
        execution.scratch.refs.push(owner);
        let result = execution.invoke_borrowed(&borrow, [0, 0], None, |_, value| Ok(value));
        assert!(matches!(
            result,
            Err(Fault::Native(NativeFault::InvalidScalar))
        ));
        execution.scratch.scalars[0] = 1;
        let result = execution.invoke_borrowed(&borrow, [0, 0], None, |_, value| Ok(value));
        assert!(matches!(result, Ok(Returned::Unit)));
    });
}

fn builtin(ty: BuiltinType, token: u32) -> PreparedValue {
    PreparedValue {
        ty: Ty::builtin(ty),
        token,
        kind: scalar_kind(ty).unwrap(),
    }
}

#[test]
fn reference_lane_rejects_scoped_host_retention_after_an_opaque_array_read() {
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
        nominals: Default::default(),
        invoke: Invoke::Plain(uninvoked),
        params: Box::new([]),
        result: PreparedGenericResult::Single(PreparedValue {
            ty: Ty::native_object(NominalTy {
                declaration: NativeTarget::new("generic-host", &[], "Owner").declaration(),
                arguments: vec![element.clone()],
                associated_types: Default::default(),
            }),
            token: 0,
            kind: LaneKind::Ref,
        }),
        callbacks: Box::new([]),
        closures: Default::default(),
        arrays: [(
            2,
            PreparedValue {
                ty: element.clone(),
                token: 1,
                kind: LaneKind::Ref,
            },
        )]
        .into(),
    };
    let pair = option_pair_call(
        builtin(BuiltinType::Bool, 3),
        PreparedValue {
            ty: prepared.arrays[&2].ty.clone(),
            token: 1,
            kind: LaneKind::Ref,
        },
    );
    Arc::get_mut(&mut vm.active)
        .unwrap()
        .test_storage_mut()
        .install_test_storage::<()>(
            1,
            Box::new([element]),
            Box::new([LaneLayout::Prefix(LaneKind::Ref)]),
        );
    let mut host = HostStore::new(&bindings);
    host.scope_host(&schema, &mut 17_i32, |access, scoped| {
        let handle = access.admit_scoped(&scoped, schema.ty()).unwrap();
        let mut scratch = Scratch::default();
        let mut execution = Execution {
            native: None,
            observation: None,
            image: &vm.active, scratch: &mut scratch, heap: &mut vm.heap,
            statics: &mut vm.statics, limits: vm.limits, cancel: &cancel,
            host: Some(access), tasks: None, before_instruction: None,
        };
        execution.with_temp_roots(|execution| {
            let mut identity = 0;
            let mut cx = GenericCtx {
                cursor: None,
                execution, prepared: &prepared, selected: &[], bases: [0, 0],
                scope: Scope::new(&mut identity, None, None),
            };
            let owner = cx.alloc(()).unwrap();
            let owner = cx.bind_storage::<()>(&owner, 1).unwrap();
            let mut root = PendingRoot::new(cx.execution, true).unwrap();
            let proxy = root.execution.heap.alloc_host_handle(handle).unwrap();
            // SAFETY: the proxy is live in this heap and neither allocation nor
            // publication collects. The opaque traced aggregate is not a tuple;
            // ordinary array ingress accepts it, but managed retention may not.
            let (opaque, array) = unsafe {
                let heap = &mut root.execution.heap;
                let opaque = heap.alloc(0, &[proxy], &[]).unwrap();
                (opaque, heap.alloc(0, &[opaque], &[]).unwrap())
            };
            root.set(array);
            let index = root.keep();
            drop(root);
            assert!(cx.execution.reject_host_storage(&[opaque]).is_ok());
            let source = cx.mint(ValueData { token: 2, carrier: LaneValue::Ref(index) });
            let value = cx.array_get(&source, 0).unwrap();
            // A full lane reports capacity first. The subsequent append must
            // still reject this edge, both on a retry and through row insertion.
            assert_eq!(cx.push_or_full(&owner, 0, &value).unwrap(), Some(0));
            cx.resize(&owner, &[(0, 1)]).unwrap();
            assert!(matches!(
                cx.push_or_full(&owner, 0, &value),
                Err(NativeFault::Execution(error)) if matches!(error.fault, Fault::Host(HostFault::ScopedRetention))
            ));
            assert!(matches!(
                cx.push_row(&owner, [(0, &value)]),
                Err(NativeFault::Execution(error)) if matches!(error.fault, Fault::Host(HostFault::ScopedRetention))
            ));
            // Bounds take priority over retaining an inadmissible Host edge.
            assert!(!cx.replace(&owner, 0, 0, &value).unwrap());
            assert_eq!(cx.len(&owner, 0).unwrap(), 0);
            cx.prepared = &pair;
            let boolean = cx.mint(ValueData { token: 3, carrier: LaneValue::Scalar(1) });
            let roots = cx.execution.heap.scoped_base();
            assert!(matches!(cx.materialize(PAIR_RESULT, GenericOutput::OptionPair(Some([boolean, value]))),
                Err(Fault::Host(HostFault::ScopedRetention))));
            assert_eq!(cx.execution.heap.scoped_base(), roots);
        });
    }).unwrap();
}
