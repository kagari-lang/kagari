use super::{compile, compiled_body};
use crate::tests::{common, standard};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{verify::VerifiedCompactProgram, word::Opcode};
use kagari_exec::abi::representation::ValueType;
use kagari_mir::{instruction::Instruction, passes::OptLevel, verify::VerifiedMirModule};
use kagari_runtime::error::RuntimeErrorKind;

fn check_watches(module: &VerifiedMirModule, verified: &VerifiedCompactProgram, level: OptLevel) {
    let (keep, compact) = compiled_body(module, verified, "keep");
    let body = verified
        .program()
        .functions
        .iter()
        .find(|body| body.identity == keep.instance)
        .unwrap();
    let write = compact
        .iter()
        .find(|op| op.opcode == Opcode::SetStructFieldScalar)
        .unwrap();
    let pc = u32::try_from(write.start_pc).unwrap();
    // The extra live temporary in Release does not extend either local's watch.
    for name in ["input", "player"] {
        let visible = body
            .debug
            .locals
            .iter()
            .any(|local| local.name == name && local.pcs.contains(&pc));
        assert_eq!(visible, level == OptLevel::Debug, "{level:?}: {name}");
    }
    if level == OptLevel::Debug {
        assert!(compact.iter().any(|op| op.opcode == Opcode::MakeEnum));
    }
}

#[test]
fn enum_reconstruction_requires_the_same_projected_value_and_application() {
    let source = include_str!("../../../tests/fixtures/enum-reconstruction.kgr");
    let input = common::program_ok(source);
    {
        let (module, verified) = compile(&input, OptLevel::Debug);
        check_watches(&module, &verified, OptLevel::Debug);
    }
    let (module, verified) = compile(&input, OptLevel::Release);
    check_watches(&module, &verified, OptLevel::Release);
    let constructors = |name| {
        let (function, compact) = compiled_body(&module, &verified, name);
        let mir = function
            .blocks
            .iter()
            .flat_map(|b| &b.instructions)
            .filter(|op| matches!(op, Instruction::MakeEnum { .. }))
            .count();
        let emitted = compact
            .iter()
            .filter(|op| op.opcode == Opcode::MakeEnum)
            .count();
        assert_eq!(mir, emitted, "{name}");
        mir
    };
    let (_, decisions) = compiled_body(&module, &verified, "classify");
    for (opcode, count) in [
        (Opcode::GetEnumPayloadRef, 1),
        (Opcode::GetEnumPayloadScalar, 1),
        (Opcode::TestEnumVariant, 2),
    ] {
        assert_eq!(
            decisions.iter().filter(|op| op.opcode == opcode).count(),
            count,
            "{opcode:?}"
        );
    }
    let keep = constructors("keep");
    assert_eq!(constructors("replace"), 1);
    assert_eq!(constructors("across_call"), 1);
    assert_eq!(constructors("nested"), 1);
    assert_eq!(constructors("convert"), 2);
    assert_eq!(constructors("reject"), 1);
    let (_, compact) = compiled_body(&module, &verified, "keep");
    assert!(!compact.iter().any(|op| op.opcode == Opcode::MoveToOutRef));
    for opcode in [Opcode::TestEnumVariant, Opcode::GetEnumPayloadRef] {
        assert!(compact.iter().any(|op| op.opcode == opcode), "{opcode:?}");
    }

    let cancel = CancellationToken::default();
    let linked = standard::engine(&cancel).link(verified, &cancel).unwrap();
    let mut actor = linked.runtime(Default::default());
    let player = linked
        .bind::<(i32, bool, bool), i32>("player_case")
        .unwrap();
    for (args, expected) in [
        ((1, true, false), 12),
        ((1, true, true), 52),
        ((i32::MAX, false, false), i32::MAX),
    ] {
        assert_eq!(
            actor.call_with_cancel(player, args, &cancel).unwrap(),
            expected
        );
    }
    let trap = actor
        .call_with_cancel(player, (i32::MAX, true, false), &cancel)
        .unwrap_err();
    assert_eq!(trap.kind(), RuntimeErrorKind::ScriptTrap);
    let at = trap.location().unwrap();
    assert_eq!(at.function().declaration.name(), Some("keep"));
    let span = at.source().unwrap().span();
    assert_eq!(
        &source[span.start as usize..span.end as usize],
        "player.hp += 1;"
    );

    let ordered = linked.bind::<(), i32>("ordered").unwrap();
    assert_eq!(actor.call_with_cancel(ordered, (), &cancel).unwrap(), 11234);
    let nested = linked.bind::<(bool,), i32>("nested_case").unwrap();
    assert_eq!(
        actor.call_with_cancel(nested, (false,), &cancel).unwrap(),
        0
    );
    assert_eq!(actor.call_with_cancel(nested, (true,), &cancel).unwrap(), 1);
    let convert = linked.bind::<(bool,), i32>("conversion_case").unwrap();
    for (fail, expected) in [(false, -2), (true, 93), (false, 98)] {
        assert_eq!(
            actor.call_with_cancel(convert, (fail,), &cancel).unwrap(),
            expected
        );
    }
    assert_eq!(keep, 0, "rebuilding the unchanged payload");
}

#[test]
fn private_components_preserve_shared_identity_after_a_join() {
    let source = include_str!("../../../tests/fixtures/private-components.kgr");
    let input = common::program_ok(source);
    let (module, verified) = compile(&input, OptLevel::Release);
    for name in ["known", "joined", "selected"] {
        let (function, code) = compiled_body(&module, &verified, name);
        assert!(
            !function
                .blocks
                .iter()
                .flat_map(|b| &b.instructions)
                .any(|op| matches!(
                    op,
                    Instruction::MakeTuple { .. }
                        | Instruction::MakeArray { .. }
                        | Instruction::ReadAggregateIndex { .. }
                        | Instruction::MakeEnum { .. }
                        | Instruction::TestEnumVariant { .. }
                        | Instruction::ReadEnumPayload { .. }
                )),
            "{name}"
        );
        assert!(
            !code.iter().any(|op| matches!(
                op.opcode,
                Opcode::MakeTuple
                    | Opcode::MakeArrayRef
                    | Opcode::ArrayGetRef
                    | Opcode::GetTupleFieldRef
                    | Opcode::GetTupleFieldScalar
                    | Opcode::MakeEnum
                    | Opcode::TestEnumVariant
                    | Opcode::GetEnumPayloadRef
                    | Opcode::GetEnumPayloadScalar
            )),
            "{name}"
        );
    }
    let (joined, _) = compiled_body(&module, &verified, "joined");
    // Only two of the four fields are live. The two arms have different
    // references and increments, so neither column can be replaced by a constant.
    assert!(
        joined
            .blocks
            .iter()
            .any(|block| matches!(block.parameters.as_slice(), [a,b]
        if a.ty == ValueType::HeapObject && b.ty == ValueType::I32))
    );
    let (_, code) = compiled_body(&module, &verified, "escaping");
    assert_eq!(
        code.iter()
            .filter(|op| op.opcode == Opcode::MakeTuple)
            .count(),
        2
    );
    let cancel = CancellationToken::default();
    let linked = standard::engine(&cancel).link(verified, &cancel).unwrap();
    let mut actor = linked.runtime(Default::default());
    for (name, cases) in [
        ("known", [(0, 0), (5, 5)]),
        ("joined", [(1, 13), (4, 29)]),
        ("selected", [(-1, 11), (1, 15)]),
        ("escaping", [(-1, 9), (5, 8)]),
        // A backedge contributes a different variant after the first iteration.
        ("changing", [(1, 7), (3, 9)]),
    ] {
        let handle = linked.bind::<(i32,), i32>(name).unwrap();
        for (n, expected) in cases {
            assert_eq!(
                actor.call_with_cancel(handle, (n,), &cancel).unwrap(),
                expected,
                "{name}"
            );
        }
    }
    // A constant index can still fail on a shorter incoming array.
    let short = linked.bind::<(i32,), i32>("short").unwrap();
    assert_eq!(actor.call(short, (42,)).unwrap(), 42);
    let error = actor.call(short, (-1,)).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::IndexOutOfBounds);
    let span = error.location().unwrap().source().unwrap().span();
    assert_eq!(
        &source[span.start as usize..span.end as usize],
        "options[1u64]"
    );

    // The unused payload is still evaluated, even in the known arm.
    let known = linked.bind::<(i32,), i32>("known").unwrap();
    let trap = actor.call_with_cancel(known, (3,), &cancel).unwrap_err();
    assert_eq!(trap.kind(), RuntimeErrorKind::ScriptTrap);
    let span = trap.location().unwrap().source().unwrap().span();
    assert_eq!(
        &source[span.start as usize..span.end as usize],
        "1 / (n - 3)"
    );
}
