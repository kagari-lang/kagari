//! One SDK and Runtime predecessor for either kind of input.

use super::Program;
use crate::{
    ArtifactInput, Engine, Error, PackageInput, Result, Runtime,
    advanced::package::{ProjectInputs, VirtualSources},
};
#[cfg(all(feature = "jit", not(target_family = "wasm")))]
use crate::{JitMode, RuntimeLimits};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    patch::{Function, Part, Patch},
    program::{
        Origin,
        sections::{Diagnostics, Document},
    },
};
use kagari_exec::source::text_fingerprint;
use rstest::rstest;
use std::{collections::HashSet, path::Path};

#[test]
fn static_grants_follow_one_owner_and_cells_survive_rejection() -> Result<()> {
    let before = include_str!("../../../tests/fixtures/local-static-before.kgr");
    let added = include_str!("../../../tests/fixtures/local-static-added.kgr");
    let inactive = include_str!("../../../tests/fixtures/local-static-inactive.kgr");
    let updated = include_str!("../../../tests/fixtures/local-static-updated.kgr");
    let engine = Engine::builder().build()?;
    let program = engine.compile(before)?;
    let run = program.bind::<(bool,), i32>("run")?;
    let mut actor = program.actor();
    let mut idle = program.actor();
    assert_eq!(actor.call(run, (false,))?, 0);
    program.reload_source(added)?;
    assert_eq!(actor.call(run, (false,))?, 1);
    // next<i64> first appears while count is unused. Its replacement
    // must inherit the grant when it starts accessing the existing cell.
    program.reload_source(inactive)?;
    assert_eq!(actor.call(run, (true,))?, 42);
    program.reload_source(updated)?;
    assert_eq!(actor.call(run, (true,))?, 3);
    assert_eq!(idle.call(run, (true,))?, 2);
    let error = program.reload_source(before).unwrap_err();
    assert!(
        matches!(&error, Error::Preparation(reason)
        if reason.to_string().contains("count") && reason.to_string().contains("next")),
        "{error:?}"
    );
    assert_eq!(actor.call(run, (false,))?, 5);
    let nested = include_str!("../../../tests/fixtures/local-static-nested.kgr");
    program.reload_source(nested)?;
    assert_eq!(actor.call(run, (false,))?, 12);
    assert_eq!(actor.call(run, (true,))?, 13);
    Ok(())
}

#[rstest]
#[case::mismatch("Token", "unit struct pattern `Token`")]
#[case::same_type("Key", "unit constructor `Key` introduces no binding")]
fn unit_constructor_import_rechecks_unchanged_static_binding(
    #[case] name: &str,
    #[case] reason: &str,
) -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sdk/static-binding");
    let program = Engine::builder().build()?.compile_package(root)?;
    let predecessor = program.patch_predecessor().unwrap();
    let next = program.bind::<(), i32>("next")?;
    let mut actor = program.actor();
    assert_eq!(actor.call(next, ())?, 1);

    // Neither local is read. Only its pattern needs the new Value lookup.
    let api = include_str!("../../../tests/fixtures/sdk/static-binding/src/api.kgr");
    let edited = api.replace(&format!("{name} {{}}"), &format!("{name};"));
    let error = program.reload_files([("src/api.kgr", edited)]).unwrap_err();
    let Some(report) = error.diagnostics() else {
        panic!("expected a pattern diagnostic before patch preparation: {error:?}");
    };
    let [diagnostic] = report.records() else {
        panic!("expected one pattern diagnostic: {error:?}");
    };
    assert_eq!(diagnostic.code, "E0307");
    assert!(diagnostic.message.contains(reason), "{diagnostic:?}");
    assert_eq!(report.excerpt(diagnostic.span.unwrap()), Some(name));
    assert_eq!(program.patch_predecessor(), Some(predecessor));
    assert_eq!(actor.call(next, ())?, 3);
    assert_eq!(program.actor().call(next, ())?, 1);
    Ok(())
}

#[test]
fn unit_constructor_alias_survives_private_form_edits_and_rejected_removal() -> Result<()> {
    let record = include_str!("../../../tests/fixtures/embedding/reload/unit-constructor.kgr");
    let added = record.replace("struct Token {}", "struct Token;");
    let private = added.replace("struct Local {}", "struct Local;");
    let program = Engine::builder().build()?.compile(record)?;
    let read = program.bind::<(), bool>("read")?;
    let mut actor = program.actor();
    assert!(actor.call(read, ())?);
    program.reload_source(&added)?;
    let changed_recipe = private.replace("SAVED: Local = Local {}", "SAVED: Local = Local");
    // A former binder becoming a constructor changes the direct reference
    // commitment even when no initializer token or result type changes.
    let changed_selection = added.replace("struct Probe {}", "struct Probe;");
    for change in [changed_recipe, changed_selection] {
        let error = program.reload_source(&change).unwrap_err();
        assert!(
            matches!(&error, Error::Preparation(reason) if reason.to_string().contains("installed static initializer changed")),
            "{error:?}"
        );
    }
    program.reload_source(&private)?;
    assert!(!actor.call(read, ())?);
    program.reload_source(&added)?;

    // Only the re-export is public. A rejected body would invert the result.
    let error = program
        .reload_source(&record.replace("    same\n", "    !same\n"))
        .unwrap_err();
    assert!(
        matches!(&error, Error::Preparation(reason) if reason.to_string().contains("changed public paths")),
        "{error:?}"
    );
    assert!(!actor.call(read, ())?);
    assert!(program.actor().call(read, ())?);
    Ok(())
}

#[test]
fn only_a_committed_binary_discards_replay_even_with_matching_source() -> Result<()> {
    let cancel = CancellationToken::default();
    let engine = Engine::builder().build()?;
    let initial = "pub fn value() -> i32 { 1 }";
    let text = "pub fn value() -> i32 { 42 }";
    let program = engine.compile_with_cancel(initial, &cancel)?;
    let value = program.bind::<(), i32>("value")?;
    let mut actor = program.actor();
    // Take just the independent implementation. Supply a single diagnostic
    // document so this is a valid attachment even on a stripped base.
    let bytes = engine.export_bytes(text)?;
    let verified = ArtifactInput::bytes(&bytes).verify(&cancel)?;
    let mut body = verified
        .program()
        .functions
        .iter()
        .find(|f| f.identity.declaration.name() == Some("value"))
        .unwrap()
        .clone();
    for point in &mut body.debug.origins {
        point.origin = Origin::Source {
            file: 0,
            span: 0..text.len() as u32,
        };
    }
    let owner = body.identity.module().clone();
    let owners = HashSet::from([owner.clone()]);
    let patch = Patch {
        modules: vec![Part::new(owner)],
        functions: vec![Function::Replace(body)],
        source_manifest: Some(Diagnostics {
            documents: vec![Document {
                uri: "memory:///main.kgr".into(),
                byte_length: text.len() as u32,
                fingerprint: text_fingerprint(text),
            }],
        }),
        source_text: Some(vec![text.into()]),
        ..Patch::default()
    };
    let stage = |target: &Program, bytes: &[u8]| target.prepare_patch(bytes, &owners, &cancel);
    let encode = || {
        patch
            .encode(program.patch_predecessor().unwrap(), &cancel)
            .unwrap()
    };
    let bytes = encode();
    let stale = stage(&program, &bytes)?;
    let stripped = engine.export_bytes(initial)?;
    let independent = engine.load_bytes(&stripped)?;
    assert_eq!(independent.patch_predecessor(), program.patch_predecessor());
    let other = independent.bind::<(), i32>("value")?;
    let mut second = independent.actor();
    assert_eq!(second.call(other, ())?, 1);
    independent.publish(stage(&independent, &bytes)?)?;
    assert_eq!(second.call(other, ())?, 42);
    let stopped = CancellationToken::default();
    stopped.cancel();
    assert!(
        program
            .publish_with_cancel(stage(&program, &bytes)?, &stopped)
            .unwrap_err()
            .is_cancelled()
    );
    assert_eq!(actor.call(value, ())?, 1);
    program.reload_source("pub fn value() -> i32 { 2 }")?;
    assert!(matches!(program.publish(stale), Err(Error::UpdateConflict)));
    assert_eq!(actor.call(value, ())?, 2);
    program.publish(stage(&program, &encode())?)?;
    assert_eq!(actor.call(value, ())?, 42);
    assert!(matches!(
        program.reload_source(initial),
        Err(Error::MissingCompilationContext)
    ));
    Ok(())
}

#[test]
fn a_new_receiver_and_the_retained_reader_share_their_generic_cell() -> Result<()> {
    let before = include_str!("../../../tests/fixtures/local-static-grant-before.kgr");
    let after = include_str!("../../../tests/fixtures/local-static-grant-after.kgr");
    let exercise = |engine: Engine, jit: bool| -> Result<()> {
        let program = engine.compile(before)?;
        let run = program.bind::<(bool,), i32>("run")?;
        let check = |actor: &mut Runtime, use_new, expected| -> Result<()> {
            actor.start_backend_observation();
            assert_eq!(actor.call(run, (use_new,))?, expected);
            let seen = actor.take_backend_observation().unwrap();
            assert_eq!(seen.jit > 0, jit, "{seen:?}");
            assert_eq!(seen.interpreted > 0, !jit, "{seen:?}");
            Ok(())
        };
        let mut actor = program.actor();
        check(&mut actor, false, 1)?;
        assert!(program.public_type("Added", &[]).is_err());
        program.reload_source(after)?;
        program.public_type("Added", &[]).unwrap();
        // Only Added.read adds ten. Stale dispatch would also advance the cell.
        check(&mut actor, true, 12)?;
        check(&mut program.actor(), true, 11)?;
        check(&mut actor, false, 3)?;
        // Replace just the reader. SAVED remains an import from this same module.
        program.reload_source(&after.replace("SAVED()", "SAVED() + 20"))?;
        check(&mut actor, false, 24)?;
        check(&mut program.actor(), false, 21)?;
        Ok(())
    };
    exercise(Engine::builder().build()?, false)?;
    #[cfg(all(feature = "jit", not(target_family = "wasm")))]
    exercise(Engine::builder().with_jit(JitMode::Eager).build()?, true)?;
    Ok(())
}

#[cfg(all(feature = "jit", not(target_family = "wasm")))]
#[test]
fn unchanged_native_caller_roots_its_alias_when_a_leaf_starts_collecting() -> Result<()> {
    let before = include_str!("../../../tests/fixtures/patch-gc-before.kgr");
    let after = include_str!("../../../tests/fixtures/patch-gc-after.kgr");
    // The replacement leaf allocates 4096 arrays. Only run keeps the
    // original array alive across those collections, through an unchanged relay.
    let engine = Engine::builder()
        .with_jit(JitMode::Eager)
        .with_runtime_limits(RuntimeLimits {
            max_heap_bytes: 8192,
            ..RuntimeLimits::default()
        })
        .build()?;
    let program = engine.compile(before)?;
    let run = program.bind::<(i32,), i32>("run")?;
    let mut actor = program.actor();
    let mut check = |expected| -> Result<()> {
        actor.start_backend_observation();
        assert_eq!(actor.call(run, (10,))?, expected);
        let seen = actor.take_backend_observation().unwrap();
        assert!(seen.jit > 0 && seen.interpreted == 0, "{seen:?}");
        Ok(())
    };
    check(12)?;
    program.reload_source(after)?;
    check(4107)
}

#[test]
fn captured_revisions_preserve_actor_state_and_reject_competing_drafts() -> Result<()> {
    let engine = Engine::builder().build()?;
    let cancel = CancellationToken::default();
    let source = include_str!("../../../tests/fixtures/sdk/host/counter.kgr");
    let capture = |id: &str, body: &str| {
        let tree = VirtualSources::new(
            [
                (
                    "Kagari.toml".into(),
                    "[package]\nname='app'\nversion='1.0.0'".into(),
                ),
                ("src/lib.kgr".into(), body.into()),
            ],
            &cancel,
        )
        .unwrap()
        .with_source_id(id)
        .unwrap();
        ProjectInputs::load(&tree, "", &Default::default(), &cancel).unwrap()
    };
    let first = capture("app", source);
    let next = capture("app", &source.replace("+= 1", "+= 2"));
    let input = PackageInput::captured(&first.programs()[""]);
    let app = engine.export_app(input.clone())?;
    engine.load_bytes(&app)?;
    let program = engine.compile_package(input)?;
    let step = program.bind::<(), i32>("step")?;
    let mut actor = program.actor();
    assert_eq!(actor.call(step, ())?, 1);
    let stale = program.source_base(&cancel)?;
    program.reload_inputs(&next.programs()[""])?;
    assert_eq!(actor.call(step, ())?, 3);
    let baseline = program.patch_predecessor();
    let losing = capture("app", &source.replace("+= 1", "+= 7"));
    assert!(matches!(
        program.revise(stale, &cancel, |base| base
            .inputs(&losing.programs()[""], &cancel)),
        Err(Error::UpdateConflict)
    ));
    let stopped = CancellationToken::default();
    stopped.cancel();
    assert!(matches!(
        program.reload_inputs_with_cancel(&first.programs()[""], &stopped),
        Err(Error::Cancelled)
    ));
    let incompatible = capture(
        "app",
        &source
            .replace("step() ->", "step(n: i32) ->")
            .replace("    step()", "    step(0)"),
    );
    assert!(matches!(
        program.reload_inputs(&incompatible.programs()[""]),
        Err(Error::Preparation(_))
    ));
    assert!(matches!(
        program.reload_inputs(&capture("other", source).programs()[""]),
        Err(Error::Configuration(_))
    ));
    assert_eq!(program.patch_predecessor(), baseline);
    assert_eq!(actor.call(step, ())?, 5);
    program.reload_inputs(&first.programs()[""])?;
    assert_eq!(actor.call(step, ())?, 6);
    Ok(())
}
