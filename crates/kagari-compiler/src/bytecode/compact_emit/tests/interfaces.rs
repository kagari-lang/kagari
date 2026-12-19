mod foreign_result;
mod reboxing;

use super::source::{function_index, mir_with_level, replace};
use crate::bytecode::compact_emit::{emit, emit_with_level};
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_bytecode::{
    evidence::Demands,
    program::{
        CompactProgram, CompactTarget, CompactVTable,
        contract::{Row, Table},
        sections::Demand,
    },
    verify::{VerifiedCompactProgram, VerifyError},
    wire,
    word::{DecodedInstruction, Opcode, Operands, ResultSlot},
};
use kagari_exec::{ids::FunctionRef, updates::limits::Budget};
use kagari_mir::passes::OptLevel;
use kagari_runtime::compact::Engine;
use kagari_types::{scalar::BuiltinType, ty::Ty};
use std::assert_matches;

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
        let table = verified.interface_vtable(main, table).unwrap();
        let abi = &verified.tables(program.root).unwrap()[vtable_index];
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
            (*snapshot, "snapshot", &abi.receiver, &abi.receiver),
        ] {
            let target = verified.function(id).unwrap();
            assert_eq!(
                target.identity.declaration.kind(),
                Some(DefinitionKind::Method)
            );
            assert_eq!(target.identity.declaration.name(), Some(name));
            assert_eq!(target.signature.params, [abi.receiver.clone(), arg.clone()]);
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
            &abi.interface
        );
        assert_eq!(ref_base, 0);
        assert_eq!(invoke_body.max_out_refs, 0);
        assert_eq!(invoke_body.max_out_scalars, 1);
        assert_eq!(scalar_base as usize, invoke_body.scalars.len());
        assert!(instruction(code, Opcode::MoveToOutScalar).start_pc < call.start_pc);
        let call = verified.interface_call(invoke, contract).unwrap();
        assert_eq!(Ty::interface(call.interface.clone()), abi.interface);
        assert_eq!(call.method_slot, 0);

        let view = program.modules[program.root.index()]
            .interfaces
            .iter()
            .find(|view| view.interface == table.view)
            .unwrap();
        assert_eq!(view.methods[call.method_slot as usize].symbol, "read");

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
        assert_eq!(Ty::interface(call.interface.clone()), abi.interface);
        assert_eq!(call.method_slot, 1);
        assert_eq!(view.methods[call.method_slot as usize].symbol, "snapshot");
        let receiver = table.receiver.clone();
        let original_words = verified.function(main).unwrap().words.as_ptr();
        let parts = verified.into_parts();
        assert_eq!(parts.owners[main.index()], program.root);
        assert_eq!(
            parts.vtable_abis[program.root.index()][vtable_index].receiver,
            receiver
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
    let original = product.reload.as_ref().unwrap();
    let mut retained = product.clone();
    let row = Row::new(retained.root, 0);
    let demand = Demand::Dispatch(row);
    assert!(!retained.modules[retained.root.index()].vtables.is_empty());
    assert!(
        !original
            .demands
            .iter()
            .any(|item| matches!(item, Demand::Dispatch(_)))
    );
    let implicit = VerifiedCompactProgram::new(product.clone(), &cancel).unwrap();
    let mut budget = Budget::new(Default::default(), &cancel).unwrap();
    let history = Demands::capture(&implicit, &mut budget).unwrap().unwrap();
    let table = product.dispatch(row).unwrap();
    assert!(history.dispatch.iter().any(|(owner, item)| owner == table.0
        && item.receiver == table.1.receiver
        && item.view == table.1.view));
    retained
        .reload
        .as_mut()
        .unwrap()
        .demands
        .push(demand.clone());
    let bytes = wire::encode(&retained, &cancel).unwrap();
    let loaded =
        VerifiedCompactProgram::new(wire::decode(&bytes, &cancel).unwrap(), &cancel).unwrap();
    assert!(
        loaded
            .program()
            .reload
            .as_ref()
            .unwrap()
            .demands
            .contains(&demand)
    );
    retained.modules[retained.root.index()].vtables.clear();
    let standalone = VerifiedCompactProgram::new(retained, &cancel).unwrap();
    assert!(standalone.program().reload.is_none());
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
fn bounded_parent_table_is_independent_of_historical_witnesses() {
    let cancel = CancellationToken::default();
    let source = include_str!("../../../../tests/fixtures/compact-bounded-parent.kgr");
    let mir = mir_with_level(source, OptLevel::Release);
    let program = emit(&mir, &cancel).unwrap();
    let bytes = wire::encode(&program, &cancel).unwrap();
    let mut decoded = wire::decode(&bytes, &cancel).unwrap();
    VerifiedCompactProgram::new(decoded.clone(), &cancel).unwrap();

    decoded.reload = None;
    VerifiedCompactProgram::new(decoded, &cancel).unwrap();
}

#[test]
fn stripped_unused_family_is_not_an_execution_obligation() {
    let cancel = CancellationToken::default();
    let source = include_str!("../../../../tests/fixtures/compact-family.kgr");
    let program = emit(&mir_with_level(source, OptLevel::None), &cancel).unwrap();
    let bytes = wire::encode(&program, &cancel).unwrap();
    let decoded = wire::decode(&bytes, &cancel).unwrap();
    VerifiedCompactProgram::new(decoded, &cancel).unwrap();
}

#[test]
fn dispatch_can_retarget_an_accessible_function_but_requires_a_complete_abi() {
    let cancel = CancellationToken::default();
    let mir = mir_with_level(INTERFACES, OptLevel::None);
    let program = emit(&mir, &cancel).unwrap();
    let verified = VerifiedCompactProgram::new(program.clone(), &cancel).unwrap();
    let main = function_id(&program, "main");
    let invoke = function_id(&program, "invoke");
    let raw = function_id(&program, "snapshot_raw");
    let root = program.root.index();
    let reject = |program, error| {
        assert_matches!(
            VerifiedCompactProgram::new(program, &cancel).unwrap_err(),
            VerifyError::InvalidProduct { reason: actual, .. } if actual == error
        )
    };
    fn row(graph: &mut CompactProgram, root: usize) -> &mut Table {
        let CompactVTable::Definition(table) = &mut graph.modules[root].vtables[0] else {
            panic!("expected defining row")
        };
        table
    }
    let mut wrong_target = program.clone();
    let targets = &mut row(&mut wrong_target, root).targets;
    let CompactTarget::Function(target) = targets[1] else {
        unreachable!()
    };
    assert_eq!(
        verified.function(target).unwrap().signature,
        verified.function(raw).unwrap().signature
    );
    targets[1] = CompactTarget::Function(raw);
    let verified_rewrite = VerifiedCompactProgram::new(wrong_target, &cancel).unwrap();
    let installed = Engine::default().link(verified_rewrite, &cancel).unwrap();
    let run = installed.bind::<(i32, i32), i32>("main").unwrap();
    assert_eq!(
        installed
            .runtime(Default::default())
            .call_with_cancel(run, (10, 12), &cancel)
            .unwrap(),
        42
    );
    let mut dangling = program.clone();
    row(&mut dangling, root).targets[1] =
        CompactTarget::Function(FunctionRef::new(program.functions.len()));
    reject(dangling, "direct call target index");

    let mut native_target = program.clone();
    row(&mut native_target, root).targets[1] = CompactTarget::Native(Row::new(program.root, 0));
    reject(native_target, "ordinary native call import");

    let mut missing_target = program.clone();
    row(&mut missing_target, root).targets.pop();
    reject(missing_target, "dispatch table visibility or arity");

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
    reject(wrong_slot, "compact interface method index");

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
    reject(wrong_contract, "interface call descriptor index");
}

fn function_id(program: &CompactProgram, name: &str) -> FunctionRef {
    FunctionRef::new(function_index(&program.functions, name))
}

fn instruction(code: &[DecodedInstruction], opcode: Opcode) -> &DecodedInstruction {
    code.iter().find(|op| op.opcode == opcode).unwrap()
}
