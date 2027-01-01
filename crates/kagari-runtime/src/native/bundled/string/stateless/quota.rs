use kagari_base::cancellation::CancellationToken;
use kagari_source::source::SourceFile;

use crate::{
    api::{
        compact_fixture::{compile_fixture, stripped_product},
        program::Program,
        value::{StringRoot, ValueRoot},
    },
    heap::GcError,
    native::{
        binding::NativeNominalSchema,
        bundled::{CompactProviders, string::tests::TextObject},
    },
    vm::{Fault, RuntimeLimits},
};

#[test]
fn expanding_case_admits_one_flat_result_and_recovers_after_rejection() {
    let cancel = CancellationToken::default();
    let program = program(&cancel);
    let upper = program
        .bind::<(StringRoot,), StringRoot>("uppercase")
        .unwrap();
    let text = "ΐ".repeat(2048);
    let expected = "Ι\u{308}\u{301}".repeat(2048);
    let peak = string_bytes(text.len()) + string_bytes(expected.len());
    let mut short = program.runtime(limits(peak - 1));
    let source = short.root_string_with_cancel(&text, &cancel).unwrap();
    let Err(error) = short.call_with_cancel(upper, (&source,), &cancel) else {
        panic!("one byte short of the flat output layout")
    };
    assert_limit(error.fault);
    assert_eq!(short.borrow(&source).unwrap(), text);

    let mut exact = program.runtime(limits(peak));
    let source = exact.root_string_with_cancel(&text, &cancel).unwrap();
    let first = exact.call_with_cancel(upper, (&source,), &cancel).unwrap();
    let Err(error) = exact.call_with_cancel(upper, (&source,), &cancel) else {
        panic!("a second output cannot coexist with the rooted first result")
    };
    assert_limit(error.fault);
    assert_eq!(exact.borrow(&first).unwrap(), expected);
    drop(first);
    let retried = exact.call_with_cancel(upper, (&source,), &cancel).unwrap();
    assert_eq!(exact.borrow(&retried).unwrap(), expected);
}

#[test]
fn failed_some_wrapper_releases_the_completed_slice_for_retry() {
    let cancel = CancellationToken::default();
    let program = program(&cancel);
    let prefix = program
        .bind::<(StringRoot, u64), StringRoot>("checked_prefix")
        .unwrap();
    let field = "🙂".repeat(1024);
    let text = format!("{field}tail");
    let blocker = "x".repeat(64);
    // The flat slice fits exactly. Only the subsequent Some allocation fails.
    let peak = string_bytes(text.len()) + string_bytes(blocker.len()) + string_bytes(field.len());
    let mut actor = program.runtime(limits(peak));
    let source = actor.root_string_with_cancel(&text, &cancel).unwrap();
    let blocker = actor.root_string_with_cancel(&blocker, &cancel).unwrap();
    let args = (&source, field.len() as u64);
    let Err(error) = actor.call_with_cancel(prefix, args, &cancel) else {
        panic!("the Some wrapper must coexist with its String payload")
    };
    assert_limit(error.fault);
    drop(blocker);
    let retried = actor.call_with_cancel(prefix, args, &cancel).unwrap();
    assert_eq!(actor.borrow(&retried).unwrap(), field);
    assert_eq!(actor.borrow(&source).unwrap(), text);
}

#[test]
fn long_literal_search_needs_no_table_and_split_charges_the_field() {
    let cancel = CancellationToken::default();
    let program = program(&cancel);
    let reverse = program
        .bind::<(StringRoot, StringRoot), u64>("reverse")
        .unwrap();
    let split_once = program
        .bind::<(StringRoot, StringRoot), StringRoot>("split_once")
        .unwrap();
    let split = program
        .bind::<(StringRoot, StringRoot), StringRoot>("split_first")
        .unwrap();
    let pattern = "é".repeat(2049);
    let field = "🙂".repeat(1024);
    let text = format!("{field}{pattern}é!");
    let baseline = string_bytes(text.len()) + string_bytes(pattern.len());
    for admits in [false, true] {
        // Leave room for the cursor and small aggregate results, not an input-sized table.
        let budget = baseline + 1024 + if admits { string_bytes(field.len()) } else { 0 };
        let mut actor = program.runtime(limits(budget));
        let text = actor.root_string_with_cancel(&text, &cancel).unwrap();
        let pattern = actor.root_string_with_cancel(&pattern, &cancel).unwrap();
        for call in [split_once, split] {
            let first = actor.call_with_cancel(call, (&text, &pattern), &cancel);
            if admits {
                assert_eq!(actor.borrow(&first.unwrap()).unwrap(), field);
            } else {
                let Err(error) = first else {
                    panic!("the split field cannot fit")
                };
                assert_limit(error.fault);
            }
            // Overlapping matches remain searchable after a failed materialization.
            assert_eq!(
                actor
                    .call_with_cancel(reverse, (&text, &pattern), &cancel)
                    .unwrap(),
                (field.len() + 'é'.len_utf8()) as u64
            );
        }
    }
}

#[test]
fn replacen_charges_packed_output_and_snapshot_then_releases_temporary_storage() {
    let cancel = CancellationToken::default();
    let program = program(&cancel);
    let replace = program
        .bind::<(StringRoot, StringRoot, StringRoot), StringRoot>("replace_first")
        .unwrap();
    let pattern = "é".repeat(2049);
    let replacement = "🙂".repeat(1024);
    let baseline = string_bytes(pattern.len()) + string_bytes(replacement.len());
    for admits in [false, true] {
        // One replacement, no surrounding bytes: one exact growth, then a snapshot.
        let budget = baseline
            + 1024
            + string_bytes(replacement.len())
            + if admits { replacement.len() } else { 0 };
        let mut actor = program.runtime(limits(budget));
        let pattern = actor.root_string_with_cancel(&pattern, &cancel).unwrap();
        let replacement_root = actor
            .root_string_with_cancel(&replacement, &cancel)
            .unwrap();
        let result =
            actor.call_with_cancel(replace, (&pattern, &pattern, &replacement_root), &cancel);
        if admits {
            assert_eq!(actor.borrow(&result.unwrap()).unwrap(), replacement);
        } else {
            let Err(error) = result else {
                panic!("the packed bytes and snapshot cannot both fit")
            };
            assert_limit(error.fault);
        }
        let recovered = actor
            .root_string_with_cancel(&replacement, &cancel)
            .unwrap();
        assert_eq!(actor.borrow(&recovered).unwrap(), replacement);
    }
}

struct Builder;

impl NativeNominalSchema for Builder {
    const PACKAGE: &'static str = "kagari-alloc";
    const MODULE: &'static [&'static str] = &["string"];
    const NAME: &'static str = "StringBuilder";
}

type BuilderRoot = ValueRoot<TextObject<Builder>>;

#[test]
fn builder_growth_and_snapshot_keep_the_committed_prefix_on_quota_failure() {
    let cancel = CancellationToken::default();
    let program = program(&cancel);
    let filled = program
        .bind::<(StringRoot,), BuilderRoot>("filled")
        .unwrap();
    let append = program.bind::<(BuilderRoot,), u64>("append").unwrap();
    let snapshot = program
        .bind::<(BuilderRoot,), StringRoot>("snapshot")
        .unwrap();
    let mut actor = program.runtime(limits(14 * 1024));
    let text = "é".repeat(2048);
    let source = actor.root_string_with_cancel(&text, &cancel).unwrap();
    let builder = actor.call_with_cancel(filled, (&source,), &cancel).unwrap();

    // The 4 KiB source and original buffer fit with a snapshot, but not an
    // 8 KiB replacement. Retry after dropping the external source root.
    assert_limit(
        actor
            .call_with_cancel(append, (&builder,), &cancel)
            .unwrap_err()
            .fault,
    );
    let before = actor
        .call_with_cancel(snapshot, (&builder,), &cancel)
        .unwrap();
    assert_eq!(actor.borrow(&before).unwrap(), text);
    drop((before, source));
    assert_eq!(
        actor
            .call_with_cancel(append, (&builder,), &cancel)
            .unwrap(),
        4100
    );

    let blocker = actor.root_string_with_cancel(&text, &cancel).unwrap();
    let Err(error) = actor.call_with_cancel(snapshot, (&builder,), &cancel) else {
        panic!("the snapshot must coexist with all reserved bytes")
    };
    assert_limit(error.fault);
    drop(blocker);
    let after = actor
        .call_with_cancel(snapshot, (&builder,), &cancel)
        .unwrap();
    assert_eq!(actor.borrow(&after).unwrap(), format!("{text}🙂"));
}

fn program(cancel: &CancellationToken) -> Program {
    let fixture = SourceFile::new(
        "compact-kernel-string-search-quota.kgr",
        include_str!("../../../../../tests/fixtures/compact-kernel-string-search-quota.kgr"),
    );
    let product = stripped_product(compile_fixture(fixture, None, &[], cancel), cancel);
    CompactProviders::core(cancel)
        .unwrap()
        .into_engine()
        .link(product, cancel)
        .unwrap()
}

fn string_bytes(len: usize) -> usize {
    // These inputs are either the 64-byte managed blocker or large flat leaves.
    match len {
        64 => 128,
        505.. => (8 + len).next_multiple_of(4),
        _ => panic!("unexpected string length {len}"),
    }
}

fn limits(max_heap_bytes: usize) -> RuntimeLimits {
    RuntimeLimits {
        max_heap_bytes,
        ..RuntimeLimits::default()
    }
}

fn assert_limit(fault: Fault) {
    assert!(
        matches!(fault, Fault::Heap(GcError::LimitExceeded)),
        "{fault:?}"
    );
}
