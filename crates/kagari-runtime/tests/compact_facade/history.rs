//! An external Script collection using only Core and Alloc, without a Rust provider.

use std::slice;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    program::{CompactProgram, ConstantOperand},
    verify::VerifiedCompactProgram,
};
use kagari_exec::{declarations::native::BufferMethod, updates::limits::UpdateError};
use kagari_runtime::{
    compact::{
        ArrayRoot, BindError, CompactProviders, ConversionLimits, DtoRoot, IndexedRoot, LinkError,
        Program, ReflectionAccessError, Runtime, RuntimeLimits, StringRoot, StructBindError,
        StructFieldBindError,
    },
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;
use kagari_types::{language::binding::option, scalar::BuiltinType, ty::Ty};

use crate::compact_fixture::{compile_fixture, compile_fixture_with_demands, stripped_product};

const HISTORY: &str = include_str!("../fixtures/providers/history.kgr");
const SAVE: &str = include_str!("../fixtures/providers/buffer-save.kgr");
const INTERIM: &str = include_str!("../fixtures/providers/buffer-interim.kgr");
const RESTORE: &str = include_str!("../fixtures/providers/buffer-restore.kgr");
const OLD_LITERAL: &str = "Alice from A 🦀";

fn limited_heap() -> RuntimeLimits {
    RuntimeLimits {
        max_heap_bytes: 8 * 1024,
        ..RuntimeLimits::default()
    }
}

#[test]
fn script_history_runs_from_source_and_standalone_bytecode() {
    let cancel = CancellationToken::default();
    let compile =
        |text: &str| compile_fixture(SourceFile::new("history.kgr", text), None, &[], &cancel);
    let draft = compile(HISTORY);
    let engine = CompactProviders::core(&cancel).unwrap().into_engine();
    let source = VerifiedCompactProgram::new(draft.clone(), &cancel).unwrap();
    let from_source = engine.link(source, &cancel).unwrap();
    let decoded = engine
        .link(stripped_product(draft, &cancel), &cancel)
        .unwrap();
    for program in [&from_source, &decoded] {
        let mut actor = program.runtime(RuntimeLimits::default());
        let result = actor.run_entry(&cancel).unwrap().string_root().unwrap();
        assert_eq!(actor.string(&result).unwrap(), "-123456789|250|history 🦀");
    }
    check_access_and_recovery(&decoded, &cancel);

    let shared = decoded.into_shared();
    let capture = shared.bind::<(i32,), ()>("capture").unwrap();
    let apply = shared.bind::<(i32,), i32>("apply").unwrap();
    let mut actor = shared.runtime(limited_heap());
    actor.call_with_cancel(capture, (4,), &cancel).unwrap();
    let next = HISTORY
        .replace("value * 2", "value * 3")
        .replace("adjust(value + offset) + 1", "adjust(value + offset) + 10");
    let update = shared.prepare_update(compile(&next), &cancel).unwrap();
    shared.publish(update).unwrap();
    actor.call_with_cancel(capture, (5,), &cancel).unwrap();
    collect_under_quota(&mut actor, &cancel);
    // Both closures call current adjust, but the older one retains its +1 body
    // and its captured offset across the backing buffer's growth and GC.
    for expected in [34, 22, -1] {
        assert_eq!(
            actor.call_with_cancel(apply, (3,), &cancel).unwrap(),
            expected
        );
    }
}

fn check_access_and_recovery(program: &Program, cancel: &CancellationToken) {
    let text = [Ty::builtin(BuiltinType::String)];
    let stage = program
        .bind_struct::<(i32,)>("stage", "History", &text)
        .unwrap();
    assert!(matches!(
        program.bind_struct::<(i32,)>("stage", "History", &[Ty::builtin(BuiltinType::U8)]),
        Err(StructBindError::Function(BindError::Signature))
    ));
    let len = program
        .bind_method::<(), u64>("History", &text, "len", &[])
        .unwrap();
    let inspect = program.bind::<(), u64>("inspect").unwrap();
    let write = program.bind::<(), u64>("write_during_probe").unwrap();
    let read = program.bind::<(), ()>("read_during_revision").unwrap();
    let collect = program.bind::<(i32,), StringRoot>("collect").unwrap();
    let mut actor = program.runtime(limited_heap());
    let owner = actor.call_struct(&stage, (17,), cancel).unwrap();
    assert!(matches!(
        owner.bind_field::<u64>("count"),
        Err(StructFieldBindError::Missing)
    ));
    let mut sibling = program.runtime(RuntimeLimits::default());
    assert_eq!(
        sibling
            .call_method_with_cancel(&owner, &len, (), cancel)
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::StaleHandle
    );
    assert_eq!(actor.call_with_cancel(inspect, (), cancel).unwrap(), 1);
    assert_eq!(
        actor
            .call_with_cancel(write, (), cancel)
            .unwrap_err()
            .kind(),
        RuntimeErrorKind::HostCallFailure
    );
    assert_eq!(
        actor.call_with_cancel(read, (), cancel).unwrap_err().kind(),
        RuntimeErrorKind::HostCallFailure
    );
    assert_eq!(
        actor
            .call_method_with_cancel(&owner, &len, (), cancel)
            .unwrap(),
        1
    );

    // The callback's 4 KiB array cannot fit beside live ballast. A failed
    // revision must neither replace the entry nor strand the exclusive guard.
    let ballast = actor.root_string(&"b".repeat(6 * 1024), cancel).unwrap();
    let Err(error) = actor.call_with_cancel(collect, (23,), cancel) else {
        panic!("the callback must exceed the live quota");
    };
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    assert_eq!(
        error.location().unwrap().function().declaration.name(),
        Some("step")
    );
    assert_eq!(actor.string(&ballast).unwrap().len(), 6 * 1024);
    drop(ballast);
    let result = actor.call_with_cancel(collect, (23,), cancel).unwrap();
    assert_eq!(actor.string(&result).unwrap(), "stored 17|fresh 🦀 23");
    assert_eq!(
        actor
            .call_method_with_cancel(&owner, &len, (), cancel)
            .unwrap(),
        0
    );
}

#[test]
fn buffer_edges_survive_a_publication_without_current_string_operations() {
    let cancel = CancellationToken::default();
    let file = |text: &str| SourceFile::new("saved-buffer.kgr", text);
    let first = compile_fixture(file(SAVE), None, &[], &cancel);
    let string = Ty::builtin(BuiltinType::String);
    let flag = option(Ty::builtin(BuiltinType::Bool));
    assert!(contains_old_literal(&first));
    assert!(buffer_methods(&first, &flag).any(|op| op == BufferMethod::Write));
    assert!(!buffer_methods(&first, &flag).any(|op| op == BufferMethod::Read));
    let engine = CompactProviders::core(&cancel).unwrap().into_engine();
    let shared = engine
        .link(stripped_product(first, &cancel), &cancel)
        .unwrap()
        .into_shared();
    let mut actor = shared.runtime(limited_heap());
    let step = shared.bind::<(), StringRoot>("step").unwrap();
    let assert_step = |actor: &mut Runtime, expected| {
        let result = actor.call_with_cancel(step, (), &cancel).unwrap();
        assert_eq!(actor.string(&result).unwrap(), expected);
    };
    assert_step(&mut actor, "A: staged");

    let interim = compile_fixture(file(INTERIM), None, &[], &cancel);
    assert!(buffer_methods(&interim, &string).next().is_none());
    assert!(buffer_methods(&interim, &flag).next().is_none());
    let Err(error) = shared.prepare_update(interim, &cancel) else {
        panic!("the static type alone cannot satisfy a retained Buffer<String> call");
    };
    assert!(
        matches!(&error, LinkError::RetainedDemand(UpdateError::MissingNative(instance))
        if instance.declaration.module().path_eq(&["buffer"])
            && instance.arguments == slice::from_ref(&string)),
        "{error:?}"
    );

    let prepare = |text| {
        shared.prepare_update_with::<LinkError>(&cancel, |demands, headers| {
            let draft = compile_fixture_with_demands(
                file(text),
                None,
                &[],
                Some((demands, headers)),
                &cancel,
            );
            assert!(!contains_old_literal(&draft));
            // The old provider witnesses remain installed even in B.
            // C introduces the first reader for the flags saved in A.
            assert!(buffer_methods(&draft, &string).any(|op| op == BufferMethod::Read));
            assert!(buffer_methods(&draft, &flag).any(|op| op == BufferMethod::Write));
            assert_eq!(
                buffer_methods(&draft, &flag).any(|op| op == BufferMethod::Read),
                text == RESTORE
            );
            Ok(stripped_product(draft, &cancel))
        })
    };
    let next = prepare(INTERIM).unwrap();
    let stale = prepare(RESTORE).unwrap();
    shared.publish(next).unwrap();
    assert_eq!(
        shared.publish(stale).unwrap_err().kind(),
        RuntimeErrorKind::StaleHandle
    );
    assert_step(&mut actor, "B: 90");
    collect_under_quota(&mut actor, &cancel);
    shared.publish(prepare(RESTORE).unwrap()).unwrap();
    assert_step(
        &mut actor,
        "C: highest|replacement|Alice from A 🦀|old=replacement|flags=true",
    );
    assert_step(&mut actor, "C: empty");
}

#[test]
fn wide_buffer_snapshots_keep_absence_and_detached_readers_distinct() {
    type Element = DtoRoot<Option<i64>>;
    type Values = DtoRoot<Vec<Option<i64>>>;

    let cancel = CancellationToken::default();
    let source = include_str!("../fixtures/providers/buffer-snapshot.kgr");
    let draft = compile_fixture(
        SourceFile::new("buffer-snapshot.kgr", source),
        None,
        &[],
        &cancel,
    );
    let program = CompactProviders::core(&cancel)
        .unwrap()
        .into_engine()
        .link(stripped_product(draft, &cancel), &cancel)
        .unwrap();
    let snapshot = program
        .bind::<(Values, bool), ArrayRoot<Element>>("snapshot")
        .unwrap();
    let mut actor = program.runtime(limited_heap());
    let limits = ConversionLimits::default();
    let input = vec![Some(i64::MIN), None, Some(0), Some(i64::MAX)];
    let values = actor.encode_dto(input.clone(), limits, &cancel).unwrap();

    // The prefix starts with an initialized None. Releasing precisely
    // that slot must fail before the subsequent mutation of the input.
    let Err(error) = actor.call_with_cancel(snapshot, (&values, true), &cancel) else {
        panic!("the released slot cannot appear in a fixed array");
    };
    assert_eq!(error.kind(), RuntimeErrorKind::ScriptTrap);
    assert_eq!(actor.decode_dto(&values, limits, &cancel).unwrap(), input);
    let array = actor
        .call_with_cancel(snapshot, (&values, false), &cancel)
        .unwrap();
    assert_eq!(
        actor.decode_dto(&values, limits, &cancel).unwrap(),
        [None, input[0], Some(0), Some(0)]
    );
    drop(values);

    // The callback returned a separate array. Capture the last slot
    // before overwriting it through a reflected alias.
    let array = IndexedRoot::from(array);
    assert!(matches!(
        actor.reflect_get_index::<DtoRoot<Option<u64>>>(&array, 0, &cancel),
        Err(ReflectionAccessError::Type)
    ));
    let none = actor
        .reflect_get_index::<Element>(&array, 0, &cancel)
        .unwrap();
    let last = actor
        .reflect_get_index::<Element>(&array, 3, &cancel)
        .unwrap();
    let alias = actor
        .reflect_set_index::<Element>(&array, 3, &none, &cancel)
        .unwrap();
    actor
        .reflect_set_index::<Element>(&alias, 0, &last, &cancel)
        .unwrap();
    for (index, expected) in [input[3], input[0], input[2], None].into_iter().enumerate() {
        let child = actor
            .reflect_get_index::<Element>(&array, index as u64, &cancel)
            .unwrap();
        assert_eq!(actor.decode_dto(&child, limits, &cancel).unwrap(), expected);
    }
    drop(alias);
    drop(array);
    collect_under_quota(&mut actor, &cancel);
    assert_eq!(actor.decode_dto(&last, limits, &cancel).unwrap(), input[3]);
}

fn collect_under_quota(actor: &mut Runtime, cancel: &CancellationToken) {
    let ballast = actor.root_string(&"b".repeat(6 * 1024), cancel).unwrap();
    let pressure = "p".repeat(4 * 1024);
    let Err(error) = actor.root_string(&pressure, cancel) else {
        panic!("both live Strings must not fit in the 8 KiB heap");
    };
    assert_eq!(error.kind(), RuntimeErrorKind::ResourceLimitExceeded);
    drop(ballast);
    let result = actor.root_string(&pressure, cancel).unwrap();
    assert_eq!(actor.string(&result).unwrap(), pressure);
}

fn contains_old_literal(draft: &CompactProgram) -> bool {
    draft.modules.iter().any(|module| {
        module.constants.iter().any(|constant| {
            matches!(&constant.value, ConstantOperand::Str(text) if text.as_str() == OLD_LITERAL)
        })
    })
}

fn buffer_methods<'a>(
    draft: &'a CompactProgram,
    item: &'a Ty,
) -> impl Iterator<Item = BufferMethod> + 'a {
    draft.modules[draft.root.index()]
        .native_imports
        .iter()
        .filter(move |import| import.instance.arguments == slice::from_ref(item))
        .filter_map(|import| BufferMethod::for_id(&import.instance.declaration))
}
