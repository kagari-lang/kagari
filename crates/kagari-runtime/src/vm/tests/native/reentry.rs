use std::{
    cell::Cell,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
};

use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_bytecode::{
    program::ConstantOperand,
    program::{CompactProgram, SlotType, TypedConstant},
    word::{Opcode, Operands, ResultSlot},
};
use kagari_exec::{
    exec_types::{
        ClosureKind, GeneratedEntry,
        named::{NamedContract, NamedDeclaration},
    },
    ids::FunctionRef,
    statics::{StaticContract, StaticDescriptor},
    updates::{
        BodyClassification, CanonicalInstruction, CanonicalOperand, InitializerCode, SourceRecord,
        SourceToken, StaticInitializer,
    },
};
use kagari_types::{scalar::BuiltinType, ty::Ty, visibility::Visibility};

use crate::{
    code::{
        Bindings, ClosureTarget, StagedProgram,
        tests::{add_body, emit, empty_product, i32_constant, verify},
    },
    heap::GcHeap,
    native::binding::{NativeBindings, typed},
    vm::{
        CallFrame, EntryArguments, Execution, Limits, Scratch, Value, Vm,
        reentry::ScopedReturn,
        tests::{assert_idle, compile, function, parameter},
    },
};

use super::{Drive, drive_import, reentry_provider};

const ARRAYS: &str = include_str!("../../../../tests/fixtures/compact-kernel-arrays.kgr");
const PREFIX: &str = "outer";
const OUT_REF: u32 = 4;
const OUT_SCALAR: u32 = 2;

fn add_initializer(program: &mut CompactProgram, name: &str, ty: Ty) -> (usize, u32) {
    let index = add_body(program, name, ty.clone());
    let module = &mut program.modules[0];
    let named = module.contract.named_declarations.pop().unwrap();
    let declaration = named
        .declaration
        .parent()
        .unwrap()
        .child(DefinitionKind::Static, name, 0)
        .unwrap();
    let slot = module.statics.len() as u32;
    module.statics.push(StaticDescriptor {
        contract: StaticContract {
            supplier: module.identity.clone(),
            declaration: declaration.clone(),
            name: name.into(),
            ty,
            mutable: false,
            visibility: Visibility::Private,
        },
        initializer: FunctionRef::new(index),
    });
    let identity = &mut program.functions[index].identity;
    identity.declaration = declaration.clone();
    let evidence = &mut program.update_evidence;
    let body = evidence.bodies.last_mut().unwrap();
    body.classification = BodyClassification::StaticInitializer(declaration.clone());
    body.requirement.origin = identity.clone();
    let source = evidence.sources.last_mut().unwrap();
    source.declaration = declaration.clone();
    source.bodies[0] = identity.clone();
    source.tokens.push(SourceToken {
        kind: 0,
        text: name.into(),
    });
    evidence
        .initializers
        .push(StaticInitializer { declaration });
    (index, slot)
}

fn reentry_product() -> (CompactProgram, NativeBindings) {
    let mut program = empty_product("native-reentry-banks");
    let int = Ty::builtin(BuiltinType::I32);
    let string = Ty::builtin(BuiltinType::String);
    let run = add_body(&mut program, "run", string.clone());
    let callback = add_body(&mut program, "callback", int.clone());
    parameter(&mut program, callback, "step", &int);
    let (broken, broken_slot) = add_initializer(&mut program, "broken", int.clone());
    let (recover, recover_slot) = add_initializer(&mut program, "recovered", string.clone());
    let owner = program.functions[recover].identity.clone();
    let closure = &mut program.functions[callback].identity;
    let declaration = closure.declaration.clone();
    closure.declaration = declaration.parent().unwrap().clone();
    closure.generated = Some(
        GeneratedEntry::Closure {
            owner: Arc::new(owner.clone()),
            site: 1,
            kind: ClosureKind::Sync,
        }
        .into(),
    );
    program.modules[0]
        .contract
        .named_declarations
        .retain(|record| record.declaration != declaration);
    let evidence = &mut program.update_evidence;
    evidence.bodies[callback].classification = BodyClassification::Closure(owner.clone());
    evidence.bodies[callback].requirement.origin = closure.clone();
    evidence
        .sources
        .retain(|source| source.declaration != declaration);
    evidence
        .sources
        .iter_mut()
        .find(|source| source.declaration == owner.declaration)
        .unwrap()
        .bodies
        .push(closure.clone());

    let module = &mut program.modules[0];
    let import = drive_import(&module.identity);
    let callback_type = import.signature.params[1].clone();
    let authorized = reentry_provider(module.identity.clone())
        .native_declarations
        .pop()
        .unwrap();
    let mut bindings = NativeBindings::default();
    bindings
        .bind_operation(authorized.clone(), typed::<Drive>())
        .unwrap();
    module.contract.named_declarations.push(NamedDeclaration {
        declaration: authorized.declaration.clone(),
        visibility: Visibility::Private,
        ambiguous_local_body: None,
        contract: NamedContract::Function(authorized.function.clone()),
    });
    program.update_evidence.sources.push(SourceRecord {
        declaration: authorized.declaration.clone(),
        tokens: vec![],
        inputs: vec![],
        calls: vec![],
        bodies: vec![],
    });
    module.contract.native_declarations.push(authorized);
    module.native_imports.push(import);
    module.constants.extend([
        TypedConstant {
            ty: BuiltinType::String,
            value: ConstantOperand::Str(PREFIX.into()),
        },
        i32_constant(i32::MAX),
    ]);

    let body = &mut program.functions[run];
    body.refs.push(SlotType::Value(string.clone()));
    emit(
        body,
        Opcode::LoadStaticRef,
        Operands::Index {
            reg: 0,
            index: recover_slot,
        },
    );
    emit(body, Opcode::ReturnRef, Operands::A { a: 0 });

    let body = &mut program.functions[callback];
    // A single nested admission exceeds both small outer capacities.
    body.refs.resize(32, SlotType::Value(string.clone()));
    body.scalars.resize(32, SlotType::Value(int.clone()));
    emit(
        body,
        Opcode::JumpIfLtI32Imm,
        Operands::CompareBranchImm {
            lhs: 0,
            imm: 0,
            invert: false,
            offset: 4,
        },
    );
    emit(
        body,
        Opcode::AddI32Imm,
        Operands::AluImm {
            dst: 1,
            lhs: 0,
            imm: 40,
        },
    );
    emit(body, Opcode::ReturnScalar, Operands::A { a: 1 });
    emit(
        body,
        Opcode::LoadStaticScalar,
        Operands::Index {
            reg: 1,
            index: broken_slot,
        },
    );
    emit(body, Opcode::ReturnScalar, Operands::A { a: 1 });

    let body = &mut program.functions[broken];
    body.scalars.push(SlotType::Value(int.clone()));
    emit(
        body,
        Opcode::LoadConst,
        Operands::Index { reg: 0, index: 1 },
    );
    emit(
        body,
        Opcode::AddI32Imm,
        Operands::AluImm {
            dst: 0,
            lhs: 0,
            imm: 1,
        },
    );
    emit(body, Opcode::ReturnScalar, Operands::A { a: 0 });

    let body = &mut program.functions[recover];
    body.refs
        .extend([string.clone(), Ty::array(Box::new(string)), callback_type].map(SlotType::Value));
    body.scalars.push(SlotType::Value(int));
    body.max_out_refs = 3;
    body.max_out_scalars = 2;
    emit(
        body,
        Opcode::LoadString,
        Operands::Index { reg: 0, index: 0 },
    );
    emit(body, Opcode::MoveToOutRef, Operands::Ab { a: 3, b: 0 });
    emit(
        body,
        Opcode::StrConcatN,
        Operands::StrConcatN {
            dst: 0,
            base: 3,
            array: 1,
            count: 1,
        },
    );
    emit(
        body,
        Opcode::MakeClosure,
        Operands::MakeClosure {
            dst: 2,
            ref_base: 0,
            scalar_base: 0,
            target: callback as u32,
        },
    );
    emit(body, Opcode::LoadImmI, Operands::Imm { dst: 0, imm: 40 });
    emit(
        body,
        Opcode::MoveToOutRef,
        Operands::Ab { a: OUT_REF, b: 0 },
    );
    // The staged slot, not a literal, local alias or external lease, roots the heap String.
    emit(
        body,
        Opcode::LoadString,
        Operands::Index { reg: 0, index: 0 },
    );
    emit(
        body,
        Opcode::MoveToOutRef,
        Operands::Ab {
            a: OUT_REF + 1,
            b: 2,
        },
    );
    emit(
        body,
        Opcode::MoveToOutScalar,
        Operands::Ab {
            a: OUT_SCALAR,
            b: 0,
        },
    );
    emit(
        body,
        Opcode::CallNative,
        Operands::CallNative {
            ref_base: OUT_REF,
            scalar_base: OUT_SCALAR,
            result: ResultSlot::Ref(0),
            import: 0,
        },
    );
    emit(body, Opcode::ReturnRef, Operands::A { a: 0 });
    // The synthetic source has a recipe for each initializer and its nested closure.
    // Compact projection independently decodes the emitted instructions.
    for body in &mut program.update_evidence.bodies {
        if body.belongs_to_initializer() {
            body.initializer_code = Some(InitializerCode {
                format: 1,
                instructions: vec![CanonicalInstruction {
                    opcode: 1,
                    operands: vec![CanonicalOperand::Application(
                        body.requirement.origin.clone(),
                    )],
                }],
            });
        }
    }
    (program, bindings)
}

#[test]
fn native_reentry_rebases_both_live_banks_and_recovers_after_inner_trap() {
    let cancel = CancellationToken::default();
    let (draft, bindings) = reentry_product();
    let verified = verify(draft);
    let (run, _) = function(&verified, "run");
    let linked = StagedProgram::link_with_bindings(
        verified,
        Bindings {
            native: Some(Arc::new(bindings)),
            ..Bindings::default()
        },
        &cancel,
    )
    .unwrap();
    let mut vm = Vm::dedicated(linked.image.clone(), Limits::default());
    vm.adopt().unwrap();

    let mut outer = None;
    let mut collected = false;
    let mut resumed = false;
    let mut observe = |heap: &mut GcHeap, scratch: &mut Scratch, frame: CallFrame, op| {
        let caps = [scratch.refs.capacity(), scratch.scalars.capacity()];
        let addrs = [
            scratch.refs.as_ptr().addr(),
            scratch.scalars.as_ptr().addr(),
        ];
        match (scratch.reentry_depth, op) {
            (1, Opcode::CallNative) => {
                let index = (frame.ref_base + OUT_REF) as usize;
                let prefix = scratch.refs[index];
                assert_eq!(
                    scratch.refs.iter().filter(|&&slot| slot == prefix).count(),
                    1
                );
                assert_eq!(
                    scratch.scalars[(frame.scalar_base + OUT_SCALAR) as usize],
                    40
                );
                assert!(
                    outer
                        .replace((frame.body, index, prefix, caps, addrs))
                        .is_none()
                );
            }
            (2, Opcode::AddI32Imm) if !collected => {
                assert_eq!(scratch.scalars[frame.scalar_base as usize], i32::MAX as u64);
                let (_, index, prefix, old_caps, old_addrs) = outer.unwrap();
                assert!(caps.into_iter().zip(old_caps).all(|(now, old)| now > old));
                assert!(
                    addrs
                        .into_iter()
                        .zip(old_addrs)
                        .all(|(now, old)| now != old)
                );
                assert_eq!(scratch.refs[index], prefix);
                // SAFETY: the active bank contains both the suspended Native's
                // sole prefix root and the nested frames' live roots.
                unsafe { heap.collect(&scratch.refs) }.unwrap();
                collected = true;
            }
            (1, Opcode::ReturnRef) if outer.is_some_and(|(body, ..)| body == frame.body) => {
                assert!(collected);
                assert_eq!(scratch.scalars[frame.scalar_base as usize], 40);
                assert!(scratch.refs[(frame.ref_base + OUT_REF) as usize].is_null());
                resumed = true;
            }
            _ => {}
        }
    };
    let mut scratch = Scratch::default();
    let slot = Execution {
        native: None,
        observation: None,
        tasks: None,
        image: &linked.image,
        scratch: &mut scratch,
        heap: &mut vm.heap,
        statics: &mut vm.statics,
        limits: vm.limits,
        cancel: &cancel,
        host: None,
        before_instruction: Some(&mut observe),
    }
    .with_temp_roots(|execution| {
        let result_slot = execution.heap.scoped_reserve(1).unwrap();
        let result = execution
            .reenter_scoped(
                ClosureTarget::Named(run),
                EntryArguments::Ingress(&[]),
                Some(result_slot),
            )
            .unwrap();
        assert!(matches!(result, ScopedReturn::Ref));
        let slot = execution.heap.scoped_slot(result_slot);
        // SAFETY: the caller's result slot keeps the returned String live.
        assert_eq!(
            unsafe { execution.heap.string(slot) }.unwrap(),
            "outer: 40+2=42"
        );
        slot // The initialized static independently keeps this slot live.
    });
    assert!(resumed);
    assert_idle(&scratch);
    assert_eq!(scratch.reentry_depth, 0);
    let Value::Ref(cached) = vm.run(run, &[], &cancel).unwrap() else {
        panic!("expected the initialized static");
    };
    assert_eq!(vm.heap.root_slot(cached.root()).unwrap(), slot);
}

#[test]
fn scoped_callback_return_survives_gc_and_can_feed_a_scalar_callback() {
    let cancel = CancellationToken::default();
    let product = compile(ARRAYS);
    let identities = ["make_numbers", "read_number"].map(|name| function(&product, name).1);
    let linked = StagedProgram::link(product, &cancel).unwrap();
    let [make, read] = identities.map(|identity| linked.function_ref(&identity).unwrap());
    let target = ClosureTarget::Exact(linked.image.body_index(make).unwrap());
    let mut vm = Vm::dedicated(linked.image, Limits::default());
    vm.adopt().unwrap();
    let bytes = vm.heap.live_bytes();
    vm.with_execution([0, 0], &cancel, |execution| {
        execution.with_temp_roots(|execution| {
            let result_slot = execution.heap.scoped_reserve(1).unwrap();
            let result = execution
                .reenter_scoped(target, EntryArguments::Ingress(&[]), Some(result_slot))
                .unwrap();
            assert!(matches!(result, ScopedReturn::Ref));
            assert_idle(execution.scratch);
            let array = execution.heap.scoped_slot(result_slot);
            assert!(!array.is_null());
            // SAFETY: the temporary result is the only root of the fresh array;
            // the weak witness has not been through a sweep since it was read.
            unsafe {
                execution.heap.collect_with_weak(&[], |marked| {
                    assert!(marked.is_marked(array));
                })
            }
            .unwrap();
            let result = execution
                .reenter_scoped(
                    ClosureTarget::Named(read),
                    EntryArguments::Selected {
                        refs: &[array],
                        scalars: &[1],
                    },
                    None,
                )
                .unwrap();
            assert!(matches!(result, ScopedReturn::Scalar(8)));
            assert_eq!(execution.heap.scoped_slot(result_slot), array);
        });
        assert_idle(execution.scratch);
    });
    // SAFETY: no VM frames or scoped handles remain.
    unsafe { vm.heap.collect(&[]) }.unwrap();
    assert_eq!(vm.heap.live_bytes(), bytes);
}

#[test]
fn scoped_callback_unwind_cleans_up_and_return_does_not_poll_cancellation() {
    let cancel = CancellationToken::default();
    let product = compile(ARRAYS);
    let make = function(&product, "make_numbers").1;
    let linked = StagedProgram::link(product, &cancel).unwrap();
    let target = ClosureTarget::Named(linked.function_ref(&make).unwrap());
    let mut vm = Vm::dedicated(linked.image.clone(), Limits::default());
    vm.adopt().unwrap();
    let panic_at_return = Cell::new(true);
    let mut observe = |_: &mut GcHeap, _: &mut Scratch, _: CallFrame, op| {
        if op == Opcode::ReturnRef {
            assert!(!panic_at_return.get(), "unwind at callback return");
            cancel.cancel();
        }
    };
    let mut scratch = Scratch::default();
    let mut execution = Execution {
        native: None,
        observation: None,
        image: &linked.image,
        scratch: &mut scratch,
        heap: &mut vm.heap,
        statics: &mut vm.statics,
        limits: vm.limits,
        cancel: &cancel,
        host: None,
        tasks: None,
        before_instruction: Some(&mut observe),
    };
    let base = execution.heap.scoped_base();
    execution.with_temp_roots(|execution| {
        let result_slot = execution.heap.scoped_reserve(1).unwrap();
        let args = EntryArguments::Ingress(&[]);
        let unwound = catch_unwind(AssertUnwindSafe(|| {
            execution.with_temp_roots(|execution| {
                execution.heap.scoped_reserve(1).unwrap();
                execution.reenter_scoped(target, args, Some(result_slot))
            })
        }));
        assert!(unwound.is_err());
        assert_idle(execution.scratch);
        assert_eq!(execution.scratch.reentry_depth, 0);
        assert_eq!(execution.heap.scoped_base(), base + 1);
        assert!(execution.heap.scoped_slot(result_slot).is_null());

        panic_at_return.set(false);
        let result = execution.reenter_scoped(target, args, Some(result_slot));
        assert!(matches!(result, Ok(ScopedReturn::Ref)));
        assert!(cancel.check().is_err());
        assert_idle(execution.scratch);
        assert_eq!(execution.scratch.reentry_depth, 0);
        let slot = execution.heap.scoped_slot(result_slot);
        assert!(!slot.is_null());
        // SAFETY: the outer scoped result owns the successfully returned array.
        assert_eq!(unsafe { execution.heap.scalars(slot) }.unwrap(), &[3, 8]);
    });
    assert_eq!(execution.heap.scoped_base(), base);
}
