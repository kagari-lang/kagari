use super::common::{cold_compact_artifact, compile_compact, verify_stripped_compact};
use crate::{authored_standard, io, portable};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::CompactArtifact;
use kagari_core_source::include_foundation;
use kagari_runtime::compact::{CompactProviders, EntryFailure, LinkError, NativeLinkFault};
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use std::sync::{Arc, Mutex};

#[test]
fn bundled_standard_links_exact_output_and_executes_after_source_drop() {
    let cancel = CancellationToken::default();
    let (source, root) = authored_standard::capture(
        "portable-installation.kgr",
        include_str!("../../../tests/fixtures/portable-installation.kgr"),
        true,
    );
    let bytes =
        CompactArtifact::from_verified(compile_compact(source, root, true, &cancel), &cancel)
            .unwrap()
            .to_bytes(&cancel)
            .unwrap();
    let decode = || verify_stripped_compact(&bytes, &cancel);
    for (providers, missing_io) in [
        (CompactProviders::core(&cancel).unwrap(), false),
        (
            portable::installation(Default::default(), &cancel).unwrap(),
            true,
        ),
    ] {
        let Err(error) = providers.into_engine().link(decode(), &cancel) else {
            panic!("source-free artifact linked without its I/O provider");
        };
        assert!(
            matches!(error, LinkError::NativeImport { declaration, source: NativeLinkFault::Missing }
            if declaration.module().package().as_str() == "kagari-std"
                && (!missing_io || declaration.module().segments().eq(["io"])))
        );
    }

    let messages = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&messages);
    let output = io::bindings(move |text, suffix| {
        sink.lock().unwrap().push(format!("{text}{suffix}"));
        Ok(())
    });
    let engine = portable::installation(
        portable::InstallationOptions {
            output: Some(output),
            ..Default::default()
        },
        &cancel,
    )
    .unwrap()
    .into_engine();
    let program = engine.link(decode(), &cancel).unwrap();
    assert!(messages.lock().unwrap().is_empty());
    let result = program
        .runtime(Default::default())
        .run_entry(&cancel)
        .unwrap();
    assert_eq!(result.scalar::<i32>(), Some(42));
    assert_eq!(
        *messages.lock().unwrap(),
        ["portable hello 😀", "second line\n"]
    );
}

#[test]
fn backtrace_reads_the_capture_stack_after_its_caller_returns() {
    let cancel = CancellationToken::default();
    let (source, root) = authored_standard::capture(
        "backtrace.kgr",
        include_str!("../../../tests/fixtures/execution/backtrace.kgr"),
        false,
    );
    let program = cold_compact_artifact(compile_compact(source, root, true, &cancel), &cancel);
    let engine = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine();
    let program = engine.link(program, &cancel).unwrap();
    let mut runtime = program.runtime(Default::default());
    let saved = runtime.run_entry(&cancel).unwrap().string_root().unwrap();
    let text = runtime.string(&saved).unwrap();
    let mut frames = text.lines();
    let capture = frames
        .find(|line| line.contains("::remember (word PC "))
        .unwrap_or_else(|| panic!("missing capture caller: {text}"));
    assert!(capture.contains("backtrace.kgr at bytes "), "{text}");
    assert!(
        frames.any(|line| line.contains("::main (word PC ")),
        "{text}"
    );
    assert!(!text.contains("::read_later"), "{text}");
}

#[test]
fn plain_err_propagates_without_a_backtrace_provider() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let root = sources
        .set(
            "plain-err.kgr",
            include_str!("../../../tests/fixtures/execution/plain-err.kgr").into(),
            SourceLayer::Base,
        )
        .unwrap();
    let source = include_foundation(sources.snapshot(), &cancel).unwrap();
    let program = cold_compact_artifact(compile_compact(source, root, false, &cancel), &cancel);
    let engine = CompactProviders::core(&cancel).unwrap().into_engine();
    let program = engine.link(program, &cancel).unwrap();
    let mut runtime = program.runtime(Default::default());
    let value = runtime.run_entry(&cancel).unwrap();
    let EntryFailure { payload } = runtime.entry_failure(&value).unwrap().unwrap();
    assert_eq!(payload.scalar::<i32>(), Some(37));
}

#[test]
fn core_only_native_reductions_execute_selected_iter_and_next_from_bytecode() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let root = sources
        .set(
            "foundation-reductions.kgr",
            include_str!("../../../tests/fixtures/execution/foundation-reductions.kgr").into(),
            SourceLayer::Base,
        )
        .unwrap();
    let source = include_foundation(sources.snapshot(), &cancel).unwrap();
    let program = cold_compact_artifact(compile_compact(source, root, false, &cancel), &cancel);
    for name in ["sum", "product"] {
        let imports = program
            .program()
            .modules
            .iter()
            .flat_map(|module| &module.native_imports);
        assert!(
            imports.into_iter().any(|import| {
                import.binding.name() == Some(name)
                    && matches!(import.callables.as_slice(), [iter, next]
                    if iter.requirement.member.name() == Some("iter")
                        && next.requirement.member.name() == Some("next")
                        && iter.structurally_valid() && next.structurally_valid())
            }),
            "missing concrete Native {name} with iterator callbacks"
        );
    }
    let engine = CompactProviders::core(&cancel).unwrap().into_engine();
    let program = engine.link(program, &cancel).unwrap();
    assert_eq!(
        program
            .runtime(Default::default())
            .run_entry(&cancel)
            .unwrap()
            .scalar::<bool>(),
        Some(true)
    );
}

#[test]
fn concrete_conversions_forward_to_intrinsic_and_native_methods() {
    let cancel = CancellationToken::default();
    let (source, root) = authored_standard::capture(
        "conversion-forwarding.kgr",
        include_str!("../../../tests/fixtures/execution/conversion-forwarding.kgr"),
        false,
    );
    let program = cold_compact_artifact(compile_compact(source, root, true, &cancel), &cancel);
    let engine = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine();
    let program = engine.link(program, &cancel).unwrap();
    assert_eq!(
        program
            .runtime(Default::default())
            .run_entry(&cancel)
            .unwrap()
            .scalar::<bool>(),
        Some(true)
    );
}

#[test]
fn struct_field_updates_mutate_shared_struct_handle_in_place() {
    let cancel = CancellationToken::default();
    let (source, root) = authored_standard::capture(
        "struct-alias.kgr",
        include_str!("../../../tests/fixtures/execution/struct-alias.kgr"),
        false,
    );
    let program = cold_compact_artifact(compile_compact(source, root, true, &cancel), &cancel);
    let engine = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine();
    let program = engine.link(program, &cancel).unwrap();
    assert_eq!(
        program
            .runtime(Default::default())
            .run_entry(&cancel)
            .unwrap()
            .scalar::<i32>(),
        Some(9)
    );
}
