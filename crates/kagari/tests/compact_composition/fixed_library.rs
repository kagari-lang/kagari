//! The stripped package supplies executable generic instances of installed libraries.
use kagari::engine::source::{SourceSession, export};
#[cfg(all(feature = "jit", not(target_family = "wasm")))]
use kagari::engine::with_jit;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::CompactArtifact,
    evidence::project_evidence,
    verify::VerifiedCompactProgram,
    word::{AggregateMember, Opcode, Operands, encode},
};
use kagari_exec::ids::FunctionRef;
use kagari_runtime::compact::LinkError;
use kagari_source::source::SourceFile;
use kagari_stdlib::portable;
use kagari_types::{scalar::BuiltinType, ty::Ty};

fn wrong_length(
    original: &VerifiedCompactProgram,
    element: BuiltinType,
    cancel: &CancellationToken,
) -> Vec<u8> {
    let mut draft = original.program().clone();
    let (index, body) = draft
        .functions
        .iter_mut()
        .enumerate()
        .find(|(_, f)| {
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
    let revised = encode(get.opcode, operands).unwrap();
    body.words[get.start_pc..get.next_pc].copy_from_slice(revised.as_words());
    project_evidence(&mut draft, cancel).unwrap();
    let candidate = VerifiedCompactProgram::new(draft, cancel).unwrap();
    CompactArtifact::from_verified(candidate, cancel)
        .unwrap()
        .to_bytes(cancel)
        .unwrap()
}

#[test]
fn fixed_library_instances_survive_stripped_replacement() {
    const SOURCE: &str = include_str!("../fixtures/embedding/fixed-library.kgr");
    let cancel = CancellationToken::default();
    let session = SourceSession::standard(None, &cancel).unwrap();
    let build = |source: &str| {
        let checked = session
            .compile_source(SourceFile::new("memory:///fixed-library.kgr", source))
            .unwrap();
        export(&checked, Default::default())
            .unwrap()
            .to_bytes(&cancel)
            .unwrap()
    };
    let load = |bytes: &[u8]| {
        let (product, source) = CompactArtifact::from_bytes(bytes, &cancel)
            .unwrap()
            .into_parts();
        assert!(source.is_none());
        product
    };
    let initial = build(SOURCE);
    let changed = wrong_length(&load(&initial), BuiltinType::I32, &cancel);
    let revised = build(
        &SOURCE
            .replace("n + 10", "n + 20")
            .replace("damage(n)", "damage(n + 100)")
            .replace(
                "SAVED() +",
                "val more: Vec<bool> = Vec::from([true]); (more.len() as i32) + SAVED() +",
            ),
    );
    let next_change = wrong_length(&load(&revised), BuiltinType::Bool, &cancel);
    let engine = || {
        portable::installation(Default::default(), &cancel)
            .unwrap()
            .into_engine()
    };
    for (engine, jit) in [
        (engine(), false),
        #[cfg(all(feature = "jit", not(target_family = "wasm")))]
        (with_jit(engine()).unwrap(), true),
    ] {
        let program = engine.link(load(&initial), &cancel).unwrap().into_shared();
        let score = program.bind::<(), i32>("score").unwrap();
        let mut actor = program.runtime(Default::default());
        assert_eq!(actor.call(score, ()).unwrap(), 18);
        let update = |bytes: &[u8]| {
            program.prepare_update_with::<LinkError>(&cancel, |_, _| Ok(load(bytes)))
        };
        let reject = |bytes| {
            assert!(
                matches!(update(bytes), Err(LinkError::FixedImplementation(id)) if id.name() == Some("size"))
            );
        };
        reject(&changed);
        assert_eq!(actor.call(score, ()).unwrap(), 18);
        program.publish(update(&revised).unwrap()).unwrap();
        // The new Vec<bool> application is now part of the installed set.
        reject(&next_change);
        let before = actor.jit_entries();
        assert_eq!(actor.call(score, ()).unwrap(), 29);
        assert_eq!(actor.jit_entries() > before, jit);
        let mut fresh = program.runtime(Default::default());
        assert_eq!(fresh.call(score, ()).unwrap(), 129);
    }
}
