#![cfg(feature = "source")]

use super::stripped_change;
use crate::{Engine, Error, Executable, SharedProgram, error::EmbeddingError};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    artifact::{CompactArtifact, CompactArtifactError},
    patch::{Function, Part, Patch},
    program::{ModuleRef, contract::Row},
    verify::{Rule, VerifyError},
};
use kagari_exec::ids::FunctionRef;
use kagari_runtime::compact::RuntimeLimits;
use rstest::rstest;
use std::collections::HashSet;

const STATIC_CHAR: &str = include_str!("../../../tests/fixtures/embedding/reload/static-char.kgr");
const STATIC_RETYPED: &str =
    include_str!("../../../tests/fixtures/embedding/reload/static-char-retyped.kgr");

// Installed cells have no replacement form. Even an authentic initializer
// paired with a changed declaration cannot shadow an existing cell by addition.
fn reject_cell_change(program: &SharedProgram, source: &str, cancel: &CancellationToken) {
    let bytes = Engine::builder()
        .build()
        .unwrap()
        .export_bytes(source)
        .unwrap();
    let (verified, _) = CompactArtifact::from_bytes(&bytes, cancel)
        .unwrap()
        .into_parts();
    let code = verified.program();
    let owner = &code.modules[code.root.index()];
    let mut part = Part::new(owner.identity.clone());
    let mut cell = owner.statics[0].clone();
    assert_eq!(cell.contract.name, "STATE");
    let initializer = code.functions[cell.initializer.index()].clone();
    cell.initializer = FunctionRef::new(0);
    part.module.statics.push(cell);
    let mut recipe = code
        .reload
        .as_ref()
        .unwrap()
        .recipes
        .iter()
        .find(|r| r.cell == Row::new(code.root, 0))
        .unwrap()
        .clone();
    recipe.cell = Row::new(ModuleRef::new(0), 0);
    let patch = Patch {
        modules: vec![part],
        functions: vec![Function::Add(initializer)],
        recipes: vec![recipe],
        source_manifest: code.source_manifest.clone(),
        ..Patch::default()
    };
    let bytes = patch
        .encode(program.patch_predecessor().unwrap(), cancel)
        .unwrap();
    let owners = HashSet::from([owner.identity.clone()]);
    let error = program
        .prepare_patch(&bytes, &owners, cancel)
        .err()
        .expect("accepted duplicate STATE");
    assert!(
        matches!(&error, Error::Artifact(error) if matches!(**error,
        CompactArtifactError::Verification(VerifyError::InvalidProduct {
            rule: Rule::Update, reason: "new static collision or owner", ..
        }))),
        "{error:?}"
    );
}

#[rstest]
#[case::source(false)]
#[case::decoded_artifact(true)]
fn persistent_static_char_preserves_state_and_rejects_integer_retyping(#[case] decoded: bool) {
    let cancel = CancellationToken::default();
    let new_body = STATIC_CHAR.replace("u32::from(STATE)", "u32::from(STATE) + 1u32");
    let (program, update) = if decoded {
        let (program, update) = stripped_change(STATIC_CHAR, &new_body, &cancel);
        (program, Some(update))
    } else {
        (
            Engine::builder()
                .build()
                .unwrap()
                .compile(STATIC_CHAR)
                .unwrap()
                .into_shared(),
            None,
        )
    };
    let mut actor = program.actor();
    let read = program.bind::<(), u32>("read").unwrap();
    let write = program.bind::<(), ()>("write").unwrap();
    assert_eq!(actor.call_with_cancel(read, (), &cancel).unwrap(), 97);
    actor.call_with_cancel(write, (), &cancel).unwrap();

    let changed_recipe = STATIC_CHAR.replace("'a'", "'z'");
    if decoded {
        reject_cell_change(&program, &changed_recipe, &cancel);
    } else {
        let error = program.reload_source(&changed_recipe).unwrap_err();
        assert!(
            matches!(&error, Error::Preparation(error) if matches!(&**error, EmbeddingError::Compilation { message, .. }
            if message.contains("installed static initializer changed"))),
            "{error:?}"
        );
    }
    assert_eq!(actor.call_with_cancel(read, (), &cancel).unwrap(), 128578);

    if let Some(update) = update {
        program.publish(update).unwrap();
    } else {
        program.reload_source(&new_body).unwrap();
    }
    assert_eq!(actor.call_with_cancel(read, (), &cancel).unwrap(), 128579);

    if decoded {
        reject_cell_change(&program, STATIC_RETYPED, &cancel);
    } else {
        let error = program.reload_source(STATIC_RETYPED).unwrap_err();
        assert!(
            matches!(&error, Error::Preparation(error) if matches!(&**error,
            EmbeddingError::Source { message } if message.contains("STATE"))),
            "{error:?}"
        );
        assert!(error.diagnostics().is_none());
    }
    assert_eq!(actor.call_with_cancel(read, (), &cancel).unwrap(), 128579);
    let mut new_actor = program.actor();
    assert_eq!(new_actor.call_with_cancel(read, (), &cancel).unwrap(), 98);
}

#[rstest]
#[case::default(
    include_str!("../../../tests/fixtures/embedding/reload/generic-default-v1.kgr"),
    include_str!("../../../tests/fixtures/embedding/reload/generic-default-v2.kgr"),
)]
#[case::explicit_override(
    include_str!("../../../tests/fixtures/embedding/reload/generic-override-v1.kgr"),
    include_str!("../../../tests/fixtures/embedding/reload/generic-override-v2.kgr"),
)]
fn retained_generic_default_and_override_closures_use_current_operations_after_reload(
    #[case] source: &str,
    #[case] replacement: &str,
) {
    let cancel = CancellationToken::default();
    let (program, update) = stripped_change(source, replacement, &cancel);
    let mut actor = program.actor();
    let save = program.bind::<(), ()>("save").unwrap();
    let release = program.bind::<(), ()>("release").unwrap();
    let evaluate = program.bind::<(i32, bool), i32>("evaluate").unwrap();
    actor.call_with_cancel(save, (), &cancel).unwrap();
    for mode in 0..4 {
        assert_eq!(
            actor
                .call_with_cancel(evaluate, (mode, false), &cancel)
                .unwrap(),
            1
        );
    }

    program.publish(update).unwrap();
    for fresh in [false, true] {
        // Compare a bound operation, a static default, and both early and
        // late interface boxes created by the specialized callback.
        for mode in 0..4 {
            assert_eq!(
                actor
                    .call_with_cancel(evaluate, (mode, fresh), &cancel)
                    .unwrap(),
                0
            );
        }
        // The callback's own authored body stays selected when it was created.
        assert_eq!(
            actor
                .call_with_cancel(evaluate, (4, fresh), &cancel)
                .unwrap(),
            i32::from(fresh)
        );
    }

    actor.call_with_cancel(release, (), &cancel).unwrap();
    assert_eq!(
        actor
            .call_with_cancel(evaluate, (4, false), &cancel)
            .unwrap(),
        -1
    );
    actor.call_with_cancel(save, (), &cancel).unwrap();
    assert_eq!(
        actor
            .call_with_cancel(evaluate, (4, false), &cancel)
            .unwrap(),
        1
    );
}

#[test]
fn retained_callable_adapter_roots_the_receiver_and_calls_the_current_method() {
    const BEFORE: &str =
        include_str!("../../../tests/fixtures/embedding/reload/retained-adapter.kgr");
    let mut after = BEFORE.to_owned();
    for (old, new) in [
        ("self.value += args[0];", "self.value += args[0] * 10;"),
        ("Counter { value: 0 }", "Counter { value: 100 }"),
    ] {
        assert_eq!(after.matches(old).count(), 1, "{old}");
        after = after.replace(old, new);
    }
    let cancel = CancellationToken::default();
    let (program, update) = stripped_change(BEFORE, &after, &cancel);
    let mut actor = program.actor_with_limits(RuntimeLimits {
        max_heap_bytes: 4096,
        ..Default::default()
    });
    let save = program.bind::<(), ()>("save").unwrap();
    let invoke = program.bind::<(i32,), i32>("invoke").unwrap();
    let pressure = program.bind::<(), ()>("pressure").unwrap();
    let release = program.bind::<(), ()>("release").unwrap();
    actor.call_with_cancel(save, (), &cancel).unwrap();
    assert_eq!(actor.call_with_cancel(invoke, (2,), &cancel).unwrap(), 2);
    program.publish(update).unwrap();

    // Multiple heaps' worth of transient objects. Only the saved adapter
    // retains the original, mutated Counter across publication and collection.
    actor.call_with_cancel(pressure, (), &cancel).unwrap();
    assert_eq!(actor.call_with_cancel(invoke, (2,), &cancel).unwrap(), 22);
    actor.call_with_cancel(release, (), &cancel).unwrap();
    actor.call_with_cancel(pressure, (), &cancel).unwrap();
    assert_eq!(actor.call_with_cancel(invoke, (2,), &cancel).unwrap(), -1);
    actor.call_with_cancel(save, (), &cancel).unwrap();
    assert_eq!(actor.call_with_cancel(invoke, (2,), &cancel).unwrap(), 120);
}

#[test]
fn retained_generic_try_calls_use_current_carrier_operations() {
    const BEFORE: &str =
        include_str!("../../../tests/fixtures/embedding/reload/try-carrier-v1.kgr");
    const AFTER: &str = include_str!("../../../tests/fixtures/embedding/reload/try-carrier-v2.kgr");
    let cancel = CancellationToken::default();
    let (program, update) = stripped_change(BEFORE, AFTER, &cancel);
    let mut actor = program.actor();
    let save = program.bind::<(), ()>("save").unwrap();
    let release = program.bind::<(), ()>("release").unwrap();
    let evaluate = program.bind::<(bool, bool), i32>("evaluate").unwrap();
    actor.call_with_cancel(save, (), &cancel).unwrap();
    for (stopped, result) in [(false, 42), (true, 0)] {
        assert_eq!(
            actor
                .call_with_cancel(evaluate, (stopped, false), &cancel)
                .unwrap(),
            result
        );
    }

    program.publish(update).unwrap();
    for fresh in [false, true] {
        for (stopped, result) in [(false, 43), (true, 0)] {
            assert_eq!(
                actor
                    .call_with_cancel(evaluate, (stopped, fresh), &cancel)
                    .unwrap(),
                result
            );
        }
    }
    actor.call_with_cancel(release, (), &cancel).unwrap();
    for stopped in [false, true] {
        assert_eq!(
            actor
                .call_with_cancel(evaluate, (stopped, false), &cancel)
                .unwrap(),
            -1
        );
    }
}

#[test]
fn retained_factory_and_probe_select_current_operations() {
    const BEFORE: &str = include_str!(
        "../../../tests/fixtures/embedding/reload/collection-bound_construction-v1.kgr"
    );
    const AFTER: &str = include_str!(
        "../../../tests/fixtures/embedding/reload/collection-bound_construction-v2.kgr"
    );

    let cancel = CancellationToken::default();
    let (program, update) = stripped_change(BEFORE, AFTER, &cancel);
    let mut actor = program.actor();
    let save = program.bind::<(), ()>("save").unwrap();
    let release = program.bind::<(), ()>("release").unwrap();
    let evaluate = program.bind::<(bool,), i32>("evaluate").unwrap();
    actor.call_with_cancel(save, (), &cancel).unwrap();
    assert_eq!(
        actor.call_with_cancel(evaluate, (false,), &cancel).unwrap(),
        1
    );

    program.publish(update).unwrap();
    for fresh in [false, true] {
        assert_eq!(
            actor.call_with_cancel(evaluate, (fresh,), &cancel).unwrap(),
            0
        );
    }
    actor.call_with_cancel(release, (), &cancel).unwrap();
    assert_eq!(
        actor.call_with_cancel(evaluate, (false,), &cancel).unwrap(),
        -1
    );
}

#[test]
fn removing_the_last_caller_does_not_unfreeze_generic_bounds() {
    const SOURCE: &str =
        include_str!("../../../tests/fixtures/embedding/reload/retained-bound.kgr");
    // Install the implementation up front so it cannot mask a bound change.
    let source = SOURCE.replace(
        "trait Eligible {}",
        "trait Eligible {} impl Eligible for i32 {}",
    );
    let program = Engine::builder()
        .build()
        .unwrap()
        .compile(&source)
        .unwrap()
        .into_shared();
    let score = program.bind::<(), i32>("score").unwrap();
    let mut actor = program.actor();
    assert_eq!(actor.call(score, ()).unwrap(), 42);
    // Removing all three uses cannot change the installed source contract.
    let without_caller = source
        .replace("    val unused = |x: View<i32>| x.get();\n", "")
        .replace("Wrap { value: process(1) }.value", "7");
    program.reload_source(&without_caller).unwrap();
    for (declaration, name) in [
        ("View<T>", "View"),
        ("Wrap<T>", "Wrap"),
        ("process<T>", "process"),
    ] {
        let next = without_caller.replace(declaration, &format!("{name}<T: Eligible>"));
        let error = program.reload_source(&next).unwrap_err();
        assert!(
            matches!(&error, Error::Preparation(error) if matches!(&**error,
            EmbeddingError::Source { message } if message.contains(name))),
            "{error:?}"
        );
    }
    assert_eq!(actor.call(score, ()).unwrap(), 7);
}
