//! Source-free acceptance of the same Core bootstrap used by the offline generator.

use super::{
    CompactImage,
    compact::{
        check_standard_program, compile, core_owners, core_sources, standard_owners,
        standard_sources,
    },
    generate_compact,
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::{CompactArtifact, provider};
use kagari_compiler::source::admission::{AdmissionError, CheckedCompilation};
use kagari_runtime::{
    error::RuntimeErrorKind, native::bundled::installation::compact as runtime_image,
};
use kagari_sema::db::SemanticDb;
use kagari_source::source::SourceFile;
use kagari_stdlib::{io, portable::compact_installation};
use kagari_types::{language::binding::future_declaration, ty::TyKind};
use std::sync::{Arc, Mutex};

#[test]
fn compact_image_pairs_carry_the_evaluated_future_task_contract() {
    let cancel = CancellationToken::default();
    let images = generate_compact(false, &cancel).expect("offline Core and Std pairs");
    assert_eq!(
        images.iter().map(|image| image.stem).collect::<Vec<_>>(),
        ["core", "standard"]
    );
    for image in images {
        let artifact = CompactArtifact::from_bytes(&image.bytes, &cancel).unwrap();
        assert!(artifact.source_package().is_none());
        assert_eq!(
            image.map.lines().nth(1).unwrap(),
            format!("image\t{:016x}", artifact.executable_fingerprint())
        );
        let task = artifact
            .program()
            .program()
            .modules
            .iter()
            .find(|module| {
                module.identity.package().as_str() == "kagari-core"
                    && module.identity.segments().eq(["task"])
            })
            .expect("Task owner in both products");
        let [evidence] = provider::project(artifact.program(), [&task.identity], &cancel)
            .unwrap()
            .try_into()
            .ok()
            .unwrap();
        let spawn = evidence
            .native_declarations
            .iter()
            .find(|record| record.declaration.name() == Some("spawn"))
            .unwrap();
        let parameter = &spawn.function.signature.params[1].ty;
        assert!(
            matches!(parameter.kind(), TyKind::NativeObject(future) if future.declaration == future_declaration())
        );
        let task_entries = image
            .map
            .lines()
            .filter(|line| line.contains("\tkagari-core\ttask"));
        if image.stem == "core" {
            assert_eq!(
                task_entries.collect::<Vec<_>>(),
                [
                    "provider\tkagari-core\ttask",
                    "fn\tkagari-core\ttask\tjoin\t0",
                    "fn\tkagari-core\ttask\ttry_join\t0",
                    "method\tkagari-core\ttask\timpl TaskScope\tspawn\t0\t0",
                    "method\tkagari-core\ttask\timpl<T> Task<T>\tcancel\t1\t0",
                ]
            );
        } else {
            assert_eq!(task_entries.count(), 0, "Std must not claim Core selectors");
            assert!(
                image
                    .map
                    .lines()
                    .any(|line| line == "fn\tkagari-std\tio\tprintln\t0")
            );
        }
    }
}

#[test]
fn offline_core_to_std_candidate() {
    let cancel = CancellationToken::default();
    let images = generate_compact(false, &cancel).expect("offline Core and Std pairs");
    let [core_image, standard_image] = images.as_slice() else {
        panic!("expected Core and Std pairs");
    };
    let core_pair = pair(core_image);
    let standard_pair = pair(standard_image);
    let core_image = CompactArtifact::from_bytes(core_pair.0, &cancel).unwrap();
    let standard_image = CompactArtifact::from_bytes(standard_pair.0, &cancel).unwrap();
    let foundation = provider::project(core_image.program(), core_owners(), &cancel).unwrap();
    let std_evidence =
        provider::project(standard_image.program(), standard_owners(), &cancel).unwrap();
    let messages = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&messages);
    let output = io::bindings(move |text, suffix| {
        sink.lock().unwrap().push((text.to_owned(), suffix));
        Ok(())
    });
    let root = Arc::new(SourceFile::new(
        "memory://compact-bundled-providers.kgr",
        include_str!("../../../tests/fixtures/compact-bundled-providers.kgr"),
    ));
    let sources = standard_sources(&core_sources(&cancel).unwrap(), &cancel).unwrap();
    let checked =
        check_standard_program(&mut SemanticDb::default(), sources, &root, &cancel).unwrap();
    // Neither the legacy embedded product nor a second Core sealing may supply
    // executable admission evidence implicitly.
    for (required, core, std) in [
        (foundation.as_slice(), &[][..], std_evidence.as_slice()),
        (std_evidence.as_slice(), foundation.as_slice(), &[][..]),
    ] {
        let missing = CheckedCompilation::from_image_sources(&checked, core, std, &cancel)
            .err()
            .expect("neither provider cohort may be supplied implicitly");
        assert!(
            matches!(missing, AdmissionError::MissingNativeEvidence(ref id) if required.iter().any(|module| {
                module.native_declarations.iter().any(|record| &record.declaration == id)
            })),
            "expected an authored Native target from the omitted cohort: {missing:?}"
        );
    }

    let bytes = compile(&checked, &foundation, &std_evidence, &cancel)
        .expect("offline Std application")
        .to_bytes(&cancel)
        .unwrap();
    drop((
        checked,
        root,
        foundation,
        std_evidence,
        core_image,
        standard_image,
    ));
    let load = || {
        let (program, source) = CompactArtifact::from_bytes(&bytes, &cancel)
            .unwrap()
            .into_parts();
        assert!(source.is_none());
        program
    };
    let no_output = compact_installation(core_pair, standard_pair, None, &cancel).unwrap();
    let error = no_output
        .run_units([(load(), "providers")], &cancel)
        .unwrap_err();
    let error = error.to_string();
    assert!(
        error.contains("native application is not installed") && error.contains("print"),
        "expected missing output binding: {error}"
    );

    let providers = compact_installation(core_pair, standard_pair, Some(output), &cancel).unwrap();
    assert!(
        messages.lock().unwrap().is_empty(),
        "cold installation never calls the sink"
    );
    let task = compact_installation(
        core_pair,
        standard_pair,
        Some(io::bindings(|_, _| panic!("task probe must not use I/O"))),
        &cancel,
    )
    .unwrap();
    assert_eq!(
        task.run_task_scope_i32(load(), "task_provider", &cancel)
            .unwrap(),
        42
    );
    let error = providers
        .run_units(
            [(load(), "providers"), (load(), "inconsistent_list_length")],
            &cancel,
        )
        .expect_err("the equal prefix must not hide an extra element");
    let error = error.to_string();
    assert!(
        error.starts_with("Compact execution of inconsistent_list_length:")
            && error.contains("collection iteration differs from its declared length"),
        "expected the length trap, got {error}"
    );
    assert_eq!(
        *messages.lock().unwrap(),
        [
            (String::new(), ""),
            ("é-kagari".into(), "\n"),
            ("array comparison".into(), "\n"),
            ("numeric methods".into(), "\n"),
            ("é".into(), "\n"),
            ("reductions".into(), "\n"),
            ("list interface".into(), "\n"),
            ("set content equality".into(), "\n"),
            ("map content equality".into(), "\n"),
            (
                "<interface>/<interface>/<interface>/concrete list".into(),
                "\n"
            ),
        ]
    );
}

#[test]
fn compact_installation_rejects_wrong_pair_and_unmatched_selector() {
    let cancel = CancellationToken::default();
    let images = generate_compact(false, &cancel).unwrap();
    let [core, standard] = images.as_slice() else {
        panic!("expected Core and Std pairs")
    };
    let stale = core.map.replace("\tspawn\t0\t0\n", "\tspawn\t0\t1\n");
    assert_ne!(stale, core.map);
    let core_artifact = CompactArtifact::from_bytes(&core.bytes, &cancel).unwrap();
    for (map, expected) in [
        (standard.map.as_str(), "different image"),
        (stale.as_str(), "missing or repeated checked Native target"),
    ] {
        let error = runtime_image::install((&core_artifact, map), None, &cancel)
            .err()
            .unwrap();
        assert_eq!(error.kind(), RuntimeErrorKind::MetadataConflict);
        assert!(error.to_string().contains(expected), "{error}");
    }
    // Both selectors still point at real, distinct `debug` declarations. Their
    // identical result and reference bank must not hide the swapped receivers.
    let list = "impl<T> Debug for List<T>";
    let mutable = "impl<T> Debug for MutableList<T>";
    let swapped = standard
        .map
        .lines()
        .map(|line| {
            if line.contains(list) {
                line.replace(list, mutable)
            } else {
                line.replace(mutable, list)
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert_ne!(swapped, standard.map);
    let error = compact_installation(pair(core), (&standard.bytes, &swapped), None, &cancel)
        .err()
        .expect("swapped collection Debug selectors must not authorize");
    assert_eq!(error.kind(), RuntimeErrorKind::MetadataConflict);
    assert!(
        error
            .to_string()
            .contains("typed adapter signature does not match"),
        "{error}"
    );

    let invalid_output = standard.map.replace("\tprintln\t0\n", "\tprintln\t1\n");
    assert_ne!(invalid_output, standard.map);
    let error = compact_installation(
        pair(core),
        (&standard.bytes, &invalid_output),
        None,
        &cancel,
    )
    .err()
    .unwrap();
    assert_eq!(error.kind(), RuntimeErrorKind::MetadataConflict);
    assert!(
        error
            .to_string()
            .contains("missing or repeated omitted Native target"),
        "{error}"
    );
}

fn pair(image: &CompactImage) -> (&[u8], &str) {
    (&image.bytes, &image.map)
}
