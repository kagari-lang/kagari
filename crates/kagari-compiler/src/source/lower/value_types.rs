//! Exact source-producer slot coverage, independent of optimization.

use crate::source::lower::MirLoweringError;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::abi::representation::ValueType;
use kagari_mir::{
    function::{MirCarrier, MirFunction, MirTy},
    ids::{LocalId, TempId},
    verify::{MirVerificationError, MirVerificationErrorKind},
};
use kagari_types::ty::Ty;

pub(super) fn slot_representation(payload: &Ty, carrier: Option<MirCarrier>) -> ValueType {
    MirTy::new(payload, carrier).representation()
}

/// Check the entire allocated slot table, including block parameters and slots in
/// unreachable blocks. Ordinary MIR verification owns operand and SSA contracts.
pub(super) fn verify_exact_types(
    function: &MirFunction,
    cancel: &CancellationToken,
) -> Result<(), MirLoweringError> {
    let error = |kind| MirVerificationError {
        function: Some(function.id),
        block: None,
        instruction: None,
        span: Some(function.debug.source_span),
        kind,
    };
    for (index, local) in function.locals.iter().enumerate() {
        cancel.check()?;
        let carrier = function.carriers.locals.get(&index).copied();
        if !exact_slot(function.semantic.locals.get(&index), carrier, local.ty) {
            return Err(error(MirVerificationErrorKind::InvalidLocal(LocalId::new(index))).into());
        }
    }
    for (index, temp) in function.temps.iter().enumerate() {
        cancel.check()?;
        let carrier = function.carriers.registers.get(&index).copied();
        if !exact_slot(function.semantic.registers.get(&index), carrier, temp.ty) {
            return Err(error(MirVerificationErrorKind::InvalidTemp(TempId::new(index))).into());
        }
    }
    Ok(())
}

fn exact_slot(payload: Option<&Ty>, carrier: Option<MirCarrier>, physical: ValueType) -> bool {
    payload.is_some_and(|ty| ty.is_concrete() && slot_representation(ty, carrier) == physical)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::common::{lower_root, program_ok};
    use kagari_mir::instruction::Instruction;
    use kagari_types::scalar::BuiltinType;

    #[test]
    fn captured_narrow_payload_survives_cell_homes_and_reads() {
        let checked =
            program_ok("fn capture(arg: u8) -> fn() -> u8 { var x = arg; || { x = x; x } }");
        let module = lower_root(&checked, &Default::default()).unwrap();
        let function = module
            .functions
            .iter()
            .find(|f| f.name == "capture")
            .unwrap();
        let instructions = function.blocks.iter().flat_map(|block| &block.instructions);
        let (created, initial) = instructions
            .clone()
            .find_map(|inst| match *inst {
                Instruction::MakeCell { dst, value } => Some((dst, value)),
                _ => None,
            })
            .unwrap();
        let (callee, captured) = instructions
            .clone()
            .find_map(|inst| match inst {
                Instruction::MakeClosure {
                    function, captures, ..
                } => Some((*function, captures[0])),
                _ => None,
            })
            .unwrap();
        let payload = Ty::builtin(BuiltinType::U8);
        assert_eq!(function.semantic.registers[&initial.temp.index()], payload);
        assert_eq!(initial.ty, ValueType::I64);
        for cell in [created, captured] {
            assert_eq!(
                function.carriers.registers[&cell.temp.index()],
                MirCarrier::Cell
            );
            assert_eq!(function.semantic.registers[&cell.temp.index()], payload);
            assert_eq!(cell.ty, ValueType::HeapObject);
        }
        let closure = &module.functions[callee.index()];
        let home = closure.params[0].local.index();
        assert_eq!(closure.carriers.locals[&home], MirCarrier::Cell);
        assert_eq!(closure.semantic.locals[&home], payload);
        let (value, cell) = closure
            .blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .find_map(|inst| match *inst {
                Instruction::ReadCell { dst, cell } => Some((dst, cell)),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            closure.carriers.registers[&cell.temp.index()],
            MirCarrier::Cell
        );
        assert!(!closure.carriers.registers.contains_key(&value.temp.index()));
        assert_eq!(closure.semantic.registers[&value.temp.index()], payload);
        assert_eq!(value.ty, ValueType::I64);

        // The physical cell alone no longer supplies an executable type fact.
        let mut incomplete = closure.clone();
        incomplete.semantic.registers.remove(&cell.temp.index());
        assert!(matches!(
            verify_exact_types(&incomplete, &CancellationToken::default()),
            Err(MirLoweringError::Verification(error))
                if error.kind == MirVerificationErrorKind::InvalidTemp(cell.temp)
        ));
    }
}
