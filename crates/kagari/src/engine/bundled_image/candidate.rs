//! Source-free acceptance of the same Core bootstrap used by the offline generator.

use super::{
    CompactImage,
    compact::{
        check_standard_program, compile, core_owners, core_sources, image_root, standard_owners,
        standard_sources,
    },
    generate_compact, map, seal_image_providers,
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_bytecode::{
    artifact::{CompactArtifact, provider},
    program::SlotBank,
};
use kagari_compiler::source::admission::{AdmissionError, CheckedCompilation};
use kagari_core_source::LIBRARY as FOUNDATION;
use kagari_runtime::{
    compact::{
        GenericCtx, GenericLane, GenericNativeFn, GenericOutput, GenericParam, GenericResult,
        Limits, LinkError, NativeFault, NativeLinkFault, NativeTarget,
    },
    error::RuntimeErrorKind,
    native::bundled::{
        Binding, CompactBinding, StorageBinding, core_bindings, core_storage,
        installation::compact::{self as runtime_image, StandardImage},
    },
};
use kagari_sema::db::SemanticDb;
use kagari_source::source::SourceFile;
use kagari_stdlib::{io, portable::compact_installation};
use kagari_types::{
    language::binding::future_declaration,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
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
    reject_swapped_collection_receivers(core, &core_artifact, standard, &cancel);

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

fn reject_swapped_collection_receivers(
    core: &CompactImage,
    core_artifact: &CompactArtifact,
    standard: &CompactImage,
    cancel: &CancellationToken,
) {
    let prefixes = [
        "method\tkagari-std\tcollections\timpl<T> Vec<T>\tlen\t",
        "method\tkagari-std\tcollections\timpl<T> HashSet<T> where T: Eq + Hash\tlen\t",
    ];
    let targets = prefixes.map(|prefix| {
        standard
            .map
            .lines()
            .find_map(|line| line.strip_prefix(prefix))
            .unwrap()
    });
    assert_ne!(targets[0], targets[1]);
    let swapped = standard
        .map
        .lines()
        .map(|line| {
            for (index, prefix) in prefixes.iter().enumerate() {
                if line.strip_prefix(prefix) == Some(targets[index]) {
                    return format!("{prefix}{}", targets[1 - index]);
                }
            }
            line.to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n");

    let standard_artifact = CompactArtifact::from_bytes(&standard.bytes, cancel).unwrap();
    let foundation = provider::project(core_artifact.program(), core_owners(), cancel).unwrap();
    let std_evidence =
        provider::project(standard_artifact.program(), standard_owners(), cancel).unwrap();
    let root = Arc::new(SourceFile::new(
        "memory://compact-swapped-receivers.kgr",
        "pub fn lengths(left: std::collections::Vec<i32>, right: std::collections::HashSet<i32>) -> u64 {\n\
             left.len() + right.len()\n\
         }\n",
    ));
    let sources = standard_sources(&core_sources(cancel).unwrap(), cancel).unwrap();
    let checked =
        check_standard_program(&mut SemanticDb::default(), sources, &root, cancel).unwrap();
    let app = compile(&checked, &foundation, &std_evidence, cancel).unwrap();
    let program = app.program().program();
    let imports = &program.modules[program.root.index()].native_imports;
    let [left, right] = imports.as_slice() else {
        panic!("expected only the probe's two direct Native len calls, got {imports:?}")
    };
    assert_ne!(left.signature.params, right.signature.params);
    let declarations = [left, right].map(|import| {
        let [receiver] = import.signature.params.as_slice() else {
            panic!("expected a single len receiver")
        };
        assert_eq!(SlotBank::for_value(receiver), SlotBank::Ref);
        assert_eq!(import.signature.result, Ty::builtin(BuiltinType::U64));
        let declaration = &import.instance.declaration;
        let segments = declaration.segments();
        let [owner, method] = segments.as_slice() else {
            panic!("expected an inherent Native member")
        };
        assert_eq!(method.name, "len");
        let target = format!("{}\t{}", owner.occurrence, method.occurrence);
        assert!(targets.contains(&target.as_str()));
        (declaration, target)
    });
    let [(left_decl, left_target), (right_decl, right_target)] = declarations;
    assert_ne!(left_target, right_target);
    let install = |map| {
        compact_installation(pair(core), (&standard.bytes, map), None, cancel)
            .unwrap()
            .into_engine()
    };
    let bytes = app.to_bytes(cancel).unwrap();
    let load = || {
        CompactArtifact::from_bytes(&bytes, cancel)
            .unwrap()
            .into_parts()
            .0
    };
    install(&standard.map).link(load(), cancel).unwrap();
    // Both altered selectors name real declarations. Open-generic adapters check
    // the exact receiver when linking a concrete call, not just its carrier bank.
    assert!(matches!(
        install(&swapped).link(load(), cancel),
        Err(LinkError::NativeImport { declaration, source: NativeLinkFault::Mismatch })
            if [left_decl, right_decl].contains(&&declaration)
    ));
}

const PROBE_STORAGE: NativeTarget = NativeTarget::new("kagari-std", &["generic_probe"], "Cell");
const PROBE_CELL: GenericParam = GenericParam::Managed {
    target: PROBE_STORAGE,
    arguments: &[0],
};
const PROBE_VALUE: GenericParam = GenericParam::TypeParam(0);

struct MakeCell;

impl GenericNativeFn for MakeCell {
    const PARAMETERS: &'static [GenericParam] = &[PROBE_VALUE];
    const RESULT: GenericResult = GenericResult::Value(PROBE_CELL);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let value = cx.arg(0)?;
        let cell = cx.alloc(())?;
        let lane = cx.lane(&cell, 0)?;
        cx.resize::<()>(&cell, &[(lane, 1)])?;
        cx.push::<()>(&cell, lane, &value)?;
        Ok(GenericOutput::Value(cell))
    }
}

struct ReadCell;

impl GenericNativeFn for ReadCell {
    const PARAMETERS: &'static [GenericParam] = &[PROBE_CELL];
    const RESULT: GenericResult = GenericResult::Value(PROBE_VALUE);

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let cell = cx.arg(0)?;
        let lane = cx.lane(&cell, 0)?;
        let value = cx.get::<()>(&cell, lane, 0)?;
        Ok(GenericOutput::Value(value))
    }
}

#[test]
fn generic_storage_installation_uses_only_the_selected_provider_image() {
    let cancel = CancellationToken::default();
    let core = generate_compact(true, &cancel).unwrap().remove(0);
    let core_artifact = CompactArtifact::from_bytes(&core.bytes, &cancel).unwrap();
    let foundation = provider::project(core_artifact.program(), core_owners(), &cancel).unwrap();
    let owner = ModuleIdentity::new("kagari-std", ["generic_probe"]).unwrap();
    let providers = image_root("generic-provider", core_and(&owner)).unwrap();
    let app = Arc::new(SourceFile::new(
        "memory://generic-image-client.kgr",
        format!(
            "{}pub fn probe() -> i32 {{ std::generic_probe::read(std::generic_probe::make(42i32)) }}\n",
            providers.text(),
        ),
    ));
    let declaration = Arc::new(
        SourceFile::new_in_module(
            "memory://generic-image-provider.kgr",
            "pub native struct Cell<T>;\npub native fn make<T>(value: T) -> Cell<T>;\npub native fn read<T>(cell: Cell<T>) -> T;\n",
            owner.clone(),
        )
        .unwrap(),
    );
    let mut sources = core_sources(&cancel).unwrap().assembly();
    sources
        .add_files([declaration, Arc::clone(&providers), Arc::clone(&app)])
        .add_common_aliases(&FOUNDATION.aliases())
        .add_common_aliases(&[("std".into(), owner.package().clone())].into());
    let sources = sources.finish(&cancel).unwrap();
    let storage = || StorageBinding::generic::<()>(PROBE_STORAGE, &[GenericLane::TypeParam(0)]);
    let adapters = || {
        [(
            owner.clone(),
            vec![
                Binding::function("make", CompactBinding::generic::<MakeCell>()),
                Binding::function("read", CompactBinding::generic::<ReadCell>()),
            ],
        )]
    };
    let mut analysis = SemanticDb::default();
    let mut sealed = seal_image_providers(
        &mut analysis,
        &sources,
        core_and(&owner),
        core_bindings().chain(adapters()).collect(),
        &core_storage().chain([storage()]).collect::<Vec<_>>(),
        &cancel,
    )
    .unwrap();
    let expected = sealed
        .evidence
        .iter()
        .find(|record| record.identity == owner)
        .unwrap();
    sealed.targets.retain(|(_, id)| id.module() == &owner);
    let snapshot = analysis.snapshot(sources, &cancel).unwrap();
    let encode = |root: &SourceFile| {
        let checked = snapshot.check_program(root.id(), &cancel).unwrap();
        compile(
            &checked,
            &foundation,
            std::slice::from_ref(expected),
            &cancel,
        )
        .unwrap()
        .to_bytes(&cancel)
        .unwrap()
    };
    let decode = |bytes: &[u8]| {
        let artifact = CompactArtifact::from_bytes(bytes, &cancel).unwrap();
        assert!(artifact.source_package().is_none());
        artifact
    };
    let image = decode(&encode(&providers));
    let app_bytes = encode(&app);
    let app = || decode(&app_bytes).into_parts().0;
    let evidence = provider::project(image.program(), [&owner], &cancel).unwrap();
    map::check_evidence(&evidence, std::slice::from_ref(expected)).unwrap();
    let map = map::encode(
        image.executable_fingerprint(),
        &[&owner].into(),
        &sealed.targets,
        &evidence,
        &cancel,
    )
    .unwrap();
    let install = |storage| {
        runtime_image::install(
            (&core_artifact, &core.map),
            Some(StandardImage {
                pair: (&image, &map),
                adapters: adapters().into(),
                storage,
                omit_output: false,
            }),
            &cancel,
        )
    };
    for (storage, expected) in [
        (vec![], "missing Native storage binding"),
        (
            vec![StorageBinding::generic::<()>(
                PROBE_STORAGE,
                &[GenericLane::TypeParam(1)],
            )],
            "invalid Native storage binding",
        ),
        (
            vec![
                storage(),
                StorageBinding::generic::<()>(
                    NativeTarget::new("kagari-core", &["task"], "Task"),
                    &[GenericLane::TypeParam(0)],
                ),
            ],
            "unselected Native storage owner",
        ),
    ] {
        let Err(error) = install(storage) else {
            panic!("accepted {expected}")
        };
        assert_eq!(error.kind(), RuntimeErrorKind::MetadataConflict);
        assert!(error.to_string().contains(expected), "{error}");
    }
    let core_only = runtime_image::install((&core_artifact, &core.map), None, &cancel)
        .unwrap()
        .into_engine();
    assert!(matches!(
        core_only.link(app(), &cancel),
        Err(LinkError::NativeImport { declaration, source: NativeLinkFault::Missing })
            if declaration.module() == &owner
    ));

    let linked = install(vec![storage()])
        .unwrap()
        .into_engine()
        .link(app(), &cancel)
        .unwrap();
    let probe = linked.bind::<(), i32>("probe").unwrap();
    assert_eq!(
        linked
            .runtime(Limits::default())
            .call(probe, (), &cancel)
            .unwrap(),
        42
    );
}

fn core_and<'a>(owner: &'a ModuleIdentity) -> impl Iterator<Item = &'a ModuleIdentity> {
    core_owners()
        .map(|id| -> &'a ModuleIdentity { id })
        .chain([owner])
}

fn pair(image: &CompactImage) -> (&[u8], &str) {
    (&image.bytes, &image.map)
}
