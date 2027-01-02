use super::common::{cold_compact_artifact, compile_compact};
use crate::{authored_standard, portable};
use kagari_analyzer::AnalyzerQueries;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::verify::VerifiedCompactProgram;
use kagari_compiler::{
    bytecode::compact_emit::{emit, emit_patch},
    source::{
        admission::CheckedCompilation,
        lower::instances::MirLoweringOptions,
        program::{lower_changes, lower_program},
    },
};
use kagari_runtime::compact::{Program, RuntimeLimits, Scalar, SharedProgram, Update};
use kagari_sema::db::SemanticDb;
use std::fmt::Debug;

mod array_constructors;
mod async_cursor;
mod debug;
mod hash_tables;
mod host_containment;
mod library_mapping;
mod list_failures;
mod random;

fn verified_compact(name: &str, text: &str, cancel: &CancellationToken) -> VerifiedCompactProgram {
    let (source, root) = authored_standard::capture(name, text, false);
    cold_compact_artifact(compile_compact(source, root, true, cancel), cancel)
}

fn linked_compact(name: &str, text: &str, cancel: &CancellationToken) -> Program {
    let verified = verified_compact(name, text, cancel);
    let engine = portable::installation(Default::default(), cancel)
        .unwrap()
        .into_engine();
    engine.link(verified, cancel).unwrap()
}

// Install a stripped artifact and pass only the edited application's
// patch across the independent binary boundary. Both tests retain old
// objects before publishing the draft.
fn edited_compact(
    name: &str,
    before: &str,
    after: &str,
    cancel: &CancellationToken,
) -> (SharedProgram, Update) {
    let mut db = SemanticDb::default();
    let (source, root) = authored_standard::capture(name, before, false);
    let snapshot = db.snapshot(source, cancel).unwrap();
    let checked = snapshot.check_program(root, cancel).unwrap();
    let providers: Vec<_> = portable::evidence(cancel)
        .unwrap()
        .iter()
        .filter(|record| checked.dependencies(&record.identity).is_some())
        .map(|record| (&record.identity, record))
        .collect();
    let input =
        CheckedCompilation::from_program_with_provider_evidence(&checked, &providers, cancel)
            .unwrap();
    let baseline = input.baseline(cancel).unwrap();
    let owners = [input.root().clone()].into();
    let options = MirLoweringOptions::default();
    let mir = lower_program(&input, &options).unwrap();
    let verified = VerifiedCompactProgram::new(emit(&mir, cancel).unwrap(), cancel).unwrap();
    let shared = portable::installation(Default::default(), cancel)
        .unwrap()
        .into_engine()
        .link(cold_compact_artifact(verified, cancel), cancel)
        .unwrap()
        .into_shared();
    let (source, root) = authored_standard::capture(name, after, false);
    let snapshot = db.snapshot(source, cancel).unwrap();
    let (next, changes) = snapshot.check_update(root, &checked, cancel).unwrap();
    let compilation = CheckedCompilation::for_changes(&next, &baseline, &changes, cancel).unwrap();
    let base = shared.patch_base();
    let directory = base.directory().unwrap();
    let mir = lower_changes(&compilation, &options, directory, &changes).unwrap();
    let patch = emit_patch(&mir, directory, options.optimization.level, cancel)
        .unwrap()
        .patch;
    let bytes = patch.encode(directory.predecessor(), cancel).unwrap();
    let draft = base.prepare_bytes(&bytes, &owners, cancel).unwrap();
    (shared, draft)
}

fn run_compact<T: Scalar + Copy + PartialEq + Debug>(name: &str, text: &str, expected: T) {
    let cancel = CancellationToken::default();
    let program = linked_compact(name, text, &cancel);
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 8192,
        ..Default::default()
    });
    // A leaked capture cycle or cursor would exhaust the actor's small heap.
    for _ in 0..256 {
        assert_eq!(
            actor.run_entry_with_cancel(&cancel).unwrap().scalar::<T>(),
            Some(expected)
        );
    }
}

#[test]
fn list_equality_calls_selected_script_comparator_and_stops_at_first_difference() {
    let source = concat!(
        include_str!("../../../tests/fixtures/collections/selected-list-equality.kgr"),
        include_str!("../../../tests/fixtures/native/authored-list-witness.kgr"),
    );
    let cancel = CancellationToken::default();
    let (source, root) = authored_standard::capture("selected-list-equality.kgr", source, false);
    let verified = cold_compact_artifact(compile_compact(source, root, true, &cancel), &cancel);
    let engine = portable::installation(Default::default(), &cancel)
        .unwrap()
        .into_engine();
    let program = engine.link(verified, &cancel).unwrap();
    let value = program
        .runtime(Default::default())
        .run_entry_with_cancel(&cancel)
        .unwrap();
    assert_eq!(value.scalar::<i32>(), Some(21));
}

#[test]
fn vec_nc02_stable_equal_keys_keep_input_order() {
    run_compact(
        "selected-stable-order.kgr",
        include_str!("../../../tests/fixtures/collections/selected-stable-order.kgr"),
        true,
    );
}

#[test]
fn list_sort_updates_vec_and_custom_aliases() {
    run_compact(
        "sort-aliases.kgr",
        concat!(
            include_str!("../../../tests/fixtures/collections/sort-aliases.kgr"),
            include_str!("../../../tests/fixtures/native/authored-list-witness.kgr"),
        ),
        true,
    );
}

#[test]
fn vec_nc02_sort_uses_unsigned_and_string_order() {
    run_compact(
        "sort-scalars.kgr",
        include_str!("../../../tests/fixtures/collections/sort-scalars.kgr"),
        true,
    );
}

#[test]
fn scalar_ord_overrides_are_rejected_before_native_selection() {
    let (input, file) = authored_standard::capture(
        "invalid.kgr",
        include_str!("../../../tests/fixtures/collections/invalid-scalar-ord.kgr"),
        false,
    );
    let snapshot = SemanticDb::default()
        .snapshot(input, &Default::default())
        .unwrap();
    let error = snapshot
        .check_program(file, &Default::default())
        .unwrap_err();
    assert!(format!("{error:?}").contains("InvalidTraitImpl"));
}

#[test]
fn adapter_navigation_resolves_authored_docs_and_signatures() {
    let text = include_str!("../../../tests/fixtures/collections/mapped-navigation.kgr");
    let (input, file) = authored_standard::capture("tooling.kgr", text, false);
    let snapshot = SemanticDb::default()
        .snapshot(input, &Default::default())
        .unwrap();
    let offset = text.find("filter(|value|").unwrap();
    let target = snapshot
        .queries()
        .definition_at(file, offset, &Default::default())
        .unwrap()
        .unwrap();
    let source = snapshot
        .source(target.source_location().unwrap().file)
        .unwrap();
    assert_eq!(source.name(), "kagari-core:///core/iter.kgr");
    assert_eq!(
        &source.text()[target.source_location().unwrap().range.start
            ..target.source_location().unwrap().range.end],
        "filter"
    );
    let documentation = snapshot
        .queries()
        .documentation_at(file, offset, &Default::default())
        .unwrap()
        .unwrap();
    assert!(!documentation.documentation.is_empty());
    assert!(
        documentation
            .written_signature
            .contains("FilterIterator<Self>")
    );
    let owner = snapshot
        .module(target.source_location().unwrap().file)
        .unwrap();
    for name in ["filter", "FilterIterator"] {
        assert!(owner.declarations().iter().any(|item| item.name == name));
    }
}
