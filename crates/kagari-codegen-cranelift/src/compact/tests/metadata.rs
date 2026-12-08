use super::{OVERFLOW, compile, emit_source, round_trip, widen_first_load};
use crate::CraneliftBackend;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::native::{MetadataError, validate};
use kagari_exec::{
    ids::FunctionRef,
    native::{
        ExecutableFunctionArtifact, ExecutableSafepointKind, ExecutableStackMapLocation,
        ExecutableStackMapSlot, ExecutableStackValueKind,
    },
};

#[test]
fn compact_metadata_requires_exact_ordered_word_sites() {
    let mut wide = emit_source(OVERFLOW);
    let (short, short_id) = round_trip(wide.clone());
    widen_first_load(&mut wide);
    let (wide, id) = round_trip(wide);
    assert_eq!(id, short_id);
    let cancel = CancellationToken::default();
    let backend = CraneliftBackend::for_host().unwrap();
    let entry = compile(&backend, wide, id).unwrap();
    let artifact = &entry.native().artifact;
    let check = |artifact: &ExecutableFunctionArtifact| {
        validate(entry.program(), id, artifact, &cancel).map(|_| ())
    };
    check(artifact).unwrap();
    let mismatch = |kind, expected, actual| {
        Err(MetadataError::PointPc {
            kind,
            expected,
            actual,
        })
    };

    // Same function slot and semantics, different encoding and word PCs.
    assert_eq!(
        validate(&short, short_id, artifact, &cancel).map(|_| ()),
        mismatch("safepoint", Some(3), Some(4))
    );
    for bad_pc in [2, 3, usize::MAX] {
        // Extension word; instruction ordinal (also a real load start); out of bounds.
        let mut bad = artifact.clone();
        bad.safepoints[1].instruction_offset = bad_pc;
        assert_eq!(check(&bad), mismatch("safepoint", Some(4), Some(bad_pc)));
    }
    let mut bad = artifact.clone();
    bad.code.traps[0].instruction_offset = 0;
    assert_eq!(check(&bad), mismatch("overflow trap", Some(4), Some(0)));

    let mut bad = artifact.clone();
    bad.safepoints.swap(0, 1);
    assert_eq!(check(&bad), mismatch("safepoint", Some(0), Some(4)));
    let mut bad = artifact.clone();
    let ret = bad.safepoints.pop().unwrap();
    assert_eq!(
        check(&bad),
        mismatch("safepoint", Some(ret.instruction_offset), None)
    );
    let mut bad = artifact.clone();
    let last_trap = bad.code.traps.last().unwrap().clone();
    let last_trap_pc = last_trap.instruction_offset;
    bad.code.traps.push(last_trap);
    assert_eq!(
        check(&bad),
        mismatch("overflow trap", None, Some(last_trap_pc))
    );
}

#[test]
fn compact_metadata_checks_descriptor_claims() {
    let (program, id) = round_trip(emit_source(OVERFLOW));
    let backend = CraneliftBackend::for_host().unwrap();
    let entry = compile(&backend, program, id).unwrap();
    let artifact = &entry.native().artifact;
    let program = entry.program();
    let cancel = CancellationToken::default();
    let reject = |mutate: fn(&mut ExecutableFunctionArtifact), error| {
        let mut bad = artifact.clone();
        mutate(&mut bad);
        assert_eq!(validate(program, id, &bad, &cancel).unwrap_err(), error);
    };
    let wrong = FunctionRef::new(id.index() + 1);
    let mut wrong_body = artifact.clone();
    wrong_body.function = wrong;
    assert_eq!(
        validate(program, id, &wrong_body, &cancel).unwrap_err(),
        MetadataError::WrongFunction {
            expected: id,
            actual: wrong
        }
    );
    reject(
        |artifact| artifact.safepoints[0].kind = ExecutableSafepointKind::CallBoundary,
        MetadataError::InvalidSafepoint(0),
    );
    reject(
        |artifact| {
            artifact.safepoints[0]
                .stack_map
                .live_slots
                .push(ExecutableStackMapSlot {
                    location: ExecutableStackMapLocation::Local(0),
                    value_kind: ExecutableStackValueKind::GcManaged,
                })
        },
        MetadataError::InvalidSafepoint(0),
    );
    reject(
        |artifact| artifact.code.traps[0].reason.clear(),
        MetadataError::InvalidTrap(3),
    );
    reject(
        |artifact| artifact.debug.has_line_tables = true,
        MetadataError::DebugMetadata,
    );
    cancel.cancel();
    assert_eq!(
        validate(program, id, artifact, &cancel).unwrap_err(),
        MetadataError::Cancelled
    );
}

#[cfg(all(target_arch = "x86_64", target_os = "windows", target_env = "msvc"))]
#[test]
fn compact_metadata_admits_in_memory_aot_output() {
    use super::{LATER_OVERFLOW, add_sites, project};
    use kagari_bytecode::compact::native::bundle;
    use kagari_exec::{
        abi::{compact_native_call::overflow_status, native::ExecutableEntryPoint},
        native_bundle::NativeBundleManifest,
    };

    let mut draft = emit_source(LATER_OVERFLOW);
    widen_first_load(&mut draft);
    let (program, id) = round_trip(draft);
    let backend = CraneliftBackend::for_aot().unwrap();
    let product = backend
        .emit_compact_object(id, |sink| project(&program, id, sink))
        .unwrap();
    assert!(!product.bytes.is_empty());
    let artifact = product.artifact;
    let ExecutableEntryPoint::Symbol(symbol) = &artifact.code.entry else {
        panic!("relocatable AOT output must have a symbolic entry");
    };
    assert_eq!(symbol, &bundle::symbol(id));
    let build_contract = "0".repeat(64);
    let manifest = NativeBundleManifest {
        magic: *b"KGAO",
        format: 1,
        build_contract: build_contract.clone(),
        runtime_abi: artifact.code.runtime_abi_version.clone(),
        helper_abi: artifact.code.runtime_helper_abi_version.clone(),
        backend: artifact.code.backend.to_string(),
        target: artifact.code.target.triple.clone(),
        pointer_width: artifact.code.target.pointer_width,
        cpu_features: artifact.code.target.features.clone(),
        backend_options: backend.configuration.options.clone(),
        // This object has not been linked into a deployment image.
        bytecode_digest: [0; 32],
        image_digest: [0; 32],
        export: None,
        module: program.owner_module(id).unwrap().index() as u32,
        function: id.index() as u32,
        symbol: symbol.clone(),
        safepoints: artifact
            .safepoints
            .iter()
            .map(|point| u32::try_from(point.instruction_offset).unwrap())
            .collect(),
        overflow_points: artifact
            .code
            .traps
            .iter()
            .map(|point| u32::try_from(point.instruction_offset).unwrap())
            .collect(),
    };
    let wire = bundle::encode_manifest(&manifest, &build_contract).unwrap();
    let decoded = bundle::decode_manifest(&wire, &build_contract).unwrap();
    let cancel = CancellationToken::default();
    let sites = add_sites(&program, id);
    assert_eq!(sites[0], 4);
    assert_eq!(
        artifact
            .code
            .traps
            .iter()
            .map(|trap| trap.instruction_offset)
            .collect::<Vec<_>>(),
        sites
    );
    let admitted = bundle::verify_entry(&decoded, &program, &cancel).unwrap();
    assert_eq!(admitted, artifact);
    let metadata = validate(&program, id, &admitted, &cancel).unwrap();
    for pc in sites {
        let origin = metadata
            .overflow_origin(overflow_status(pc).unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(origin.pc as usize, pc);
    }

    let jit = compile(&CraneliftBackend::for_host().unwrap(), program, id).unwrap();
    let jit_artifact = &jit.native().artifact;
    assert!(
        matches!(&jit_artifact.code.entry, ExecutableEntryPoint::Native { symbol: name, .. } if name == symbol)
    );
    assert_eq!(jit_artifact.safepoints, artifact.safepoints);
    assert_eq!(jit_artifact.code.traps, artifact.code.traps);

    let mut incomplete = artifact;
    incomplete.code.traps.pop().unwrap();
    assert_eq!(
        validate(jit.program(), id, &incomplete, &cancel).unwrap_err(),
        MetadataError::PointPc {
            kind: "overflow trap",
            expected: Some(sites[1]),
            actual: None,
        }
    );
}
