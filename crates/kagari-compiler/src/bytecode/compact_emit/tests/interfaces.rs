use super::source::{function_index, mir_with_level, replace};
use crate::bytecode::compact_emit::{emit, emit_with_level};
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_bytecode::compact::{
    program::{CompactProgram, CompactTarget},
    verify::{VerifiedCompactProgram, VerifyError},
    wire,
    word::{DecodedInstruction, Opcode, Operands, ResultSlot},
};
use kagari_exec::{
    call_contracts::construction::evidence::ConstructionSelection,
    ids::FunctionRef,
    updates::{BodyRecord, CallRequirement, CanonicalOperand},
};
use kagari_mir::passes::OptLevel;
use kagari_types::{scalar::BuiltinType, ty::Ty};

const INTERFACES: &str = include_str!("../../../../tests/fixtures/compact-interfaces.kgr");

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
        let (table, abi) = verified.interface_vtable(main, table).unwrap();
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
        assert_eq!(
            call_evidence.requirement.calls[contract as usize],
            CallRequirement::Interface(Box::new(call.clone()))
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
    }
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
    reject(native_target, "compact interface requires script targets");

    let mut missing_target = program.clone();
    missing_target.modules[root].vtables[0].targets.pop();
    reject(missing_target, "compact interface method table arity");

    let create = instruction(verified.instructions(main).unwrap(), Opcode::MakeInterface);
    let Operands::MakeInterface { dst, table, .. } = create.operands else {
        unreachable!()
    };
    let mut wrong_receiver = program.clone();
    replace(
        &mut wrong_receiver.functions[main.index()],
        create,
        Operands::MakeInterface {
            dst,
            receiver: dst,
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
    let record_index = program
        .update_evidence
        .bodies
        .iter()
        .position(|record| record.requirement.origin == program.functions[invoke.index()].identity)
        .unwrap();
    let mut wrong_slot = program.clone();
    let CallRequirement::Interface(method) = &mut wrong_slot.update_evidence.bodies[record_index]
        .requirement
        .calls[contract as usize]
    else {
        unreachable!()
    };
    method.method_slot = 2;
    reject(wrong_slot, "compact interface method slot");

    let mut wrong_contract = program;
    let record = &mut wrong_contract.update_evidence.bodies[record_index];
    let bad_index = record.requirement.calls.len() as u32;
    record
        .requirement
        .calls
        .push(CallRequirement::Layout(Ty::builtin(BuiltinType::I32)));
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
    reject(wrong_contract, "interface call contract index or kind");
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
