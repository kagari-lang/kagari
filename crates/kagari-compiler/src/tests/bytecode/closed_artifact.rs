use crate::source::program::lower_program_with_demands;
use crate::tests::common::{bare_compilation, bare_program, source_free_compact};
use kagari_bytecode::{artifact::CompactArtifact, word::Opcode};
use kagari_core_image::PAIR as CORE_PAIR;
use kagari_exec::ids::FunctionRef;
use kagari_runtime::compact::Engine;
use kagari_stdlib::{portable, selection::Selection};
use kagari_types::ty::Ty;

#[test]
fn bundled_provider_images_round_trip_without_sources() {
    let cancel = Default::default();
    for (bytes, map) in
        std::iter::once(CORE_PAIR).chain(Selection::all().iter().map(portable::pair))
    {
        let artifact = CompactArtifact::from_bytes(bytes, &cancel).unwrap();
        assert!(artifact.source_package().is_none());
        assert_eq!(artifact.to_bytes(&cancel).unwrap(), bytes);
        let header = format!("image\t{:016x}", artifact.executable_fingerprint());
        assert!(map.lines().any(|line| line == header));
    }
}

#[test]
fn a_generic_enum_executes_only_its_closed_payload_layout() {
    let cancel = Default::default();
    let checked = bare_program(include_str!(
        "../../../tests/fixtures/language_foundation/closed-enum-layout.kgr"
    ));
    let mir =
        lower_program_with_demands(&bare_compilation(&checked), &Default::default(), None).unwrap();
    let verified = source_free_compact(&mir, &cancel);
    let program = verified.program();
    let root = &program.modules[program.root.index()];
    let packet = root
        .enumerations
        .iter()
        .filter_map(|ty| verified.layout_definition(ty)?.enumeration())
        .find(|layout| layout.declaration.name() == Some("Packet"))
        .unwrap();
    assert_eq!(packet.arguments.len(), 1);
    assert!(packet.arguments.iter().all(Ty::is_concrete));
    assert_eq!(packet.variants[0].payload, packet.arguments);
    assert!(packet.variants[1].payload.is_empty());

    let linked = Engine::default().link(verified, &cancel).unwrap();
    let classify = linked.bind::<(bool,), i32>("classify").unwrap();
    let mut actor = linked.runtime(Default::default());
    assert_eq!(
        actor.call_with_cancel(classify, (true,), &cancel).unwrap(),
        42
    );
    assert_eq!(
        actor.call_with_cancel(classify, (false,), &cancel).unwrap(),
        0
    );
}

#[test]
fn reference_named_user_types_execute_as_ordinary_structs() {
    let cancel = Default::default();
    let checked = bare_program(include_str!(
        "../../../tests/fixtures/reference_named_aggregates.kgr"
    ));
    let mir =
        lower_program_with_demands(&bare_compilation(&checked), &Default::default(), None).unwrap();
    let verified = source_free_compact(&mir, &cancel);
    let program = verified.program();
    let index = program
        .functions
        .iter()
        .position(|body| body.identity.declaration.name() == Some("update"))
        .unwrap();
    assert_eq!(program.functions[index].param_counts(), (1, 0));
    let accesses = verified
        .instructions(FunctionRef::new(index))
        .unwrap()
        .iter()
        .filter_map(|instruction| match instruction.opcode {
            op @ (Opcode::SetStructFieldRef
            | Opcode::GetStructFieldRef
            | Opcode::GetStructFieldScalar) => Some(op),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        accesses,
        [
            Opcode::SetStructFieldRef,
            Opcode::GetStructFieldRef,
            Opcode::GetStructFieldScalar
        ]
    );
    let linked = Engine::default().link(verified, &cancel).unwrap();
    assert_eq!(
        linked
            .runtime(Default::default())
            .run_entry(&cancel)
            .unwrap()
            .scalar::<i32>(),
        Some(42)
    );
}
