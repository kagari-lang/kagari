use super::ADD;
use kagari::{Engine, Error, JitMode, advanced::LinkError};
use kagari_runtime::compact::jit::{EntryRejection, JitPreparationError};
use std::{
    thread,
    time::{Duration, Instant},
};

#[test]
fn sdk_jit_checks_the_final_entry_policy() -> kagari::Result<()> {
    for builder in [
        Engine::builder().require_jit_entry(),
        Engine::builder()
            .with_jit(JitMode::Tiered)
            .require_jit_entry(),
        Engine::builder()
            .require_jit_entry()
            .with_jit(JitMode::Tiered),
    ] {
        assert!(
            matches!(builder.build(), Err(Error::Configuration(message)) if message.contains("JitMode::Eager"))
        );
    }
    for builder in [
        Engine::builder()
            .with_jit(JitMode::Eager)
            .require_jit_entry(),
        Engine::builder()
            .require_jit_entry()
            .with_jit(JitMode::Eager),
    ] {
        let engine = builder.build()?;
        // ADD exports a callable but has no normal artifact entry.
        let Err(Error::Link(error)) = engine.compile(ADD) else {
            panic!("expected link failure for a missing entry");
        };
        assert!(matches!(
            *error,
            LinkError::Jit(JitPreparationError::UnsupportedEntry(
                EntryRejection::Missing
            ))
        ));
    }
    Ok(())
}

#[test]
fn sdk_jit_enters_native_code() -> kagari::Result<()> {
    let program = Engine::builder()
        .with_jit(JitMode::Eager)
        .build()?
        .compile(ADD)?;
    let mut actor = program.actor();
    assert_eq!(
        actor.call(program.bind::<(i32, i32), i32>("add")?, (1, 2))?,
        3
    );
    assert!(actor.jit_entries() > 0);
    let program = Engine::builder()
        .with_jit(JitMode::Tiered)
        .build()?
        .compile(ADD)?;
    let mut actor = program.actor();
    let add = program.bind::<(i32, i32), i32>("add")?;
    assert_eq!(actor.call(add, (1, 2))?, 3);
    assert_eq!(actor.jit_entries(), 0);
    let start = Instant::now();
    while actor.jit_entries() == 0 {
        assert_eq!(actor.call(add, (2, 3))?, 5);
        assert!(start.elapsed() < Duration::from_secs(20));
        thread::yield_now();
    }
    Ok(())
}
