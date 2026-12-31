//! The stripped package supplies executable generic instances of installed libraries.
use super::stripped::{build, change_instruction, engines, load, standard_editor};
use crate::{edit::editor, patch::replacement};
use kagari::engine::{
    core_engine,
    source::{ArtifactOptions, SourceSession, export},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    patch::Error as BytecodeError,
    verify::{Rule, VerifiedCompactProgram, VerifyError},
    word::{AggregateMember, Opcode, Operands},
};
use kagari_exec::ids::FunctionRef;
use kagari_runtime::{
    compact::{RuntimeLimits, SharedProgram, patch::Error as PatchError},
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;
use kagari_stdlib::portable;
use kagari_types::{
    language::binding::{bound_declaration, bounded_range},
    scalar::BuiltinType,
    ty::Ty,
};

fn reject(program: &SharedProgram, (bytes, index): &(Vec<u8>, usize), cancel: &CancellationToken) {
    let changed = load(bytes, cancel);
    let (patch, owners) = replacement(changed.program(), *index, cancel);
    let bytes = patch
        .encode(program.patch_predecessor().unwrap(), cancel)
        .unwrap();
    let error = program
        .patch_base()
        .prepare_bytes(&bytes, &owners, cancel)
        .err()
        .expect("fixed library changed");
    assert!(
        matches!(
            error,
            PatchError::Patch(BytecodeError::Verify(VerifyError::InvalidProduct {
                rule: Rule::Link,
                reason: "unauthorized function owner",
                ..
            }))
        ),
        "{error:?}"
    );
}

fn wrong_length(
    original: &VerifiedCompactProgram,
    element: BuiltinType,
    cancel: &CancellationToken,
) -> (Vec<u8>, usize) {
    let index = original
        .program()
        .functions
        .iter()
        .position(|f| {
            f.identity.declaration.name() == Some("size")
                && f.identity.arguments == [Ty::builtin(element)]
        })
        .unwrap();
    let get = original
        .instructions(FunctionRef::new(index))
        .unwrap()
        .iter()
        .find(|op| op.opcode == Opcode::GetStructFieldScalar)
        .unwrap();
    let mut operands = get.operands;
    let Operands::AggregateRead { ref mut member, .. } = operands else {
        unreachable!()
    };
    assert_eq!(*member, AggregateMember::Field(1));
    *member = AggregateMember::Field(2);
    (
        change_instruction(original, index, get, operands, cancel),
        index,
    )
}

#[test]
fn fixed_library_instances_survive_stripped_replacement() {
    const SOURCE: &str = include_str!("../fixtures/embedding/fixed-library.kgr");
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let compile = |source: &str| build(&session, "memory:///fixed-library.kgr", source);
    let original = session
        .compile_source(SourceFile::new("memory:///fixed-library.kgr", SOURCE))
        .unwrap();
    let initial = export(&original, Default::default()).unwrap();
    let changed = wrong_length(initial.program(), BuiltinType::I32, &cancel);
    let initial = initial.to_bytes(&cancel).unwrap();
    let revision = SOURCE
        .replace("n + 10", "n + 20")
        .replace("damage(n)", "damage(n + 100)")
        .replace(
            "SAVED() +",
            "val more: Vec<bool> = Vec::from([true]); (more.len() as i32) + SAVED() +",
        );
    let revised = compile(&revision);
    let next_change = wrong_length(revised.program(), BuiltinType::Bool, &cancel);
    let engine = || {
        portable::installation(Default::default(), &cancel)
            .unwrap()
            .into_engine()
    };
    for (engine, jit) in engines(engine) {
        let program = engine
            .link(load(&initial, &cancel), &cancel)
            .unwrap()
            .into_shared();
        let score = program.bind::<(), i32>("score").unwrap();
        let mut actor = program.runtime(Default::default());
        assert_eq!(actor.call(score, ()).unwrap(), 18);
        reject(&program, &changed, &cancel);
        assert_eq!(actor.call(score, ()).unwrap(), 18);
        standard_editor(&original, &cancel)(&program, &revision);
        // The new Vec<bool> application is now part of the installed set.
        reject(&program, &next_change, &cancel);
        let before = actor.jit_entries();
        assert_eq!(actor.call(score, ()).unwrap(), 29);
        assert_eq!(actor.jit_entries() > before, jit);
        let mut fresh = program.runtime(Default::default());
        assert_eq!(fresh.call(score, ()).unwrap(), 129);
    }
}

fn double_step(original: &VerifiedCompactProgram, cancel: &CancellationToken) -> (Vec<u8>, usize) {
    let bound = bound_declaration();
    let index = original
        .program()
        .functions
        .iter()
        .position(|f| {
            f.identity.module() == bound.module()
                && f.identity.declaration.name() == Some("successor")
                && f.signature.params == [Ty::builtin(BuiltinType::I32)]
        })
        .unwrap();
    let add = original
        .instructions(FunctionRef::new(index))
        .unwrap()
        .iter()
        .find(|op| op.opcode == Opcode::AddI32Imm)
        .unwrap();
    let Operands::AluImm { dst, lhs, imm: 1 } = add.operands else {
        panic!("expected a unit step")
    };
    (
        change_instruction(
            original,
            index,
            add,
            Operands::AluImm { dst, lhs, imm: 2 },
            cancel,
        ),
        index,
    )
}

fn include_end(original: &VerifiedCompactProgram, cancel: &CancellationToken) -> (Vec<u8>, usize) {
    let index = original
        .program()
        .functions
        .iter()
        .position(|f| {
            f.identity.module() == bound_declaration().module()
                && f.identity.declaration.name() == Some("end_bound")
                && matches!(f.signature.params.as_slice(), [ty]
                    if bounded_range(ty) == Some((&Ty::builtin(BuiltinType::I32), false)))
        })
        .unwrap();
    let make = original
        .instructions(FunctionRef::new(index))
        .unwrap()
        .iter()
        .find(|op| op.opcode == Opcode::MakeEnum)
        .unwrap();
    let mut operands = make.operands;
    let Operands::Construct {
        ref mut variant, ..
    } = operands
    else {
        unreachable!()
    };
    // Change only the transitive dependency, leaving iter and next untouched.
    assert_eq!(*variant, Some(1));
    *variant = Some(0);
    (
        change_instruction(original, index, make, operands, cancel),
        index,
    )
}

fn change_pull(original: &VerifiedCompactProgram, cancel: &CancellationToken) -> (Vec<u8>, usize) {
    let bound = bound_declaration();
    let index = original
        .program()
        .functions
        .iter()
        .position(|f| {
            f.identity.module() == bound.module()
                && f.identity.declaration.name() == Some("next")
                && f.identity.arguments == [Ty::builtin(BuiltinType::I32)]
        })
        .unwrap();
    let comparison = original
        .instructions(FunctionRef::new(index))
        .unwrap()
        .iter()
        .find(|op| op.opcode == Opcode::JumpIfLtI32)
        .unwrap();
    let Operands::CompareBranch {
        rhs,
        invert,
        offset,
        ..
    } = comparison.operands
    else {
        unreachable!()
    };
    // Comparing end with itself bypasses the less arm. The first pull
    // of 1..5 now takes the excluded equal arm and returns None.
    (
        change_instruction(
            original,
            index,
            comparison,
            Operands::CompareBranch {
                lhs: rhs,
                rhs,
                invert,
                offset,
            },
            cancel,
        ),
        index,
    )
}

#[test]
fn stripped_range_keeps_grouped_call_arguments_in_their_own_frame() {
    const SOURCE: &str =
        include_str!("../../../kagari-runtime/tests/fixtures/compact-kernel-ranges.kgr");
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let bytes = build(&session, "memory:///grouped-range.kgr", SOURCE)
        .to_bytes(&cancel)
        .unwrap();
    for (engine, jit) in engines(|| core_engine(&cancel).unwrap()) {
        let program = engine.link(load(&bytes, &cancel), &cancel).unwrap();
        let counted = program.bind::<(i32, i32), i32>("counted").unwrap();
        let mut actor = program.runtime(RuntimeLimits {
            max_heap_bytes: 0,
            ..RuntimeLimits::default()
        });
        actor.start_backend_observation();
        assert_eq!(actor.call(counted, (2, 4)).unwrap(), 30);
        let counts = actor.take_backend_observation().unwrap();
        assert_eq!(counts.jit > 0, jit);
        assert_eq!(counts.interpreted > 0, !jit);
        assert_eq!(counts.aot, 0);
    }
}

#[test]
fn stripped_range_separates_scalar_traversal_from_explicit_protocol_calls() {
    const SOURCE: &str = include_str!("../fixtures/embedding/fixed-range.kgr");
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let original = session
        .compile_source(SourceFile::new("memory:///fixed-range.kgr", SOURCE))
        .unwrap();
    let options = ArtifactOptions::default();
    let initial = export(&original, Default::default()).unwrap();
    let changed = double_step(initial.program(), &cancel);
    let stopped = change_pull(initial.program(), &cancel);
    let inclusive = include_end(initial.program(), &cancel);
    let initial = initial.to_bytes(&cancel).unwrap();
    let revised = SOURCE
        .replace("n + 10", "n + 20")
        .replace("total = 0", "total = 100");
    for (engine, jit) in engines(|| core_engine(&cancel).unwrap()) {
        for ((bytes, _), expected) in [(&changed, 11 + 13), (&stopped, 0), (&inclusive, 65)] {
            let other = engine.link(load(bytes, &cancel), &cancel).unwrap();
            let score = other.bind::<(), i32>("score").unwrap();
            let protocol = other.bind::<(), i32>("protocol_score").unwrap();
            let mut actor = other.runtime(Default::default());
            assert_eq!(actor.call(score, ()).unwrap(), 50);
            assert_eq!(actor.call(protocol, ()).unwrap(), expected);
            assert_eq!(actor.jit_entries() > 0, jit);
        }

        let program = engine
            .link(load(&initial, &cancel), &cancel)
            .unwrap()
            .into_shared();
        let score = program.bind::<(), i32>("score").unwrap();
        let first = program.bind::<(i32, u64), i32>("first").unwrap();
        let mut faults = program.runtime(Default::default());
        let left = faults.call(first, (0, 1)).unwrap_err();
        assert_eq!(left.kind(), RuntimeErrorKind::ScriptTrap);
        assert_eq!(left.to_string(), "integer division by zero");
        let right = faults.call(first, (1, 1)).unwrap_err();
        assert_eq!(right.kind(), RuntimeErrorKind::IndexOutOfBounds);
        assert_eq!(faults.call(first, (1, 0)).unwrap(), 1);
        let other_pull = program.bind::<(), i32>("alternate").unwrap();
        let escaped = program.bind::<(), i32>("escaped").unwrap();
        assert_eq!(faults.call(other_pull, ()).unwrap(), 2 + 4);
        assert_eq!(faults.call(escaped, ()).unwrap(), 1 + 20 + 3 + 40);

        // A cold Option use can reuse the iterator result's slot between
        // traversals. Keep its real allocation off the hot path. A zero
        // budget catches even one surviving range, cursor or yielded pair.
        let sweep = program.bind::<(i32,), i32>("sweep").unwrap();
        let mut probe = program.runtime(RuntimeLimits {
            max_heap_bytes: 0,
            ..RuntimeLimits::default()
        });
        let manual = program.bind::<(i32,), i32>("manual").unwrap();
        for (function, limit, expected) in [(sweep, 50_001, 500_031), (manual, 1001, 500_500)] {
            probe.start_backend_observation();
            assert_eq!(probe.call(function, (limit,)).unwrap(), expected);
            let counts = probe.take_backend_observation().unwrap();
            assert_eq!(counts.jit > 0, jit);
            assert_eq!(counts.interpreted > 0, !jit);
            assert_eq!(counts.aot, 0);
        }
        let overflow = probe.call(sweep, (65_536,)).unwrap_err();
        assert_eq!(overflow.kind(), RuntimeErrorKind::ScriptTrap);
        assert_eq!(overflow.to_string(), "integer overflow");
        assert_eq!(probe.call(sweep, (-2,)).unwrap(), 1);
        assert_eq!(faults.call(sweep, (-3,)).unwrap(), -3);
        let mut actor = program.runtime(Default::default());
        assert_eq!(actor.call(score, ()).unwrap(), 50);
        reject(&program, &changed, &cancel);
        reject(&program, &stopped, &cancel);
        reject(&program, &inclusive, &cancel);
        assert_eq!(actor.call(score, ()).unwrap(), 50);
        editor(&original, &options.lowering)(&program, &revised);
        // The old closure retains the zero seed and calls the new damage.
        let before = actor.jit_entries();
        assert_eq!(actor.call(score, ()).unwrap(), 90);
        assert_eq!(actor.jit_entries() > before, jit);
        let mut fresh = program.runtime(Default::default());
        assert_eq!(fresh.call(score, ()).unwrap(), 190);
    }
}
