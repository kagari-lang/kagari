use super::source::{function_index, mir_with_level, replace, snapshot};
use crate::bytecode::compact_emit::{emit, emit_with_level};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    verify::{VerifiedCompactProgram, VerifyError},
    wire,
    word::{AggregateMember, DecodedInstruction, Opcode, Operands, ResultSlot},
};
use kagari_exec::ids::FunctionRef;
use kagari_mir::passes::OptLevel;
use std::assert_matches;

const FIELD_WRITES: &str = include_str!("../../../../tests/fixtures/compact-field-writes.kgr");

#[test]
fn source_field_writes_follow_the_rhs_and_commit_to_the_current_child() {
    let cancel = CancellationToken::default();
    let mir = mir_with_level(FIELD_WRITES, OptLevel::None);
    for level in [OptLevel::None, OptLevel::Release] {
        let product = emit_with_level(&mir, level, &cancel).unwrap();
        let bytes = wire::encode(&product, &cancel).unwrap();
        let verified =
            VerifiedCompactProgram::new(wire::decode(&bytes, &cancel).unwrap(), &cancel).unwrap();
        let functions = &verified.program().functions;
        if level == OptLevel::Release {
            let getter = FunctionRef::new(function_index(functions, "read_hidden"));
            let caller = FunctionRef::new(function_index(functions, "through_getter"));
            assert!(
                verified
                    .instructions(getter)
                    .unwrap()
                    .iter()
                    .any(|op| op.opcode == Opcode::GetStructFieldScalar)
            );
            assert!(
                !verified
                    .instructions(caller)
                    .unwrap()
                    .iter()
                    .any(|op| op.opcode == Opcode::GetStructFieldScalar)
            );
            assert!(verified.instructions(caller).unwrap().iter().any(|op|
                matches!(op.operands,Operands::CallDirect{target,..} if target as usize==getter.index())));
        }
        let compound = FunctionRef::new(function_index(functions, "compound"));
        let replace_child = FunctionRef::new(function_index(functions, "replace"));
        let replace_code = verified.instructions(replace_child).unwrap();
        let reference_write = replace_code
            .iter()
            .find(|op| op.opcode == Opcode::SetStructFieldRef)
            .unwrap();
        let Operands::StructFieldWrite {
            receiver,
            src,
            layout,
            field,
        } = reference_write.operands
        else {
            panic!("the RHS writes the replacement parameter into the boxed parameter");
        };
        assert_eq!(
            incoming_ref(replace_code, reference_write.start_pc, receiver),
            0
        );
        assert_eq!(incoming_ref(replace_code, reference_write.start_pc, src), 1);
        let boxed = verified.struct_layout(replace_child, layout).unwrap();
        assert_eq!(
            boxed.fields[field as usize].declaration.name(),
            Some("current")
        );

        let events = verified
            .instructions(compound)
            .unwrap()
            .iter()
            .filter(|op| {
                matches!(
                    op.opcode,
                    Opcode::CallDirect
                        | Opcode::GetStructFieldRef
                        | Opcode::GetStructFieldScalar
                        | Opcode::AddI32
                        | Opcode::SetStructFieldScalar
                )
            })
            .collect::<Vec<_>>();
        let [rhs, child, prior, add, store, read_child, read_count] = events.as_slice() else {
            panic!(
                "expected exactly one traversal and commit after the RHS, then the result read: {events:?}"
            );
        };
        let Operands::CallDirect {
            target,
            result: ResultSlot::Scalar(rhs_result),
            ..
        } = rhs.operands
        else {
            unreachable!()
        };
        assert_eq!(target as usize, replace_child.index());
        let Operands::AggregateRead {
            dst: child,
            layout,
            member: AggregateMember::Field(field),
            ..
        } = child.operands
        else {
            unreachable!()
        };
        assert_eq!(verified.struct_layout(compound, layout).unwrap(), boxed);
        assert_eq!(
            boxed.fields[field as usize].declaration.name(),
            Some("current")
        );
        let Operands::AggregateRead {
            receiver,
            dst: old,
            layout,
            member: AggregateMember::Field(field),
        } = prior.operands
        else {
            unreachable!()
        };
        assert_eq!(receiver, child);
        let item = verified.struct_layout(compound, layout).unwrap();
        assert_eq!(
            item.fields[field as usize].declaration.name(),
            Some("count")
        );
        let Operands::Abc {
            a: sum,
            b: lhs,
            c: rhs,
        } = add.operands
        else {
            unreachable!()
        };
        assert_eq!((lhs, rhs), (old, rhs_result));
        assert_eq!(
            store.operands,
            Operands::StructFieldWrite {
                receiver: child,
                src: sum,
                layout,
                field
            }
        );
        assert_eq!(
            (read_child.opcode, read_count.opcode),
            (Opcode::GetStructFieldRef, Opcode::GetStructFieldScalar)
        );
    }
}

fn incoming_ref(code: &[DecodedInstruction], pc: usize, mut slot: u32) -> u32 {
    for op in code.iter().rev().filter(|op| op.start_pc < pc) {
        if let (Opcode::MoveRef, Operands::Ab { a, b }) = (op.opcode, op.operands)
            && a == slot
        {
            slot = b;
        }
    }
    slot
}

#[test]
fn field_write_verifier_checks_declared_access_exact_source_and_stable_member() {
    let cancel = CancellationToken::default();
    let product = emit(&mir_with_level(FIELD_WRITES, OptLevel::None), &cancel).unwrap();
    let verified = VerifiedCompactProgram::new(product.clone(), &cancel).unwrap();
    let id = FunctionRef::new(function_index(&product.functions, "compound"));
    let code = verified.instructions(id).unwrap();
    let store = code
        .iter()
        .find(|op| op.opcode == Opcode::SetStructFieldScalar)
        .unwrap();
    let Operands::StructFieldWrite {
        receiver,
        src,
        layout,
        field,
    } = store.operands
    else {
        unreachable!()
    };
    let item = verified.struct_layout(id, layout).unwrap();
    let member = |name| {
        item.fields
            .iter()
            .position(|field| field.declaration.name() == Some(name))
            .unwrap() as u32
    };
    let later = code
        .iter()
        .find(|op| op.start_pc > store.start_pc && op.opcode == Opcode::GetStructFieldScalar)
        .unwrap();
    let mut leaked = product.clone();
    let Operands::AggregateRead {
        receiver: base,
        dst,
        layout: owner,
        ..
    } = later.operands
    else {
        unreachable!()
    };
    replace(
        &mut leaked.functions[id.index()],
        later,
        Operands::AggregateRead {
            receiver: base,
            dst,
            layout: owner,
            member: AggregateMember::Field(member("hidden")),
        },
    );
    assert_matches!(
        VerifiedCompactProgram::new(leaked, &cancel).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "struct field read access",
            ..
        }
    );
    let mut spare = product.clone();
    replace(
        &mut spare.functions[id.index()],
        store,
        Operands::StructFieldWrite {
            receiver,
            src,
            layout,
            field: member("spare"),
        },
    );
    let updated = VerifiedCompactProgram::new(spare, &cancel).unwrap();
    assert_ne!(snapshot(&updated, id), snapshot(&verified, id));
    let later = dst;
    for (field, src, error) in [
        (member("fixed"), src, "write to immutable struct field"),
        (member("hidden"), src, "struct field write access"),
        (field, 0, "local operand exact type"), // The only scalar parameter is bool.
        (field, later, "read of uninitialized local"),
    ] {
        let mut draft = product.clone();
        replace(
            &mut draft.functions[id.index()],
            store,
            Operands::StructFieldWrite {
                receiver,
                src,
                layout,
                field,
            },
        );
        assert_matches!(
            VerifiedCompactProgram::new(draft, &cancel).unwrap_err(),
            VerifyError::InvalidProduct { reason: actual, .. } if actual == error
        );
    }

    let mut forged = product;
    let fixed = member("fixed");
    // A local operand may not grant rights absent from the supplying definition.
    for copy in forged
        .modules
        .iter_mut()
        .flat_map(|module| &mut module.structures)
    {
        if copy.declaration == item.declaration && copy.arguments == item.arguments {
            copy.fields[fixed as usize].mutable = true;
        }
    }
    replace(
        &mut forged.functions[id.index()],
        store,
        Operands::StructFieldWrite {
            receiver,
            src,
            layout,
            field: fixed,
        },
    );
    assert!(matches!(
        VerifiedCompactProgram::new(forged, &cancel).unwrap_err(),
        VerifyError::InvalidProduct {
            reason: "duplicate or inconsistent struct operand",
            ..
        }
    ));
}
