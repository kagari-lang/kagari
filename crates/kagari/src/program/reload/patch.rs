//! One SDK and Runtime predecessor for either kind of input.

use super::{Baseline, PreparedUpdate, SharedProgram};
#[cfg(all(feature = "jit", not(target_family = "wasm")))]
use crate::RuntimeLimits;
use crate::{ArtifactInput, Engine, Error, Executable, Program, Result, Runtime};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    patch::{Function, Part, Patch},
    program::{
        Origin,
        sections::{Diagnostics, Document},
    },
};
use kagari_exec::source::text_fingerprint;
use kagari_runtime::compact::{Update, patch::PatchBase};
use std::collections::HashSet;
use std::sync::Arc;

impl SharedProgram {
    pub(super) fn stage_patch(
        &self,
        cancel: &CancellationToken,
        build: impl FnOnce(&Baseline, PatchBase) -> Result<(Update, Baseline)>,
    ) -> Result<PreparedUpdate> {
        cancel.check()?;
        let (base, runtime) = {
            let current = self.current();
            (Arc::clone(&current), self.inner.patch_base())
        };
        let (update, next) = build(&base, runtime)?;
        Ok(PreparedUpdate {
            base,
            next: Arc::new(next),
            update,
        })
    }
}

#[test]
fn an_old_task_reaches_the_new_instance_after_its_last_caller_disappears() -> Result<()> {
    let before = include_str!("../../../tests/fixtures/compact-source-reload-before.kgr");
    let after = include_str!("../../../tests/fixtures/compact-source-reload-after.kgr");
    let cancel = CancellationToken::default();
    let engine = Engine::builder().build()?;
    let program = engine.compile_incremental(before, &cancel)?.into_shared();
    let work = program.bind_async::<(), i32>("work")?;
    let mut actor = program.actor();
    let old = actor.submit(work, ())?;
    program.reload_source(after)?;
    let current = actor.submit(work, ())?;
    actor.drive_ready()?;
    assert_eq!(old.outcome().unwrap().result().unwrap(), 42);
    assert_eq!(current.outcome().unwrap().result().unwrap(), 100);
    Ok(())
}

#[test]
fn static_grants_follow_one_owner_and_cells_survive_rejection() -> Result<()> {
    let before = include_str!("../../../tests/fixtures/local-static-before.kgr");
    let added = include_str!("../../../tests/fixtures/local-static-added.kgr");
    let updated = include_str!("../../../tests/fixtures/local-static-updated.kgr");
    let engine = Engine::builder().build()?;
    let program = engine
        .compile_incremental(before, &CancellationToken::default())?
        .into_shared();
    let run = program.bind::<(bool,), i32>("run")?;
    let mut actor = program.actor();
    assert_eq!(actor.call(run, (false,))?, 0);
    program.reload_source(added)?;
    assert_eq!(actor.call(run, (false,))?, 1);
    program.reload_source(updated)?;
    assert_eq!(actor.call(run, (true,))?, 3);
    assert_eq!(program.actor().call(run, (true,))?, 2);
    assert!(matches!(
        program.reload_source(before),
        Err(Error::Preparation(_))
    ));
    assert_eq!(actor.call(run, (false,))?, 5);
    let nested = include_str!("../../../tests/fixtures/local-static-nested.kgr");
    program.reload_source(nested)?;
    assert_eq!(actor.call(run, (false,))?, 12);
    assert_eq!(actor.call(run, (true,))?, 13);
    Ok(())
}

#[test]
fn only_a_committed_binary_discards_replay_even_with_matching_source() -> Result<()> {
    let cancel = CancellationToken::default();
    let engine = Engine::builder().build()?;
    let initial = "pub fn value() -> i32 { 1 }";
    let text = "pub fn value() -> i32 { 42 }";
    let program = engine.compile_incremental(initial, &cancel)?.into_shared();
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
    let stage = |target: &SharedProgram, bytes: &[u8]| {
        target.stage_patch(&cancel, |_, runtime| {
            Ok((
                runtime.prepare_bytes(bytes, &owners, &cancel)?,
                Baseline::default(),
            ))
        })
    };
    let encode = || -> Result<Vec<u8>> {
        let runtime = program.inner.patch_base();
        Ok(patch
            .encode(runtime.directory()?.predecessor(), &cancel)
            .unwrap())
    };
    let bytes = encode()?;
    let stale = stage(&program, &bytes)?;
    let stripped = engine.export_bytes(initial)?;
    let base = ArtifactInput::bytes(&stripped).verify(&cancel)?;
    let independent = Program {
        inner: engine.0.engine.link_incremental(base, &cancel)?,
        limits: engine.0.limits,
        replay: None,
    }
    .into_shared();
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
    program.publish(stage(&program, &encode()?)?)?;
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
    for (engine, jit) in [
        (Engine::builder().build()?, false),
        #[cfg(all(feature = "jit", not(target_family = "wasm")))]
        (Engine::builder().with_jit().build()?, true),
    ] {
        let program = engine
            .compile_incremental(before, &CancellationToken::default())?
            .into_shared();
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
    }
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
        .with_jit()
        .with_runtime_limits(RuntimeLimits {
            max_heap_bytes: 8192,
            ..RuntimeLimits::default()
        })
        .build()?;
    let program = engine
        .compile_incremental(before, &CancellationToken::default())?
        .into_shared();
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
