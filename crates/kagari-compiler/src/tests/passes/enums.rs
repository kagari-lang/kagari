use super::{compile, compiled_body};
use crate::tests::{common, standard};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{verify::VerifiedCompactProgram, word::Opcode};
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
