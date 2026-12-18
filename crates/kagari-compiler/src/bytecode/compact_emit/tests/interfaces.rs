mod foreign_result;
mod reboxing;

use super::source::{function_index, mir_with_level, replace};
use crate::bytecode::compact_emit::{emit, emit_with_level};
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_bytecode::{
    program::{CompactProgram, CompactTarget},
    verify::{VerifiedCompactProgram, VerifyError},
    wire,
    word::{DecodedInstruction, Opcode, Operands, ResultSlot},
};
use kagari_exec::{
    call_contracts::construction::evidence::ConstructionSelection,
    exec_types::PublicItem,
    ids::FunctionRef,
    updates::{BodyRecord, CallRequirement, CanonicalOperand},
};
use kagari_mir::passes::OptLevel;
use kagari_types::{scalar::BuiltinType, ty::Ty};
use std::slice;

const INTERFACES: &str = include_str!("../../../../tests/fixtures/compact-interfaces.kgr");
const DEAD_CONSTRUCTION: &str =
    include_str!("../../../../tests/fixtures/compact-dead-construction.kgr");

#[test]
fn checked_struct_witness_and_dynamic_call_roundtrip() {
    let cancel = CancellationToken::default();
    let mir = mir_with_level(INTERFACES, OptLevel::None);
    for level in [OptLevel::None, OptLevel::Release] {
        let program = emit_with_level(&mir, level, &cancel).unwrap();
        let bytes = wire::encode(&program, &cancel).unwrap();
        let verified =
            VerifiedCompactProgram::new(wire::decode(&bytes, &cancel).unwrap(), &cancel).unwrap();
        let main = function_id(&program, "main");
        let invoke = function_id(&program, "invoke");
        let main_code = verified.instructions(main).unwrap();
        let create = instruction(main_code, Opcode::MakeInterface);
        let Operands::MakeInterface { table, .. } = create.operands else {
            unreachable!()
        };
        let vtable_index = table as usize;
        let (table, abi) = verified.interface_vtable(main, table).unwrap();
        assert_eq!(verified.owner_module(main), Some(program.root));
        let [
            CompactTarget::Function(read),
            CompactTarget::Function(snapshot),
        ] = table.targets.as_slice()
        else {
            panic!("expected two script methods in trait slot order")
        };
        let i32_ty = Ty::builtin(BuiltinType::I32);
        for (id, name, arg, result) in [
            (*read, "read", &i32_ty, &i32_ty),
            (*snapshot, "snapshot", &abi.for_type, &abi.for_type),
        ] {
            let target = verified.function(id).unwrap();
            assert_eq!(
                target.identity.declaration.parent(),
                table.application.key.authored()
            );
            assert_eq!(
                target.identity.declaration.kind(),
                Some(DefinitionKind::Method)
            );
            assert_eq!(target.identity.declaration.name(), Some(name));
            assert_eq!(target.signature.params, [abi.for_type.clone(), arg.clone()]);
            assert_eq!(&target.signature.result, result);
        }
        assert!(instruction(main_code, Opcode::MakeStruct).start_pc < create.start_pc);
        let code = verified.instructions(invoke).unwrap();
        let call = instruction(code, Opcode::CallInterface);
        let Operands::CallInterface {
            receiver,
            ref_base,
            scalar_base,
            contract,
            result: ResultSlot::Scalar(_),
        } = call.operands
        else {
            panic!("expected typed dynamic call")
        };
        let invoke_body = verified.function(invoke).unwrap();
        assert_eq!(
            invoke_body.refs[receiver as usize].semantic_type(),
            &abi.trait_type
        );
        assert_eq!(ref_base, 0);
        assert_eq!(invoke_body.max_out_refs, 0);
        assert_eq!(invoke_body.max_out_scalars, 1);
        assert_eq!(scalar_base as usize, invoke_body.scalars.len());
        assert!(instruction(code, Opcode::MoveToOutScalar).start_pc < call.start_pc);
        let call = verified.interface_call(invoke, contract).unwrap();
        assert_eq!(Ty::interface(call.interface.clone()), abi.trait_type);
        assert_eq!(call.method_slot, 0);

        let make_evidence = evidence(&program, main);
        let site = make_evidence
            .actual_instructions
            .iter()
            .find(|site| site.opcode == Opcode::MakeInterface as u32)
            .unwrap();
        assert_eq!(
            site.operands[2],
            CanonicalOperand::Table(table.application.clone())
        );
        assert!(make_evidence.requirement.calls.iter().any(|edge| matches!(edge, CallRequirement::Construction(witness)
            if witness.requirement.receiver == abi.for_type && matches!(&witness.selection, ConstructionSelection::Declared { implementation, .. } if implementation == &table.application))));
        let call_evidence = evidence(&program, invoke);
        assert!(
            call_evidence
                .requirement
                .calls
                .contains(&CallRequirement::Interface(Box::new(call.clone())))
        );
        let site = call_evidence
            .actual_instructions
            .iter()
            .find(|site| site.opcode == Opcode::CallInterface as u32)
            .unwrap();
        assert!(
            matches!(site.operands.last(), Some(CanonicalOperand::Declaration(member)) if member.parent() == Some(&call.interface.declaration) && member.name() == Some("read"))
        );

        let invoke_snapshot = function_id(&program, "invoke_snapshot");
        let code = verified.instructions(invoke_snapshot).unwrap();
        let site = instruction(code, Opcode::CallInterface);
        let Operands::CallInterface {
            ref_base,
            contract,
            result: ResultSlot::Ref(_),
            ..
        } = site.operands
        else {
            panic!("expected reference result from the second method")
        };
        let body = verified.function(invoke_snapshot).unwrap();
        assert_eq!(body.max_out_refs, 1);
        assert_eq!(body.max_out_scalars, 0);
        assert_eq!(ref_base as usize, body.refs.len());
        assert!(instruction(code, Opcode::MoveToOutRef).start_pc < site.start_pc);
        let call = verified.interface_call(invoke_snapshot, contract).unwrap();
        assert_eq!(Ty::interface(call.interface.clone()), abi.trait_type);
        assert_eq!(call.method_slot, 1);
        let record = evidence(&program, invoke_snapshot);
        let site = record
            .actual_instructions
            .iter()
            .find(|site| site.opcode == Opcode::CallInterface as u32)
            .unwrap();
        assert!(
            matches!(site.operands.last(), Some(CanonicalOperand::Declaration(member)) if member.parent() == Some(&call.interface.declaration) && member.name() == Some("snapshot"))
        );
        let abi_index = verified.program().modules[program.root.index()].contract.public_items
            .iter().position(|item| matches!(item, PublicItem::InterfaceTable(candidate) if candidate.as_ref() == abi)).unwrap();
        let original_words = verified.function(main).unwrap().words.as_ptr();
        let parts = verified.into_parts();
        assert_eq!(parts.owners[main.index()], program.root);
        assert_eq!(
            parts.vtable_abis[program.root.index()][vtable_index].declaration,
            abi_index
        );
        assert_eq!(
            parts.program.functions[main.index()].words.as_ptr(),
            original_words
        );
    }
}

#[test]
fn release_keeps_the_historical_construction_demand_without_a_construction_instruction() {
    let cancel = CancellationToken::default();
    let mir = mir_with_level(DEAD_CONSTRUCTION, OptLevel::Release);
    let mut product = emit_with_level(&mir, OptLevel::Release, &cancel).unwrap();
    let id = function_id(&product, "dead_construction");
    let demand = evidence(&product, id)
        .requirement
        .calls
        .iter()
        .find(|edge| matches!(edge, CallRequirement::Construction(_)))
        .unwrap();
    // A retained selection is an explicit promise to supply the table, even
    // after the originating body no longer carries the call.
    let mut retained = product.clone();
    retained.update_evidence.selections.push(demand.clone());
    let body = retained
        .update_evidence
        .bodies
        .iter_mut()
        .find(|body| body.requirement.origin == retained.functions[id.index()].identity)
        .unwrap();
    body.requirement.calls.retain(|call| call != demand);
    let bytes = wire::encode(&retained, &cancel).unwrap();
    let loaded =
        VerifiedCompactProgram::new(wire::decode(&bytes, &cancel).unwrap(), &cancel).unwrap();
    assert_eq!(
        &loaded.program().update_evidence.selections,
        slice::from_ref(demand)
    );
    retained.modules[retained.root.index()].vtables.clear();
    assert_eq!(
        VerifiedCompactProgram::new(retained, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("compact update evidence"),
    );
    // A dead instruction's preoptimization edge alone grants no such promise.
    product.modules[product.root.index()].vtables.clear();
    let verified = VerifiedCompactProgram::new(product, &cancel).unwrap();
    assert!(
        !verified
            .instructions(id)
            .unwrap()
            .iter()
            .any(|op| op.opcode == Opcode::MakeInterface)
    );
}

#[test]
fn bounded_parent_table_requires_its_own_exact_witness() {
    let cancel = CancellationToken::default();
    let source = include_str!("../../../../tests/fixtures/compact-bounded-parent.kgr");
    let mir = mir_with_level(source, OptLevel::Release);
    let program = emit(&mir, &cancel).unwrap();
    let bytes = wire::encode(&program, &cancel).unwrap();
    let mut decoded = wire::decode(&bytes, &cancel).unwrap();
    VerifiedCompactProgram::new(decoded.clone(), &cancel).unwrap();

    let mut removed = 0;
    for body in &mut decoded.update_evidence.bodies {
        body.requirement.calls.retain(|call| {
            if let CallRequirement::Construction(witness) = call
                && witness.requirement.interface.declaration.name() == Some("Parent")
            {
                assert!(
                    matches!(&witness.selection, ConstructionSelection::Declared {
                    constructions, ..
                } if constructions.iter().any(|bound|
                    bound.requirement.interface.declaration.name() == Some("KeyProof")))
                );
                removed += 1;
                return false;
            }
            true
        });
    }
    assert_eq!(removed, 1);
    assert_eq!(
        VerifiedCompactProgram::new(decoded, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("compact interface construction witness"),
    );
}

#[test]
fn interface_admission_rejects_wrong_witness_and_call_evidence() {
    let cancel = CancellationToken::default();
    let mir = mir_with_level(INTERFACES, OptLevel::None);
    let program = emit(&mir, &cancel).unwrap();
    let verified = VerifiedCompactProgram::new(program.clone(), &cancel).unwrap();
    let main = function_id(&program, "main");
    let invoke = function_id(&program, "invoke");
    let raw = function_id(&program, "snapshot_raw");
    let root = program.root.index();
    let reject = |program, error| {
        assert_eq!(
            VerifiedCompactProgram::new(program, &cancel).unwrap_err(),
            VerifyError::InvalidProduct(error)
        )
    };
    let mut wrong_target = program.clone();
    let targets = &mut wrong_target.modules[root].vtables[0].targets;
    let CompactTarget::Function(target) = targets[1] else {
        unreachable!()
    };
    assert_eq!(
        verified.function(target).unwrap().signature,
        verified.function(raw).unwrap().signature
    );
    targets[1] = CompactTarget::Function(raw);
    reject(wrong_target, "compact interface target identity or role");

    let mut native_target = program.clone();
    native_target.modules[root].vtables[0].targets[1] = CompactTarget::Native(0);
    reject(native_target, "compact interface target identity or role");

    let mut missing_target = program.clone();
    missing_target.modules[root].vtables[0].targets.pop();
    reject(missing_target, "compact interface method table arity");

    let create = instruction(verified.instructions(main).unwrap(), Opcode::MakeInterface);
    let Operands::MakeInterface {
        dst, bank, table, ..
    } = create.operands
    else {
        unreachable!()
    };
    let mut wrong_receiver = program.clone();
    replace(
        &mut wrong_receiver.functions[main.index()],
        create,
        Operands::MakeInterface {
            dst,
            receiver: dst,
            bank,
            table,
        },
    );
    reject(wrong_receiver, "local operand exact type");

    let mut incorrect_witness = program.clone();
    let evidence = incorrect_witness
        .update_evidence
        .bodies
        .iter_mut()
        .find(|record| record.requirement.origin == program.functions[main.index()].identity)
        .unwrap();
    let witness = evidence
        .requirement
        .calls
        .iter_mut()
        .find_map(|edge| match edge {
            CallRequirement::Construction(witness) => Some(witness),
            _ => None,
        })
        .unwrap();
    witness.requirement.receiver = Ty::builtin(BuiltinType::I32);
    reject(
        incorrect_witness,
        "compact construction differs from its checked table",
    );

    let code = verified.instructions(invoke).unwrap();
    let call = instruction(code, Opcode::CallInterface);
    let Operands::CallInterface {
        receiver,
        ref_base,
        scalar_base,
        result,
        contract,
    } = call.operands
    else {
        unreachable!()
    };
    let mut wrong_slot = program.clone();
    wrong_slot.functions[invoke.index()].interface_calls[contract as usize].method_slot = 2;
    reject(wrong_slot, "compact interface method slot");

    let mut wrong_contract = program;
    let bad_index = wrong_contract.functions[invoke.index()]
        .interface_calls
        .len() as u32;
    assert_ne!(bad_index, contract);
    replace(
        &mut wrong_contract.functions[invoke.index()],
        call,
        Operands::CallInterface {
            receiver,
            ref_base,
            scalar_base,
            result,
            contract: bad_index,
        },
    );
    reject(wrong_contract, "interface call contract index");
}

fn function_id(program: &CompactProgram, name: &str) -> FunctionRef {
    FunctionRef::new(function_index(&program.functions, name))
}

fn instruction(code: &[DecodedInstruction], opcode: Opcode) -> &DecodedInstruction {
    code.iter().find(|op| op.opcode == opcode).unwrap()
}

fn evidence(program: &CompactProgram, function: FunctionRef) -> &BodyRecord {
    program
        .update_evidence
        .bodies
        .iter()
        .find(|record| record.requirement.origin == program.functions[function.index()].identity)
        .unwrap()
}
