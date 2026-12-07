use super::source::{function_index, mir_with_level};
use crate::bytecode::compact_emit::emit_with_level;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::{
    program::Origin,
    verify::VerifiedCompactProgram,
    wire,
    word::{Opcode, Operands, ResultSlot},
};
use kagari_exec::ids::FunctionRef;
use kagari_mir::passes::OptLevel;

const SOURCE: &str = include_str!("../../../../tests/fixtures/compact-tail.kgr");

#[test]
fn scalar_self_tail_is_derived_without_changing_call_or_return_bytes() {
    let cancel = CancellationToken::default();
    let mir = mir_with_level(SOURCE, OptLevel::None);
    for level in [OptLevel::None, OptLevel::Release] {
        let product = emit_with_level(&mir, level, &cancel).unwrap();
        let bytes = wire::encode(&product, &cancel).unwrap();
        let verified =
            VerifiedCompactProgram::new(wire::decode(&bytes, &cancel).unwrap(), &cancel).unwrap();
        let functions = &product.functions;
        let id = FunctionRef::new(function_index(functions, "rotate"));
        let [site] = verified.self_tail_calls(id).unwrap() else {
            panic!("expected one tail site")
        };
        let body = verified.function(id).unwrap();
        assert_eq!(body.words, functions[id.index()].words);
        assert_eq!(body.debug.origins, functions[id.index()].debug.origins);
        let code = verified.instructions(id).unwrap();
        let position = code
            .iter()
            .position(|op| op.start_pc == site.call_pc)
            .unwrap();
        let call = code[position];
        let ret = code[position + 1];
        let Operands::CallDirect {
            ref_base: 0,
            scalar_base,
            result: ResultSlot::Scalar(dst),
            target,
        } = call.operands
        else {
            panic!("ordinary scalar CallDirect fallback")
        };
        assert_eq!(call.opcode, Opcode::CallDirect);
        assert_eq!(target as usize, id.index());
        assert_eq!((site.return_pc, ret.start_pc), (call.next_pc, call.next_pc));
        assert_eq!(ret.opcode, Opcode::ReturnScalar);
        assert_eq!(ret.operands, Operands::A { a: dst });
        assert_eq!(body.max_out_scalars, 3);
        for (offset, copy) in code[position - 3..position].iter().enumerate() {
            assert_eq!(copy.opcode, Opcode::MoveToOutScalar);
            assert!(
                matches!(copy.operands, Operands::Ab { a, .. } if a == scalar_base + offset as u32)
            );
        }
        let origin = body
            .debug
            .origins
            .iter()
            .find(|origin| origin.pc as usize == site.call_pc)
            .unwrap();
        let Origin::Source { span, .. } = &origin.origin else {
            panic!("call must use its authored expression origin")
        };
        assert_eq!(
            &SOURCE[span.start as usize..span.end as usize],
            "rotate(count - 1, right, left)"
        );
        for name in ["after_call", "with_ref", "returns_ref"] {
            let id = FunctionRef::new(function_index(functions, name));
            assert!(verified.self_tail_calls(id).unwrap().is_empty(), "{name}");
            assert!(
                verified
                    .instructions(id)
                    .unwrap()
                    .iter()
                    .any(|op| op.opcode == Opcode::CallDirect)
            );
        }
    }
}
