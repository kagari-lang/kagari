//! Source-free acceptance of the same Core bootstrap used by the offline generator.

use super::{
    CompactImage,
    compact::{compile, core_owners, core_sources, standard_sources},
    generate_compact,
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::CompactArtifact,
    verify::VerifiedCompactProgram,
    word::{Opcode, Operands},
};
use kagari_compiler::source::admission::{AdmissionError, CheckedCompilation};
use kagari_core_image::PAIR as CORE_PAIR;
use kagari_core_source::LIBRARY as FOUNDATION;
use kagari_exec::{
    declarations::executable::bundled,
    declarations::{
        TypeDefKind,
        native::{NativeStorageLayout, is_buffer_declaration},
    },
    ids::FunctionRef,
};
use kagari_runtime::{
    compact::NativeLinkFault,
    error::RuntimeErrorKind,
    native::bundled::{
        core_modules,
        installation::compact::{self as runtime_image, StandardImage},
    },
};
use kagari_sema::db::SemanticDb;
use kagari_source::source::SourceFile;
use kagari_std_source::add_standard_defaults;
use kagari_stdlib::{
    io,
    portable::{self, compact_installation},
    selection::{Selection, StdModule},
};
use kagari_types::{
    language::binding::{bound_declaration, bounded_range, future_declaration, option},
    ty::TyKind,
    visibility::Visibility,
};
use std::{
    collections::HashSet,
    slice,
    sync::{Arc, Mutex},
};

#[test]
fn compact_image_pairs_carry_the_buffer_and_evaluated_future_task_contracts() {
    let cancel = CancellationToken::default();
    let images = generate_compact(false, &cancel).expect("offline Core and Std pairs");
    assert_eq!(
        images.iter().map(|image| image.stem).collect::<Vec<_>>(),
        [
            "core",
            "collections",
            "math",
            "json",
            "random",
            "debug",
            "io",
            #[cfg(feature = "std-log")]
            "log",
        ]
    );
    let installed = &images[0];
    let core = CompactArtifact::from_bytes(&installed.bytes, &cancel).unwrap();
    let foundation = bundled::read(
        &installed.map,
        core.executable_fingerprint(&cancel).unwrap(),
        core_owners(),
        &cancel,
    )
    .unwrap();
    for image in &images {
        let artifact = CompactArtifact::from_bytes(&image.bytes, &cancel).unwrap();
        assert!(artifact.source_package().is_none());
        let program = artifact.program().program();
        assert!(
            program.source_manifest.is_some(),
            "{} Debug documents",
            image.stem
        );
        assert!(
            program
                .functions
                .iter()
                .any(|body| !body.debug.origins.is_empty()),
            "{} Debug origins",
            image.stem
        );
        assert_eq!(
            image.map.lines().nth(1).unwrap(),
            format!(
                "image\t{:016x}",
                artifact.executable_fingerprint(&cancel).unwrap()
            )
        );
        let buffer = foundation
            .iter()
            .flat_map(|module| &module.native_storage)
            .find(|storage| is_buffer_declaration(&storage.declaration))
            .expect("sealed Alloc buffer in both products");
        assert_eq!(
            buffer.definition.kind,
            TypeDefKind::NativeStorage(NativeStorageLayout::Opaque)
        );
        assert_eq!(buffer.definition.generic_params.len(), 1);
        let task = foundation
            .iter()
            .find(|module| {
                module.identity.package().as_str() == "kagari-core"
                    && module.identity.segments().eq(["task"])
            })
            .expect("Task owner in both products");
        let spawn = task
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
            check_range_witnesses(artifact.program());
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
            assert_eq!(
                image
                    .map
                    .lines()
                    .any(|line| line == "fn\tkagari-std\tio\tprintln\t0"),
                image.stem == "io"
            );
        }
    }
}

// Follow the synthetic client's actual calls. A declaration or an unused
// instantiation elsewhere in the image cannot supply this witness.
fn check_range_witnesses(product: &VerifiedCompactProgram) {
    let program = product.program();
    let main = program.entry.unwrap();
    let bound = bound_declaration();
    let mut seen = HashSet::new();
    let mut pulls = HashSet::new();
    let mut calls = product.instructions(main).unwrap().iter().filter_map(|op| {
        assert!(!matches!(
            op.opcode,
            Opcode::CallInterface | Opcode::MakeInterface
        ));
        match (op.opcode, op.operands) {
            (Opcode::CallDirect, Operands::CallDirect { target, .. }) => {
                Some(FunctionRef::new(target as usize))
            }
            _ => None,
        }
    });
    while let Some(iter) = calls.next() {
        let next = calls.next().expect("pull after range conversion");
        let open = product.function(iter).unwrap();
        assert_eq!(open.identity.module(), bound.module());
        assert_eq!(open.identity.declaration.name(), Some("iter"));
        let [receiver] = open.signature.params.as_slice() else {
            panic!("iter receiver")
        };
        let (item, inclusive) = bounded_range(receiver).expect("bounded Core range receiver");
        let TyKind::Builtin(integer) = item.kind() else {
            panic!("integer item")
        };
        assert!(seen.insert((integer.integer_layout().unwrap(), inclusive)));

        let TyKind::Struct(cursor) = open.signature.result.kind() else {
            panic!("concrete cursor")
        };
        assert_eq!(cursor.declaration.module(), bound.module());
        assert_eq!(cursor.declaration.name(), Some("RangeCursor"));
        assert_eq!(cursor.arguments.as_slice(), slice::from_ref(item));
        let body = product.function(next).unwrap();
        assert_eq!(body.identity.module(), bound.module());
        assert_eq!(body.identity.declaration.name(), Some("next"));
        assert_eq!(
            body.signature.params.as_slice(),
            slice::from_ref(&open.signature.result)
        );
        assert_eq!(body.signature.result, option(item.clone()));
        pulls.insert(next);

        let conversion = product.instructions(iter).unwrap();
        assert!(conversion.iter().any(|op| {
            matches!(op.operands, Operands::Construct { layout, .. }
                if op.opcode == Opcode::MakeStruct
                    && product.struct_layout(iter, layout).is_some_and(|s| s.declaration == cursor.declaration && s.arguments == cursor.arguments))
        }));
        for id in [iter, next] {
            assert!(
                product.instructions(id).unwrap().iter().all(|op| {
                    !matches!(op.opcode, Opcode::MakeInterface | Opcode::CallInterface)
                })
            );
        }
    }
    assert_eq!(
        pulls.len(),
        8,
        "both bounds share the same pull per integer"
    );
    for width in [8, 16, 32, 64] {
        for signed in [false, true] {
            for inclusive in [false, true] {
                assert!(seen.remove(&((width, signed), inclusive)));
            }
        }
    }
    assert!(seen.is_empty());
}

#[test]
fn offline_core_to_std_candidate() {
    let cancel = CancellationToken::default();
    let images = generate_compact(false, &cancel).expect("offline Core and Std pairs");
    let [core_image, groups @ ..] = images.as_slice() else {
        panic!("expected Core and Std pairs");
    };
    let core_pair = pair(core_image);
    let pairs = Selection::all()
        .iter()
        .zip(groups.iter().map(pair))
        .collect::<Vec<_>>();
    let core_image = CompactArtifact::from_bytes(core_pair.0, &cancel).unwrap();
    let foundation = bundled::read(
        core_pair.1,
        core_image.executable_fingerprint(&cancel).unwrap(),
        core_owners(),
        &cancel,
    )
    .unwrap();
    let mut std_evidence = Vec::new();
    for (group, (bytes, map)) in &pairs {
        let artifact = CompactArtifact::from_bytes(bytes, &cancel).unwrap();
        std_evidence.extend(
            bundled::read(
                map,
                artifact.executable_fingerprint(&cancel).unwrap(),
                &group.owners(),
                &cancel,
            )
            .unwrap(),
        );
    }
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
    let sources =
        standard_sources(&core_sources(&cancel).unwrap(), Selection::all(), &cancel).unwrap();
    let mut assembly = sources.assembly();
    assembly
        .add_files([Arc::clone(&root)])
        .add_common_aliases(&FOUNDATION.aliases());
    add_standard_defaults(&mut assembly, [root.module_identity().package()]);
    let checked = SemanticDb::default()
        .snapshot(assembly.finish(&cancel).unwrap(), &cancel)
        .unwrap()
        .check_program(root.id(), &cancel)
        .unwrap();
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
    drop((checked, root, foundation, std_evidence, core_image));
    let load = || {
        let (program, source) = CompactArtifact::from_bytes(&bytes, &cancel)
            .unwrap()
            .into_parts();
        assert!(source.is_none());
        program
    };
    let no_io = pairs
        .iter()
        .copied()
        .filter(|(group, _)| *group != StdModule::Io)
        .collect::<Vec<_>>();
    let no_output = compact_installation(core_pair, &no_io, None, &cancel).unwrap();
    let error = no_output
        .run_units([(load(), "providers")], &cancel)
        .unwrap_err();
    let error = error.to_string();
    assert!(
        error.contains("native application is not installed") && error.contains("print"),
        "expected missing output binding: {error}"
    );

    let providers = compact_installation(core_pair, &pairs, Some(output), &cancel).unwrap();
    assert!(
        messages.lock().unwrap().is_empty(),
        "cold installation never calls the sink"
    );
    let task = compact_installation(
        core_pair,
        &pairs,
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
            ("[40, 2]/[40, 2]/[40, 2]/concrete list".into(), "\n"),
        ]
    );
}

#[test]
fn compact_installation_rejects_wrong_pair_and_swapped_selectors() {
    let cancel = CancellationToken::default();
    let (core_bytes, core_map) = CORE_PAIR;
    let (_, standard_map) = portable::pair(StdModule::Io);
    let stale = core_map.replace("\tspawn\t0\t0\n", "\tspawn\t0\t1\n");
    assert_ne!(stale, core_map);
    let core_artifact = CompactArtifact::from_bytes(core_bytes, &cancel).unwrap();
    runtime_image::install((&core_artifact, core_map), None, &cancel).unwrap();
    for (map, expected) in [
        (standard_map, "different image"),
        (stale.as_str(), "missing or repeated checked Native target"),
    ] {
        let error = runtime_image::install((&core_artifact, map), None, &cancel)
            .err()
            .unwrap();
        assert_eq!(error.kind(), RuntimeErrorKind::MetadataConflict);
        assert!(error.to_string().contains(expected), "{error}");
    }
    // Both operations use the same banks and method name. Swapping the real
    // impl occurrences must fail the exact receiver check, not map lookup.
    let prefixes =
        ["i32", "u32"].map(|ty| format!("method\tkagari-core\tnum\timpl {ty}\twrapping_add\t"));
    let targets = prefixes.each_ref().map(|prefix| {
        core_map
            .lines()
            .find_map(|line| line.strip_prefix(prefix))
            .unwrap()
    });
    assert_ne!(targets[0], targets[1]);
    let swapped = core_map
        .lines()
        .map(|line| {
            for (index, prefix) in prefixes.iter().enumerate() {
                if line.starts_with(prefix) {
                    return format!("{prefix}{}", targets[1 - index]);
                }
            }
            line.to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n");
    let error = runtime_image::install((&core_artifact, &swapped), None, &cancel)
        .err()
        .expect("swapped concrete numeric receivers");
    assert_eq!(error.kind(), RuntimeErrorKind::MetadataConflict);
    assert!(
        error
            .to_string()
            .contains(&NativeLinkFault::Mismatch.to_string()),
        "{error}"
    );
}

#[test]
fn dependency_layout_agreement_is_per_closed_application() {
    let cancel = CancellationToken::default();
    let map = |group| {
        portable::source_image(group, &cancel)
            .unwrap()
            .artifact
            .program()
            .program()
            .modules
            .iter()
            .find(|module| {
                module
                    .identity
                    .segments()
                    .eq(["collections", "hash", "map"])
            })
            .unwrap()
    };
    let canonical = map(StdModule::Collections);
    let mut dependent = map(StdModule::Json).clone();
    assert!(runtime_image::dependency_matches(canonical, &dependent));
    let layout = dependent
        .layouts
        .iter()
        .find(|l| l.declaration().and_then(|d| d.name()) == Some("HashMap"))
        .expect("concrete map layout")
        .clone();
    let mut canonical = canonical.clone();
    if !canonical.layouts.contains(&layout) {
        canonical.layouts.push(layout.clone());
    }
    assert!(runtime_image::dependency_matches(&canonical, &dependent));
    let current = dependent
        .layouts
        .iter_mut()
        .find(|l| **l == layout)
        .unwrap();
    assert_eq!(current.access, Visibility::Public);
    current.access = Visibility::Private;
    assert!(!runtime_image::dependency_matches(&canonical, &dependent));
}

#[test]
fn compact_installation_rejects_unselected_storage_and_stale_output() {
    let cancel = CancellationToken::default();
    let (core_bytes, core_map) = CORE_PAIR;
    let (standard_bytes, standard_map) = portable::pair(StdModule::Io);
    let core_artifact = CompactArtifact::from_bytes(core_bytes, &cancel).unwrap();
    // Std includes Alloc as a dependency, not as a provider it may select.
    let buffer = core_modules()
        .find(|(_, module)| {
            module
                .storage
                .iter()
                .any(|binding| is_buffer_declaration(binding.declaration()))
        })
        .expect("bundled Alloc storage registration");
    let standard_artifact = CompactArtifact::from_bytes(standard_bytes, &cancel).unwrap();
    let error = runtime_image::install(
        (&core_artifact, core_map),
        Some(StandardImage {
            pair: (&standard_artifact, standard_map),
            modules: vec![buffer],
            owners: StdModule::Io.owners(),
            dependencies: Default::default(),
        }),
        &cancel,
    )
    .err()
    .expect("Std cannot reinstall the Alloc buffer");
    assert_eq!(error.kind(), RuntimeErrorKind::MetadataConflict);
    assert!(
        error
            .to_string()
            .contains("unselected Native storage owner"),
        "{error}"
    );

    let invalid_output = standard_map.replace("\tprintln\t0\n", "\tprintln\t1\n");
    assert_ne!(invalid_output, standard_map);
    let error = compact_installation(
        CORE_PAIR,
        &[(StdModule::Io, (standard_bytes, &invalid_output))],
        None,
        &cancel,
    )
    .err()
    .unwrap();
    assert_eq!(error.kind(), RuntimeErrorKind::MetadataConflict);
    assert!(
        error
            .to_string()
            .contains("missing or repeated checked Native target"),
        "{error}"
    );
}

fn pair(image: &CompactImage) -> (&[u8], &str) {
    (&image.bytes, &image.map)
}
