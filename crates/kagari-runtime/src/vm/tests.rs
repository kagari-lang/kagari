use crate::code::Published;
use crate::code::tests::patch as changes;
#[cfg(feature = "gc-stress")]
use crate::compact::gc_stress::{Schedule, Stress};
#[cfg(feature = "gc-stress")]
use std::num::NonZeroU64;
mod aggregates;
mod arrays_strings;
pub(super) mod async_execution;
mod closures;
mod control;
#[cfg(all(feature = "debugger", not(target_family = "wasm")))]
mod debugger;
mod diagnostics;
mod host;
mod interfaces;
mod interpolation;
#[cfg(all(not(target_family = "wasm"), not(miri)))]
mod jit;
mod jit_roots;
mod mutations;
mod native;
mod never;
mod numeric;
mod patch;
#[cfg(not(debug_assertions))]
mod probes;
mod products;
mod ranges;
mod result;
mod statics;
mod tail;

use super::{
    Argument, CallFrame, Execution, ExecutionError, Fault, FaultOrigin, GcError, GcHeap, GcSlot,
    Loan, Revision, RuntimeLimits, Scratch, SharedProgram, StaticCells, TypedRoot, Value, Vm,
    call::ScriptCall,
};
use crate::code::tests::{
    add_body, calling_product, emit, empty_product, i32_constant, verify, wire_draft,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_bytecode::{
    program::{CompactProgram, Origin},
    verify::VerifiedCompactProgram,
    wire,
    word::{Opcode, Operands, ResultSlot},
};
use kagari_compiler::{
    bytecode::compact_emit,
    source::{
        admission::CheckedCompilation, lower::instances::MirLoweringOptions, program::lower_program,
    },
};

use kagari_bytecode::program::{
    ModuleRef,
    contract::{HostField, Key, Layout, ServiceRole, Shape},
};
use kagari_exec::{
    abi::{
        native_call::EXECUTION_CANCELLATION,
        representation::{SlotBank, SlotType},
    },
    declarations::{
        FieldDef, TypeDeclaration, TypeDef, TypeDefKind,
        host::{
            HostFieldPolicy, HostFieldRef, HostReflectionPolicy, HostTypeOwnership, HostTypePolicy,
        },
    },
    exec_types::ConcreteFunctionIdentity,
    ids::FunctionRef,
};
use kagari_mir::passes::OptLevel;
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::{scalar::BuiltinType, ty::Ty, visibility::Visibility};

use crate::{
    code::{Bindings, LinkError},
    host::{HostBindings, HostFault},
    native::{binding::NativeBindings, bundled::CompactProviders},
};
use std::{env, fs, path::Path, sync::Arc};

const SCALARS: &str = include_str!("../../tests/fixtures/compact-kernel.kgr");

#[cfg(feature = "gc-stress")]
fn stress_every_poll(heap: &mut GcHeap) {
    heap.stress = Some(Stress::new(Schedule::Every(NonZeroU64::MIN)));
}

#[cfg(feature = "gc-stress")]
fn stress_collections(heap: &GcHeap) -> u64 {
    heap.stress.as_ref().unwrap().statistics().completed
}

fn compile(source: &str) -> VerifiedCompactProgram {
    compile_as("compact-kernel.kgr", source)
}

fn compile_as(uri: &str, source: &str) -> VerifiedCompactProgram {
    compile_with_level(uri, source, OptLevel::None)
}

fn compile_with_level(uri: &str, source: &str, level: OptLevel) -> VerifiedCompactProgram {
    let cancel = CancellationToken::default();
    let draft = compile_draft_with_level(uri, source, level, &cancel);
    VerifiedCompactProgram::new(draft, &cancel).unwrap()
}

fn compile_draft(uri: &str, source: &str, cancel: &CancellationToken) -> CompactProgram {
    compile_draft_with_level(uri, source, OptLevel::None, cancel)
}

fn compile_draft_with_level(
    uri: &str,
    source: &str,
    level: OptLevel,
    cancel: &CancellationToken,
) -> CompactProgram {
    let file = Arc::new(SourceFile::new(uri, source));
    let root = file.id();
    let snapshot = SemanticDb::default()
        .snapshot(SourceSnapshot::single_file(file), cancel)
        .unwrap();
    let checked = snapshot.check_program(root, cancel).unwrap();
    let input = CheckedCompilation::from_program(&checked, cancel).unwrap();
    let mir = lower_program(&input, &MirLoweringOptions::default()).unwrap();
    let product = compact_emit::emit_with_level(&mir, level, cancel).unwrap();
    let bytes = wire::encode(&product, cancel).unwrap();
    wire::decode(&bytes, cancel).unwrap()
}

/// Run source preparation natively when the isolated checker stages inputs.
/// Miri receives the exact bytes through compilation and performs its own
/// decode. Direct test invocations can still compile the fixture normally.
pub(super) fn miri_fixture(
    filename: &str,
    staged: Option<&str>,
    prepare: impl FnOnce() -> CompactProgram,
    cancel: &CancellationToken,
) -> CompactProgram {
    if cfg!(miri) {
        if let Some(encoded) = staged {
            let (pairs, remainder) = encoded.as_bytes().as_chunks::<2>();
            assert!(remainder.is_empty(), "invalid staged fixture encoding");
            let bytes: Vec<_> = pairs
                .iter()
                .map(|digits| u8::from_str_radix(str::from_utf8(digits).unwrap(), 16).unwrap())
                .collect();
            return wire::decode(&bytes, cancel).expect("decode staged Miri fixture");
        }
        assert!(
            option_env!("KAGARI_MIRI_STAGED").is_none(),
            "missing staged Miri fixture {filename}"
        );
        return prepare();
    }
    let draft = prepare();
    if let Some(directory) = env::var_os("KAGARI_MIRI_FIXTURES") {
        let bytes = wire::encode(&draft, cancel).expect("encode staged Miri fixture");
        fs::write(Path::new(&directory).join(filename), bytes).expect("write staged Miri fixture");
    }
    draft
}

fn core_native(cancel: &CancellationToken) -> NativeBindings {
    CompactProviders::core(cancel).unwrap().into_native()
}

pub(super) fn link_core_fixture(
    product: VerifiedCompactProgram,
    cancel: &CancellationToken,
) -> Published {
    Published::link_with_bindings(
        product,
        Bindings {
            native: Some(Arc::new(core_native(cancel))),
            ..Bindings::default()
        },
        cancel,
    )
    .unwrap()
}

fn entry_bytes(image: &Revision, entry: FunctionRef) -> usize {
    let [refs, scalars] = image.function(entry).unwrap().bank_extents;
    size_of::<CallFrame>() + refs * size_of::<GcSlot>() + scalars * size_of::<u64>()
}

pub(super) fn function(
    product: &VerifiedCompactProgram,
    name: &str,
) -> (FunctionRef, ConcreteFunctionIdentity) {
    let (wire, body) = product
        .program()
        .functions
        .iter()
        .enumerate()
        .find(|(_, body)| body.identity.declaration.name() == Some(name))
        .unwrap_or_else(|| panic!("missing authored body {name}"));
    (FunctionRef::new(wire), body.identity.clone())
}

fn resume_of(product: &VerifiedCompactProgram, name: &str) -> FunctionRef {
    let factory = function(product, name).0;
    let mut targets = product
        .instructions(factory)
        .unwrap()
        .iter()
        .filter_map(|op| match op.operands {
            Operands::MakeFuture { target, .. } => Some(FunctionRef::new(target as usize)),
            _ => None,
        });
    let target = targets.next().expect("factory creates a Future");
    assert_eq!(targets.next(), None);
    target
}

#[test]
fn selected_scalar_arm_keeps_the_other_arm_cold() {
    let cancel = CancellationToken::default();
    let verified = compile_with_level("compact-kernel.kgr", SCALARS, OptLevel::Release);
    let [caller, helper] = ["through_select", "select"].map(|name| function(&verified, name).1);
    let image = Published::link(verified, &cancel).unwrap();
    let [caller, helper] = [caller, helper].map(|id| image.function_ref(&id).unwrap());
    let mut vm = Vm::dedicated(image.revision, RuntimeLimits::default());
    let args = |a: i32, take: bool| {
        [
            Argument::Scalar(a as u64),
            Argument::Scalar(take as u64),
            Argument::Scalar(i32::MAX as u64),
        ]
    };
    // Only the caller fits. Observation and the branch inside the helper
    // must not change admission or the failing call's PC.
    vm.limits.max_stack_bytes = entry_bytes(&vm.view.revision, caller);
    for (observe, take) in [(false, false), (false, true), (true, false)] {
        if observe {
            vm.start_backend_observation();
        }
        let Err(error) = vm.run(caller, &args(2, take), &cancel) else {
            panic!("the helper requires its own frame");
        };
        assert!(matches!(error.fault, Fault::StackOverflow));
        let at = error.location.unwrap();
        assert_eq!(at.body, vm.view.revision.body_index(caller).unwrap());
        assert_eq!(
            vm.view
                .revision
                .function(caller)
                .unwrap()
                .instruction(at.pc)
                .opcode(),
            Opcode::CallDirect
        );
        assert_idle(vm.dedicated.as_ref().unwrap());
    }
    assert_eq!(vm.take_backend_observation().unwrap().interpreted, 1);
    vm.limits.max_stack_bytes = RuntimeLimits::default().max_stack_bytes;
    // Both unused arms would overflow.
    for (a, take, expected) in [(2, false, i32::MAX - 2), (-1, true, -i32::MAX)] {
        assert!(
            matches!(vm.run(caller, &args(a, take), &cancel), Ok(Value::Scalar(bits)) if bits == expected as u64)
        );
    }
    let Err(error) = vm.run(caller, &args(2, true), &cancel) else {
        panic!("selected product must overflow")
    };
    assert!(matches!(error.fault, Fault::Overflow));
    let location = error.location.unwrap();
    assert_eq!(location.body, vm.view.revision.body_index(helper).unwrap());
    let span = location.source.unwrap().span;
    assert_eq!(&SCALARS[span.start as usize..span.end as usize], "a * b");
    assert_idle(vm.dedicated.as_ref().unwrap());

    // Cancel after entry to isolate the call poll.
    let banks = vm.view.revision.function(caller).unwrap().bank_extents;
    vm.with_execution(banks, &cancel, |execution| {
        execution.enter(caller, &args(2, false)).unwrap();
        cancel.cancel();
        let mut origin = FaultOrigin::Instruction;
        let result = execution.run_loop(&mut origin);
        if EXECUTION_CANCELLATION {
            assert!(matches!(result, Err(Fault::Cancelled)));
            let at = execution.location(origin).unwrap();
            let body = execution.image.function(caller).unwrap();
            assert_eq!(at.body, execution.image.body_index(caller).unwrap());
            assert_eq!(body.instruction(at.pc).opcode(), Opcode::CallDirect);
        } else {
            assert!(matches!(result, Ok(Value::Scalar(bits)) if bits == (i32::MAX - 2) as u64));
        }
    });
    assert_idle(vm.dedicated.as_ref().unwrap());
}

#[test]
fn source_free_scalar_calls_and_overflow_use_linked_origin() {
    let cancel = CancellationToken::default();
    let verified = compile(SCALARS);
    let identity = verified
        .program()
        .functions
        .iter()
        .find(|body| body.identity.declaration.name() == Some("add_three"))
        .unwrap()
        .identity
        .clone();
    let image = Published::link(verified, &cancel).unwrap();
    let entry = image.revision.entry().unwrap();
    let overflow = image.function_ref(&identity).unwrap();
    let mut vm = Vm::dedicated(image.revision.clone(), RuntimeLimits::default());
    assert!(matches!(
        vm.run(entry, &[], &cancel).unwrap(),
        Value::Scalar(12)
    ));
    let Err(error) = vm.run(overflow, &[Argument::Scalar(i32::MAX as u64)], &cancel) else {
        panic!("checked add must fail")
    };
    assert!(matches!(error.fault, Fault::Overflow));
    let location = error.location.unwrap();
    assert_eq!(location.body, image.revision.body_index(overflow).unwrap());
    assert_eq!(location.image_id, image.revision.image_id());
    assert_eq!(
        image
            .revision
            .function(overflow)
            .unwrap()
            .symbols
            .origin(location.pc),
        location.origin.as_ref()
    );
    assert!(
        location
            .origin
            .is_some_and(|origin| origin != Origin::Synthetic)
    );
    assert!(
        image
            .revision
            .function(overflow)
            .unwrap()
            .symbols
            .document(0)
            .is_some()
    );
    assert!(matches!(
        vm.run(entry, &[], &cancel).unwrap(),
        Value::Scalar(12)
    ));
}

#[test]
fn idle_publication_and_nested_actor_scratch_do_not_change_old_code() {
    let cancel = CancellationToken::default();
    let program = calling_product(i32_constant(7), false);
    let helper = program.functions[1].identity.clone();
    let first = Published::link(verify(program), &cancel).unwrap();
    let held = Arc::downgrade(&first.revision);
    let helper = first.bind_named(&helper).unwrap();
    let shared = Arc::new(SharedProgram::new(first.clone()));
    let mut old = Vm::dedicated(first.revision.clone(), RuntimeLimits::default());
    let mut actor = Vm::actor(shared.clone(), RuntimeLimits::default());
    let draft = changes::bodies(&first, wire_draft(calling_product(i32_constant(19), true)));
    let candidate = changes::prepare(&first, &draft, &cancel).unwrap();
    shared
        .publish(changes::prepare(&first, &draft, &cancel).unwrap())
        .unwrap();
    assert!(matches!(shared.publish(candidate), Err(Fault::StaleImage)));
    drop(first);
    let mut outer = Loan::take(usize::MAX, [0, 0]);
    outer.scratch().scalars.reserve_for_test(1);
    outer.scratch().scalars.expose(1);
    outer.scratch().scalars[0] = 123;
    assert!(matches!(
        actor.run_named(&helper, &[], &cancel).unwrap(),
        Value::Scalar(19)
    ));
    assert_eq!(outer.scratch().scalars[..], [123]);
    assert!(matches!(
        old.run_named(&helper, &[], &cancel).unwrap(),
        Value::Scalar(7)
    ));
    drop(old);
    assert!(held.upgrade().is_none());
}

#[test]
fn actor_entry_can_bypass_a_scratch_with_the_wrong_bank_capacity() {
    let cancel = CancellationToken::default();
    let program = calling_product(i32_constant(7), false);
    let identity = program.functions[1].identity.clone();
    let image = Published::link(verify(program), &cancel).unwrap();
    let helper = image.bind_named(&identity).unwrap();
    let bytes = size_of::<CallFrame>() + size_of::<u64>();
    {
        let mut loan = Loan::take(usize::MAX, [0, 0]);
        let scratch = loan.scratch();
        *scratch = Scratch {
            refs: Vec::with_capacity(1),
            ..Scratch::default()
        };
        assert!(scratch.fits_entry(bytes, [0, 0]));
        assert!(!scratch.fits_entry(bytes, [0, 1]));
    }
    let mut vm = Vm::actor(
        Arc::new(SharedProgram::new(image)),
        RuntimeLimits {
            max_stack_bytes: bytes,
            ..RuntimeLimits::default()
        },
    );
    assert!(matches!(
        vm.run_named(&helper, &[], &cancel).unwrap(),
        Value::Scalar(7)
    ));
}

fn parameter(program: &mut CompactProgram, function: usize, ty: &Ty) {
    let body = &mut program.functions[function];
    body.signature.params.push(ty.clone());
    match SlotBank::for_value(ty) {
        SlotBank::Ref => &mut body.refs,
        SlotBank::Scalar => &mut body.scalars,
    }
    .push(SlotType::Value(ty.clone()));
}

#[test]
fn a_verified_host_field_without_a_supported_carrier_fails_linking() {
    let cancel = CancellationToken::default();
    let mut program = empty_product("kernel-host-admission");
    program
        .modules
        .extend(empty_product("kernel-host-provider").modules);
    // A standalone package delivery ships one business package; keep the
    // provider as a root-child module so the single-file wire roundtrip applies.
    program.modules[1].identity = program.modules[0].identity.child("provider").unwrap();
    program.modules[0].dependencies.push(ModuleRef::new(1));
    let array = Ty::array(Box::new(Ty::builtin(BuiltinType::I32)));
    let read = add_body(&mut program, "read", array.clone());
    let owner = DefinitionId::root(program.modules[1].identity.clone())
        .unwrap()
        .child(DefinitionKind::HostType, "Counter", 0)
        .unwrap();
    let field = HostFieldRef::new(owner.child(DefinitionKind::Field, "value", 0).unwrap()).unwrap();
    let definition = TypeDef {
        name: "Counter".into(),
        kind: TypeDefKind::Host(HostTypePolicy {
            ownership: HostTypeOwnership::HostRoot,
            reflection: HostReflectionPolicy::Hidden,
        }),
        generic_params: Vec::new(),
        bounds: Vec::new(),
        variants: Vec::new(),
        fields: vec![FieldDef {
            host_policy: Some(HostFieldPolicy { readable: true }),
            visibility: Visibility::Public,
            name: "value".into(),
            ty: array.clone(),
            mutable: false,
        }],
    };
    program.modules[1].layouts.push(Layout {
        access: Visibility::Public,
        shape: Shape::Service {
            ty: Ty::host(owner.clone()),
            binding: Key {
                owner: owner.module().clone(),
                symbol: "Counter".into(),
                arguments: vec![],
            },
            role: ServiceRole::Host,
        },
    });
    parameter(&mut program, read, &Ty::host(owner.clone()));
    let schema = TypeDeclaration {
        declaration: owner,
        definition,
    };
    program.modules[0].host_fields.push(HostField {
        owner: Ty::host(schema.declaration.clone()),
        binding: "value".into(),
        ty: array.clone(),
        read: true,
        write: false,
    });
    let body = &mut program.functions[read];
    body.refs.push(SlotType::Value(array));
    emit(
        body,
        Opcode::HostGetFieldRef,
        Operands::Field {
            receiver: 0,
            value: 1,
            field: 0,
        },
    );
    emit(body, Opcode::ReturnRef, Operands::A { a: 1 });
    let mut bindings = HostBindings::default();
    bindings.install_type::<Vec<i32>>(schema).unwrap();
    assert_eq!(
        Published::link_with_bindings(verify(program), Bindings::host(Arc::new(bindings)), &cancel)
            .unwrap_err(),
        LinkError::HostField {
            field: field.field().clone(),
            source: HostFault::UnsupportedFieldType,
        }
    );
}

fn window_program() -> CompactProgram {
    let mut program = empty_product("window-kernel");
    let string = Ty::builtin(BuiltinType::String);
    let i32_ty = Ty::builtin(BuiltinType::I32);
    let caller = add_body(&mut program, "caller", string.clone());
    let relay = add_body(&mut program, "relay", string.clone());
    let empty = add_body(&mut program, "empty", Ty::builtin(BuiltinType::Unit));
    parameter(&mut program, caller, &string);
    parameter(&mut program, relay, &string);
    parameter(&mut program, relay, &i32_ty);
    let empty_body = &mut program.functions[empty];
    empty_body.refs.push(SlotType::Value(string.clone()));
    empty_body.scalars.push(SlotType::Value(i32_ty.clone()));
    emit(
        empty_body,
        Opcode::LoadImmI,
        Operands::Imm { dst: 0, imm: 99 },
    );
    emit(empty_body, Opcode::ReturnUnit, Operands::None);
    let caller = &mut program.functions[caller];
    caller.refs.push(SlotType::Value(string.clone()));
    caller.scalars.push(SlotType::Value(i32_ty.clone()));
    caller.max_out_refs = 3;
    caller.max_out_scalars = 2;
    emit(caller, Opcode::LoadImmI, Operands::Imm { dst: 0, imm: 71 });
    emit(
        caller,
        Opcode::CallDirect,
        Operands::CallDirect {
            ref_base: 0,
            scalar_base: 0,
            result: ResultSlot::Unit,
            target: empty as u32,
        },
    );
    for _ in 0..2 {
        emit(caller, Opcode::MoveToOutScalar, Operands::Ab { a: 2, b: 0 });
        // Only slot 3 is an argument. Slot 2 stays below the callee and
        // slot 4 becomes a callee local; neither may retain the staged root.
        for a in 2..=4 {
            emit(caller, Opcode::MoveToOutRef, Operands::Ab { a, b: 0 });
        }
        emit(
            caller,
            Opcode::CallDirect,
            Operands::CallDirect {
                ref_base: 3,
                scalar_base: 2,
                result: ResultSlot::Ref(1),
                target: relay as u32,
            },
        );
    }
    emit(caller, Opcode::ReturnRef, Operands::A { a: 1 });
    let relay = &mut program.functions[relay];
    relay.refs.resize(3, SlotType::Value(string));
    relay.scalars.resize(3, SlotType::Value(i32_ty));
    emit(relay, Opcode::ReturnRef, Operands::A { a: 0 });
    program
}

fn root_string(heap: &mut GcHeap) -> TypedRoot {
    let slot = heap.alloc_leaf(1, &[0]).unwrap();
    // SAFETY: the slot was allocated by this heap and has not crossed a safepoint.
    let root = unsafe { heap.root(slot) }.unwrap();
    TypedRoot {
        root,
        ty: Ty::builtin(BuiltinType::String),
    }
}

fn assert_idle(scratch: &Scratch) {
    assert!(scratch.refs.is_empty());
    assert!(scratch.scalars.is_empty());
    assert!(scratch.frames.is_empty());
    assert!(scratch.images.is_empty());
}

#[test]
fn ref_calls_restore_banks_and_return_roots_before_the_next_allocation() {
    let cancel = CancellationToken::default();
    let mut program = window_program();
    let array = Ty::array(Box::new(Ty::builtin(BuiltinType::I32)));
    let allocate = add_body(&mut program, "allocate", array.clone());
    let body = &mut program.functions[allocate];
    body.refs.push(SlotType::Value(array.clone()));
    emit(
        body,
        Opcode::MakeArrayScalar,
        Operands::MakeArray {
            dst: 0,
            base: 0,
            count: 0,
        },
    );
    emit(body, Opcode::ReturnRef, Operands::A { a: 0 });
    let image = Published::link(verify(program), &cancel).unwrap();
    let entry = FunctionRef::new(0);
    let mut vm = Vm::dedicated(image.revision.clone(), RuntimeLimits::default());
    let foreign = root_string(&mut GcHeap::new());
    assert!(matches!(
        vm.run(entry, &[Argument::Ref(&foreign)], &cancel),
        Err(ExecutionError {
            fault: Fault::Heap(GcError::InvalidSlot),
            location: None
        })
    ));
    let heap = &mut vm.heap;
    let value = root_string(heap);
    let expected = heap.root_slot(&value.root).unwrap();
    let scratch = vm.dedicated.as_deref_mut().unwrap();
    assert_idle(scratch);
    let [caller_body, relay_body, leaf_body] = [entry, FunctionRef::new(1), FunctionRef::new(2)]
        .map(|slot| image.revision.body_index(slot).unwrap());
    let mut returns = 0;
    let mut moves = 0;
    let mut returning = false;
    let mut observe = |heap: &mut GcHeap, scratch: &mut Scratch, frame: CallFrame, op| {
        let null = GcSlot::NULL;
        match (frame.body, op) {
            (function, Opcode::LoadImmI) if function == leaf_body => {
                // Both zero-parameter banks begin after caller locals, not at operand base 0.
                assert_eq!(scratch.refs, [expected, null, null]);
                assert_eq!(scratch.scalars[..], [71, 0]);
            }
            (function, Opcode::MoveToOutScalar) if function == caller_body => {
                let result = if moves == 0 { null } else { expected };
                assert_eq!(scratch.refs, [expected, result, null, null, null]);
                assert_eq!(scratch.scalars.len(), 3);
                assert_eq!(scratch.scalars[0], 71);
                if moves == 1 {
                    assert!(heap.collection_due(), "call/return must not collect");
                }
                moves += 1;
            }
            (function, Opcode::ReturnRef) if function == relay_body => {
                let previous = if returns == 0 { null } else { expected };
                assert_eq!(
                    scratch.refs,
                    [expected, previous, null, expected, null, null]
                );
                assert_eq!(scratch.scalars.len(), 5);
                assert_eq!(scratch.scalars[frame.scalar_base as usize], 71);
                if returns == 0 {
                    // Inject unrooted garbage without collecting: neither the
                    // return nor the next call may consume this pending GC.
                    heap.collect_after_next_allocation();
                    heap.alloc_leaf(2, &[0; 128]).unwrap();
                    assert!(heap.collection_due());
                }
                returns += 1;
            }
            (function, Opcode::ReturnRef) if function == caller_body => {
                assert_eq!(scratch.refs, [expected, expected, null, null, null]);
                assert!(heap.collection_due());
                assert!(!returning);
                returning = true;
                cancel.cancel();
            }
            _ => {}
        }
    };
    let mut execution = Execution {
        actor_data: &mut Default::default(),
        conversion_limits: Default::default(),
        native: None,
        observation: None,
        tasks: None,
        image: &image.revision,
        scratch,
        heap,
        statics: &mut vm.statics,
        limits: RuntimeLimits::default(),
        cancel: &cancel,
        host: None,
        #[cfg(feature = "debugger")]
        debugger: None,
        before_instruction: Some(&mut observe),
    };
    execution.enter(entry, &[Argument::Ref(&value)]).unwrap();
    // Only the VM banks own the input until the return creates an external root.
    drop(value);
    let Value::Ref(result) = execution.run_loop(&mut FaultOrigin::Instruction).unwrap() else {
        panic!("expected exact returned reference");
    };
    drop(execution);
    assert_eq!((returns, moves), (2, 2));
    assert!(returning);
    assert!(
        cancel.check().is_err(),
        "ReturnRef must not poll cancellation"
    );
    assert_idle(scratch);
    assert_eq!(result.ty, Ty::builtin(BuiltinType::String));
    assert_eq!(heap.root_slot(&result.root).unwrap(), expected);
    assert!(heap.collection_due(), "ReturnRef must not collect");
    let pending_bytes = heap.live_bytes();

    // This no-argument entry really allocates. It cannot obtain the returned
    // value through an argument, bank or literal; only `result` keeps it alive.
    let Value::Ref(allocated) = vm
        .run(
            FunctionRef::new(allocate),
            &[],
            &CancellationToken::default(),
        )
        .unwrap()
    else {
        panic!("expected the newly allocated array");
    };
    assert_eq!(allocated.ty, array);
    assert!(
        vm.heap.live_bytes() < pending_bytes,
        "the allocation must reclaim garbage"
    );
    assert_eq!(vm.heap.root_slot(&result.root).unwrap(), expected);
    // SAFETY: the independent result root keeps this same-heap leaf alive.
    unsafe {
        assert_eq!(vm.heap.layout_tag(expected).unwrap(), 1);
        assert_eq!(vm.heap.scalars(expected).unwrap(), &[0]);
    }
    assert_idle(vm.dedicated.as_deref().unwrap());
}

#[test]
fn failed_call_reservations_keep_both_caller_banks_and_frame() {
    let cancel = CancellationToken::default();
    let image = Published::link(verify(window_program()), &cancel).unwrap();
    let mut heap = GcHeap::new();
    let root = root_string(&mut heap);
    let mut scratch = Scratch::default();
    let entry = FunctionRef::new(0);
    let args = [Argument::Ref(&root)];
    let mut fail_at_call = |_: &mut GcHeap, scratch: &mut Scratch, _: CallFrame, op| {
        if op == Opcode::CallDirect {
            scratch.fail_frame_growth = true;
        }
    };
    let mut execution = Execution {
        actor_data: &mut Default::default(),
        conversion_limits: Default::default(),
        native: None,
        observation: None,
        tasks: None,
        image: &image.revision,
        scratch: &mut scratch,
        heap: &mut heap,
        statics: &mut StaticCells::default(),
        limits: RuntimeLimits::default(),
        cancel: &cancel,
        host: None,
        #[cfg(feature = "debugger")]
        debugger: None,
        before_instruction: None,
    };
    execution.enter(entry, &args).unwrap();
    let frame = execution.scratch.frames[0];
    let slot = execution.scratch.refs[0];
    execution.scratch.refs[2..].fill(slot);
    execution.scratch.scalars.copy_from_slice(&[71, 0, 71]);
    execution.scratch.scalars.reserve_for_test(32);
    let saved_refs = execution.scratch.refs.clone();
    let saved_scalars = execution.scratch.scalars.to_vec();
    let assert_unchanged = |scratch: &Scratch| {
        assert_eq!(scratch.frames, [frame]);
        assert_eq!(scratch.refs, saved_refs);
        assert_eq!(scratch.scalars[..], saved_scalars);
    };
    let call = |execution: &mut Execution<'_>| {
        execution.admit_script_call(
            execution.image.code.body(frame.body).unwrap(),
            execution.call_handoff(frame, [3, 2]),
            ScriptCall::direct(execution.image, FunctionRef::new(1)).unwrap(),
            ResultSlot::Ref(1),
            false,
        )
    };
    let ref_capacity = execution.scratch.refs.capacity();
    execution.scratch.fail_frame_growth = true;
    for limits in [
        // Even all inherited capacity and both banks leave room for only the caller.
        RuntimeLimits {
            max_stack_bytes: 6 * size_of::<GcSlot>()
                + execution.scratch.scalars.capacity() * size_of::<u64>()
                + size_of::<CallFrame>(),
            ..RuntimeLimits::default()
        },
        // Fits both callee bank lengths and both frames, but not the inherited scalar capacity.
        RuntimeLimits {
            max_stack_bytes: 6 * size_of::<GcSlot>()
                + 5 * size_of::<u64>()
                + 2 * size_of::<CallFrame>(),
            ..RuntimeLimits::default()
        },
    ] {
        execution.limits = limits;
        assert!(matches!(call(&mut execution), Err(Fault::StackOverflow)));
        assert!(execution.scratch.fail_frame_growth);
        assert_eq!(execution.scratch.refs.capacity(), ref_capacity);
        assert_unchanged(execution.scratch);
    }
    execution.limits = RuntimeLimits::default();
    assert!(matches!(
        call(&mut execution),
        Err(Fault::AllocationFailure)
    ));
    assert!(!execution.scratch.fail_frame_growth);
    assert!(execution.scratch.refs.capacity() > ref_capacity);
    assert_unchanged(execution.scratch);

    execution.scratch.clear();
    execution.before_instruction = Some(&mut fail_at_call);
    let Err(error) = execution.run(entry, &args) else {
        panic!("expected the call's in-budget allocation failure");
    };
    assert!(matches!(error.fault, Fault::AllocationFailure));
    let location = error.location.unwrap();
    assert_eq!(location.body, image.revision.body_index(entry).unwrap());
    assert_eq!(location.pc, 1, "word PC after the entry's LoadImmI");
    assert_idle(execution.scratch);
}

#[test]
fn cancelled_reference_entry_obeys_execution_policy() {
    let verified = verify(window_program());
    let entry = FunctionRef::new(0);
    let pc = verified.instructions(entry).unwrap()[0].start_pc;
    let image = Published::link(verified, &CancellationToken::default()).unwrap();
    let mut heap = GcHeap::new();
    let value = root_string(&mut heap);
    let expected = heap.root_slot(value.root()).unwrap();
    let mut scratch = Scratch::default();
    let cancel = CancellationToken::default();
    cancel.cancel();
    let mut dispatched = false;
    let mut observe = |_: &mut GcHeap, _: &mut Scratch, _: CallFrame, _: Opcode| {
        dispatched = true;
    };
    let mut execution = Execution {
        actor_data: &mut Default::default(),
        conversion_limits: Default::default(),
        native: None,
        observation: None,
        tasks: None,
        image: &image.revision,
        scratch: &mut scratch,
        heap: &mut heap,
        statics: &mut StaticCells::default(),
        limits: RuntimeLimits::default(),
        cancel: &cancel,
        host: None,
        #[cfg(feature = "debugger")]
        debugger: None,
        before_instruction: Some(&mut observe),
    };
    let result = execution.run(entry, &[Argument::Ref(&value)]);
    assert_idle(execution.scratch);
    if EXECUTION_CANCELLATION {
        let Err(error) = result else {
            panic!("pre-cancelled entry must fail when execution checks are enabled");
        };
        assert!(matches!(error.fault, Fault::Cancelled));
        let location = error.location.unwrap();
        assert_eq!(
            (location.body, location.pc),
            (image.revision.body_index(entry).unwrap(), pc)
        );
    } else {
        let Ok(Value::Ref(result)) = result else {
            panic!("disabled cancellation must allow the finite reference calls");
        };
        assert_eq!(execution.heap.root_slot(result.root()).unwrap(), expected);
        assert_eq!(result.ty(), value.ty());
    }
    drop(execution);
    assert_eq!(dispatched, !EXECUTION_CANCELLATION);
    assert!(cancel.check().is_err());
}

#[test]
fn unit_argument_is_validated_and_uses_the_scalar_bank() {
    let cancel = CancellationToken::default();
    let unit = Ty::builtin(BuiltinType::Unit);
    let mut program = empty_product("unit-argument");
    let slot = add_body(&mut program, "consume", unit.clone());
    parameter(&mut program, slot, &unit);
    emit(
        &mut program.functions[slot],
        Opcode::ReturnUnit,
        Operands::None,
    );
    let id = program.functions[slot].identity.clone();
    let image = Published::link(verify(program), &cancel).unwrap();
    let entry = image.bind_named(&id).unwrap();
    let mut vm = Vm::dedicated(image.revision, RuntimeLimits::default());
    assert!(matches!(
        vm.run_named(&entry, &[Argument::Unit], &cancel),
        Ok(Value::Unit)
    ));
    assert!(
        matches!(vm.run_named(&entry, &[Argument::Scalar(1)], &cancel), Err(error) if matches!(error.fault, Fault::InvalidEntry))
    );
}
