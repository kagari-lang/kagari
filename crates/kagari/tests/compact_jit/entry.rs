use super::{BEFORE, Omit, URI, compile, function_ref, opcode_pc};
use kagari::{
    JitMode,
    engine::{core_engine, with_jit},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    native::scalar::Rejection,
    patch::{Function, Part, Patch},
    word::{Opcode, Operands, encode},
};
use kagari_runtime::compact::{
    LinkError, Runtime, SharedProgram, Update,
    jit::{EntryRejection, JitPreparationError},
    patch::Error as PatchError,
};
use std::{collections::HashSet, sync::Arc};

#[test]
fn incompatible_entry_policies_never_start_a_worker() {
    let cancel = CancellationToken::default();
    let engine = || core_engine(&cancel).unwrap();
    let product = || compile(URI, BEFORE, &cancel);
    let reject = |result| {
        assert!(matches!(
            result,
            Err(LinkError::Jit(JitPreparationError::RequiresEager))
        ));
    };
    reject(engine().require_jit_entry().link(product(), &cancel));
    for require_first in [false, true] {
        let input = product();
        let backend = Arc::new(Omit(function_ref(&input, "step")));
        let configured = if require_first {
            engine()
                .require_jit_entry()
                .with_jit(JitMode::Tiered, backend.clone())
        } else {
            engine()
                .with_jit(JitMode::Tiered, backend.clone())
                .require_jit_entry()
        };
        // The test and installation own one reference each. A live worker
        // holds its own backend until the engine's queue disconnects.
        assert_eq!(Arc::strong_count(&backend), 2);
        reject(configured.link(input, &cancel));
        assert_eq!(Arc::strong_count(&backend), 2);
    }

    let input = product();
    let backend = Arc::new(Omit(function_ref(&input, "step")));
    let configured = engine().with_jit(JitMode::Tiered, backend.clone());
    assert_eq!(Arc::strong_count(&backend), 2);
    let linked = configured.link(input, &cancel).unwrap();
    assert!(linked.tiered_stats().is_some());
    assert_eq!(Arc::strong_count(&backend), 3);
}

fn replace(
    program: &SharedProgram,
    name: &str,
    over_budget: bool,
    cancel: &CancellationToken,
) -> Result<Update, PatchError> {
    let changed = compile(
        URI,
        include_str!("../fixtures/embedding/jit/required-entry-patch.kgr"),
        cancel,
    );
    opcode_pc(&changed, name, Opcode::FormatBuiltin);
    let mut body = changed
        .function(function_ref(&changed, name))
        .unwrap()
        .clone();
    body.debug = Default::default();
    if over_budget {
        let trap = encode(Opcode::Trap, Operands::None).unwrap();
        body.words.extend(trap.as_words().repeat(131_072));
    }
    let owner = body.identity.module().clone();
    let mut part = Part::new(owner.clone());
    let product = changed.program();
    part.module.constants = product.modules[product.root.index()].constants.clone();
    let patch = Patch {
        modules: vec![part],
        functions: vec![Function::Replace(body)],
        ..Default::default()
    };
    let base = program.patch_base();
    let bytes = patch
        .encode(base.directory().unwrap().predecessor(), cancel)
        .unwrap();
    base.prepare_bytes(&bytes, &HashSet::from([owner]), cancel)
}

#[test]
fn required_eager_entry_survives_reload_and_rejected_replacement() {
    let cancel = CancellationToken::default();
    let engine = with_jit(
        core_engine(&cancel).unwrap().require_jit_entry(),
        JitMode::Eager,
    )
    .unwrap();
    let program = engine.link(compile(URI, BEFORE, &cancel), &cancel).unwrap();
    assert!(program.native_code_bytes() > 0);
    assert!(program.tiered_stats().is_none());
    let program = program.into_shared();
    let step = program.bind::<(i32, i32), i32>("step").unwrap();
    let mut actor = program.runtime(Default::default());
    let check_entry = |actor: &mut Runtime, expected| {
        actor.start_backend_observation();
        assert_eq!(
            actor
                .run_entry_with_cancel(&cancel)
                .unwrap()
                .scalar::<i32>(),
            Some(expected)
        );
        let seen = actor.take_backend_observation().unwrap();
        assert!(seen.jit > 0 && seen.interpreted == 0, "{seen:?}");
    };
    check_entry(&mut actor, 42);
    assert_eq!(actor.call(step, (7, 2)).unwrap(), 9);
    program
        .publish(replace(&program, "main", false, &cancel).unwrap())
        .unwrap();
    check_entry(&mut actor, 7);

    // The entry policy does not require a native replacement for step.
    program
        .publish(replace(&program, "step", true, &cancel).unwrap())
        .unwrap();
    let before = actor.jit_entries();
    assert_eq!(actor.call(step, (7, 2)).unwrap(), 5);
    assert_eq!(actor.jit_entries(), before);
    check_entry(&mut actor, 7);
    let predecessor = program.patch_predecessor().unwrap();
    let Err(error) = replace(&program, "main", true, &cancel) else {
        panic!("an interpreted replacement for the required entry was accepted")
    };
    assert!(
        matches!(
            error,
            PatchError::Link(LinkError::Jit(JitPreparationError::UnsupportedEntry(
                EntryRejection::Projection {
                    reason: Rejection::Budget("operations"),
                    ..
                }
            )))
        ),
        "{error:?}"
    );
    assert_eq!(program.patch_predecessor(), Some(predecessor));
    check_entry(&mut actor, 7);
    assert_eq!(actor.call(step, (7, 2)).unwrap(), 5);
}

#[test]
fn optional_eager_entry_can_fall_back_on_replacement() {
    let cancel = CancellationToken::default();
    let engine = with_jit(core_engine(&cancel).unwrap(), JitMode::Eager).unwrap();
    let program = engine
        .link(compile(URI, BEFORE, &cancel), &cancel)
        .unwrap()
        .into_shared();
    let mut actor = program.runtime(Default::default());
    assert_eq!(
        actor
            .run_entry_with_cancel(&cancel)
            .unwrap()
            .scalar::<i32>(),
        Some(42)
    );
    assert!(actor.jit_entries() > 0);
    program
        .publish(replace(&program, "main", true, &cancel).unwrap())
        .unwrap();
    actor.start_backend_observation();
    assert_eq!(
        actor
            .run_entry_with_cancel(&cancel)
            .unwrap()
            .scalar::<i32>(),
        Some(7)
    );
    let seen = actor.take_backend_observation().unwrap();
    assert!(seen.interpreted > 0 && seen.jit == 0, "{seen:?}");
}
