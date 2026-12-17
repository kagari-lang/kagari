//! The stripped package supplies executable generic instances of installed libraries.
#[cfg(all(feature = "jit", not(target_family = "wasm")))]
use kagari::engine::with_jit;
use kagari::engine::{
    core_engine,
    source::{SourceSession, export},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::CompactArtifact,
    evidence::project_evidence,
    verify::VerifiedCompactProgram,
    word::{AggregateMember, DecodedInstruction, Opcode, Operands, encode},
};
use kagari_exec::{abi::native_call::EXECUTION_CANCELLATION, ids::FunctionRef};
use kagari_runtime::{
    compact::{Engine, LinkError, RuntimeLimits, SharedProgram, Update},
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;
use kagari_stdlib::portable;
use kagari_types::{language::binding::bound_declaration, scalar::BuiltinType, ty::Ty};

fn build(session: &SourceSession, uri: &str, source: &str) -> CompactArtifact {
    let checked = session
        .compile_source(SourceFile::new(uri, source))
        .unwrap();
    export(&checked, Default::default()).unwrap()
}

fn load(bytes: &[u8], cancel: &CancellationToken) -> VerifiedCompactProgram {
    let (product, source) = CompactArtifact::from_bytes(bytes, cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    product
}

fn engines(engine: impl Fn() -> Engine) -> impl IntoIterator<Item = (Engine, bool)> {
    [
        (engine(), false),
        #[cfg(all(feature = "jit", not(target_family = "wasm")))]
        (with_jit(engine()).unwrap(), true),
    ]
}

fn update(
    program: &SharedProgram,
    bytes: &[u8],
    cancel: &CancellationToken,
) -> Result<Update, LinkError> {
    program.prepare_update_with(cancel, |_, _| Ok(load(bytes, cancel)))
}

fn reject(program: &SharedProgram, bytes: &[u8], author: &str, cancel: &CancellationToken) {
    assert!(
        matches!(update(program, bytes, cancel), Err(LinkError::FixedImplementation(id)) if id.name() == Some(author))
    );
}

// Refresh evidence and the stripped package, keeping the same declarations
// and source anchors. Verification must accept the new executable itself.
fn change_instruction(
    original: &VerifiedCompactProgram,
    index: usize,
    op: &DecodedInstruction,
    operands: Operands,
    cancel: &CancellationToken,
) -> Vec<u8> {
    let mut draft = original.program().clone();
    let revised = encode(op.opcode, operands).unwrap();
    draft.functions[index].words[op.start_pc..op.next_pc].copy_from_slice(revised.as_words());
    project_evidence(&mut draft, cancel).unwrap();
    let candidate = VerifiedCompactProgram::new(draft, cancel).unwrap();
    CompactArtifact::from_verified(candidate, cancel)
        .unwrap()
        .to_bytes(cancel)
        .unwrap()
}

fn wrong_length(
    original: &VerifiedCompactProgram,
    element: BuiltinType,
    cancel: &CancellationToken,
) -> Vec<u8> {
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
    change_instruction(original, index, get, operands, cancel)
}

#[test]
fn fixed_library_instances_survive_stripped_replacement() {
    const SOURCE: &str = include_str!("../fixtures/embedding/fixed-library.kgr");
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let compile = |source: &str| build(&session, "memory:///fixed-library.kgr", source);
    let initial = compile(SOURCE);
    let changed = wrong_length(initial.program(), BuiltinType::I32, &cancel);
    let initial = initial.to_bytes(&cancel).unwrap();
    let revised = compile(
        &SOURCE
            .replace("n + 10", "n + 20")
            .replace("damage(n)", "damage(n + 100)")
            .replace(
                "SAVED() +",
                "val more: Vec<bool> = Vec::from([true]); (more.len() as i32) + SAVED() +",
            ),
    );
    let next_change = wrong_length(revised.program(), BuiltinType::Bool, &cancel);
    let revised = revised.to_bytes(&cancel).unwrap();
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
        reject(&program, &changed, "size", &cancel);
        assert_eq!(actor.call(score, ()).unwrap(), 18);
        program
            .publish(update(&program, &revised, &cancel).unwrap())
            .unwrap();
        // The new Vec<bool> application is now part of the installed set.
        reject(&program, &next_change, "size", &cancel);
        let before = actor.jit_entries();
        assert_eq!(actor.call(score, ()).unwrap(), 29);
        assert_eq!(actor.jit_entries() > before, jit);
        let mut fresh = program.runtime(Default::default());
        assert_eq!(fresh.call(score, ()).unwrap(), 129);
    }
}

fn double_step(original: &VerifiedCompactProgram, cancel: &CancellationToken) -> Vec<u8> {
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
    change_instruction(
        original,
        index,
        add,
        Operands::AluImm { dst, lhs, imm: 2 },
        cancel,
    )
}

#[test]
fn stripped_range_iteration_obeys_the_installed_step_and_current_user_calls() {
    const SOURCE: &str = include_str!("../fixtures/embedding/fixed-range.kgr");
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let compile = |source: &str| build(&session, "memory:///fixed-range.kgr", source);
    let initial = compile(SOURCE);
    let changed = double_step(initial.program(), &cancel);
    let initial = initial.to_bytes(&cancel).unwrap();
    let revised = compile(
        &SOURCE
            .replace("n + 10", "n + 20")
            .replace("total = 0", "total = 100"),
    )
    .to_bytes(&cancel)
    .unwrap();
    for (engine, jit) in engines(|| core_engine(&cancel).unwrap()) {
        // A different first application is valid, but cannot use a unit step.
        let other = engine.link(load(&changed, &cancel), &cancel).unwrap();
        let score = other.bind::<(), i32>("score").unwrap();
        let mut actor = other.runtime(Default::default());
        assert_eq!(actor.call(score, ()).unwrap(), 11 + 13);
        assert_eq!(actor.jit_entries() > 0, jit);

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

        // A cold Option use can reuse the iterator result's slot between
        // traversals. Keep its real allocation off the hot path. A zero
        // budget catches even one surviving range, cursor or yielded pair.
        if !EXECUTION_CANCELLATION {
            let sweep = program.bind::<(i32,), i32>("sweep").unwrap();
            let mut probe = program.runtime(RuntimeLimits {
                max_heap_bytes: 0,
                ..RuntimeLimits::default()
            });
            assert_eq!(probe.call(sweep, (50_001,)).unwrap(), 500_031);
            assert_eq!(probe.jit_entries() > 0, jit);
            let overflow = probe.call(sweep, (65_536,)).unwrap_err();
            assert_eq!(overflow.kind(), RuntimeErrorKind::ScriptTrap);
            assert_eq!(overflow.to_string(), "integer overflow");
            assert_eq!(probe.call(sweep, (-2,)).unwrap(), 1);
            assert_eq!(faults.call(sweep, (-3,)).unwrap(), -3);
        }
        let mut actor = program.runtime(Default::default());
        assert_eq!(actor.call(score, ()).unwrap(), 50);
        reject(&program, &changed, "successor", &cancel);
        assert_eq!(actor.call(score, ()).unwrap(), 50);
        program
            .publish(update(&program, &revised, &cancel).unwrap())
            .unwrap();
        // The old closure retains the zero seed and calls the new damage.
        let before = actor.jit_entries();
        assert_eq!(actor.call(score, ()).unwrap(), 90);
        assert_eq!(actor.jit_entries() > before, jit);
        let mut fresh = program.runtime(Default::default());
        assert_eq!(fresh.call(score, ()).unwrap(), 190);
    }
}
