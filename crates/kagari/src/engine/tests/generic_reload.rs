#![cfg(feature = "source")]

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{artifact::CompactArtifact, verify::VerifiedCompactProgram};
use kagari_exec::updates::limits::UpdateError;
use kagari_runtime::compact::{LinkError, RuntimeLimits, SharedProgram, Update};
use kagari_source::source::SourceFile;
use rstest::rstest;

use crate::engine::{
    core_engine,
    source::{ArtifactOptions, CheckedModule, SourceSession, SourceUpdateError, export, prepare},
};

const URI: &str = "memory:///generic-reload.kgr";
const STATIC_CHAR: &str = include_str!("../../../tests/fixtures/embedding/reload/static-char.kgr");
const STATIC_RETYPED: &str =
    include_str!("../../../tests/fixtures/embedding/reload/static-char-retyped.kgr");

#[derive(Clone, Copy)]
enum Preparation {
    CapturedSource,
    StrippedArtifact,
}

impl Preparation {
    fn product(
        self,
        checked: &CheckedModule,
        cancel: &CancellationToken,
    ) -> VerifiedCompactProgram {
        // Source and stripped replacements must agree on optimization. A
        // different instruction stream for an installed Core body is immutable.
        let options = ArtifactOptions::default();
        match self {
            Self::CapturedSource => prepare(checked, &options.lowering).unwrap(),
            Self::StrippedArtifact => {
                let bytes = export(checked, options).unwrap().to_bytes(cancel).unwrap();
                let (product, source) = CompactArtifact::from_bytes(&bytes, cancel)
                    .unwrap()
                    .into_parts();
                assert!(source.is_none());
                product
            }
        }
    }

    fn stage(
        self,
        program: &SharedProgram,
        session: &SourceSession,
        base: &CheckedModule,
        replacement: &str,
        cancel: &CancellationToken,
    ) -> Result<Update, SourceUpdateError> {
        let candidate = session
            .check_file_replacement(base, URI.into(), replacement.into(), cancel)
            .unwrap();
        match self {
            Self::CapturedSource => {
                session.prepare_update(program, &candidate, &ArtifactOptions::default().lowering)
            }
            Self::StrippedArtifact => {
                program.prepare_update_with(cancel, |_| Ok(self.product(&candidate, cancel)))
            }
        }
    }
}

fn setup(
    source: &str,
    preparation: Preparation,
    cancel: &CancellationToken,
) -> (SourceSession, CheckedModule, SharedProgram) {
    let session = SourceSession::core(None, cancel).unwrap();
    let checked = session
        .compile_source(SourceFile::new(URI, source))
        .unwrap();
    let program = core_engine(cancel)
        .unwrap()
        .link(preparation.product(&checked, cancel), cancel)
        .unwrap()
        .into_shared();
    (session, checked, program)
}

#[rstest]
#[case::source(Preparation::CapturedSource)]
#[case::decoded_artifact(Preparation::StrippedArtifact)]
fn persistent_static_char_preserves_state_and_rejects_integer_retyping(
    #[case] preparation: Preparation,
) {
    let cancel = CancellationToken::default();
    let (session, checked, program) = setup(STATIC_CHAR, preparation, &cancel);
    let mut actor = program.runtime(Default::default());
    let read = program.bind::<(), u32>("read").unwrap();
    let write = program.bind::<(), ()>("write").unwrap();
    assert_eq!(actor.call_with_cancel(read, (), &cancel).unwrap(), 97);
    actor.call_with_cancel(write, (), &cancel).unwrap();

    let changed_recipe = STATIC_CHAR.replace("'a'", "'z'");
    assert!(matches!(
        preparation.stage(&program, &session, &checked, &changed_recipe, &cancel),
        Err(SourceUpdateError::Link(LinkError::InitializerEvidence(
            UpdateError::InitializerChange { declaration },
        ))) if declaration.name() == Some("STATE")
    ));
    assert_eq!(actor.call_with_cancel(read, (), &cancel).unwrap(), 128578);

    let new_body = STATIC_CHAR.replace("u32::from(STATE)", "u32::from(STATE) + 1u32");
    let update = preparation
        .stage(&program, &session, &checked, &new_body, &cancel)
        .unwrap();
    program.publish(update).unwrap();
    assert_eq!(actor.call_with_cancel(read, (), &cancel).unwrap(), 128579);

    let Err(error) = preparation.stage(&program, &session, &checked, STATIC_RETYPED, &cancel)
    else {
        panic!("retyped static was accepted");
    };
    assert!(
        matches!(&error, SourceUpdateError::Link(LinkError::IncompatibleStatic(declaration))
            if declaration.name() == Some("STATE")),
        "{error:?}"
    );
    assert!(error.diagnostics().is_none());
    assert_eq!(actor.call_with_cancel(read, (), &cancel).unwrap(), 128579);
    let mut new_actor = program.runtime(Default::default());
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
    let (session, checked, program) = setup(source, Preparation::StrippedArtifact, &cancel);
    let mut actor = program.runtime(Default::default());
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

    let update = Preparation::CapturedSource
        .stage(&program, &session, &checked, replacement, &cancel)
        .unwrap();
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
    let (session, checked, program) = setup(BEFORE, Preparation::StrippedArtifact, &cancel);
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 4096,
        ..Default::default()
    });
    let save = program.bind::<(), ()>("save").unwrap();
    let invoke = program.bind::<(i32,), i32>("invoke").unwrap();
    let pressure = program.bind::<(), ()>("pressure").unwrap();
    let release = program.bind::<(), ()>("release").unwrap();
    actor.call_with_cancel(save, (), &cancel).unwrap();
    assert_eq!(actor.call_with_cancel(invoke, (2,), &cancel).unwrap(), 2);
    let update = Preparation::CapturedSource
        .stage(&program, &session, &checked, &after, &cancel)
        .unwrap();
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
    let (session, checked, program) = setup(BEFORE, Preparation::StrippedArtifact, &cancel);
    let mut actor = program.runtime(Default::default());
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

    let update = Preparation::CapturedSource
        .stage(&program, &session, &checked, AFTER, &cancel)
        .unwrap();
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
    let (session, checked, program) = setup(BEFORE, Preparation::StrippedArtifact, &cancel);
    let mut actor = program.runtime(Default::default());
    let save = program.bind::<(), ()>("save").unwrap();
    let release = program.bind::<(), ()>("release").unwrap();
    let evaluate = program.bind::<(bool,), i32>("evaluate").unwrap();
    actor.call_with_cancel(save, (), &cancel).unwrap();
    assert_eq!(
        actor.call_with_cancel(evaluate, (false,), &cancel).unwrap(),
        1
    );

    let update = Preparation::StrippedArtifact
        .stage(&program, &session, &checked, AFTER, &cancel)
        .unwrap();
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
fn a_retained_application_must_satisfy_the_replacement_source() {
    const SOURCE: &str =
        include_str!("../../../tests/fixtures/embedding/reload/retained-bound.kgr");
    let cancel = CancellationToken::default();
    let prepare = Preparation::CapturedSource;
    let (session, checked, program) = setup(SOURCE, prepare, &cancel);
    let score = program.bind::<(), i32>("score").unwrap();
    let mut actor = program.runtime(Default::default());
    assert_eq!(actor.call(score, ()).unwrap(), 42);
    // None of the three applications occurs in the new caller. Only
    // installation history requires checking their tightened bounds.
    let without_caller = SOURCE
        .replace("    val unused = |x: View<i32>| x.get();\n", "")
        .replace("Wrap { value: process(1) }.value", "7");
    let view = without_caller.replace("View<T>", "View<T: Eligible>");
    assert!(matches!(
        prepare.stage(&program, &session, &checked, &view, &cancel),
        Err(SourceUpdateError::Source(_))
    ));
    let layout = without_caller.replace("Wrap<T>", "Wrap<T: Eligible>");
    let rejection = prepare
        .stage(&program, &session, &checked, &layout, &cancel)
        .err();
    assert!(
        matches!(rejection, Some(SourceUpdateError::Source(_))),
        "{rejection:?}"
    );
    let next = without_caller.replace("process<T>", "process<T: Eligible>");
    assert!(matches!(
        prepare.stage(&program, &session, &checked, &next, &cancel),
        Err(SourceUpdateError::Source(_))
    ));
    assert_eq!(actor.call(score, ()).unwrap(), 42);
    let valid = next
        .replace("View<T>", "View<T: Eligible>")
        .replace("Wrap<T>", "Wrap<T: Eligible>")
        .replace(
            "trait Eligible {}",
            "trait Eligible {} impl Eligible for i32 {}",
        );
    program
        .publish(
            prepare
                .stage(&program, &session, &checked, &valid, &cancel)
                .unwrap(),
        )
        .unwrap();
    assert_eq!(actor.call(score, ()).unwrap(), 7);
}
