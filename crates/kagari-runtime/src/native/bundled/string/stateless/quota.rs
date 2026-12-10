use std::mem::size_of;

use kagari_base::cancellation::CancellationToken;
use kagari_source::source::SourceFile;

use crate::{
    api::{
        compact_fixture::{compile_fixture, stripped_product},
        program::Program,
        value::StringRoot,
    },
    heap::{GcError, storage::StringBuilder, string_scratch::StringScratch},
    native::bundled::{CompactProviders, string::text::WORK_BYTES},
    vm::{Fault, Limits},
};

#[test]
fn long_search_and_split_charge_the_table_only_until_the_match_is_known() {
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

    let pattern = "é".repeat(WORK_BYTES / 2 + 1);
    let field = "🙂".repeat(WORK_BYTES / 4);
    let text = format!("{field}{pattern}é!");
    let baseline = string_bytes(text.len()) + string_bytes(pattern.len());
    let table = pattern.len() * size_of::<usize>();
    for admits in [false, true] {
        // At the upper cap, leave room for the split cursor but not an entire
        // field while the table is live. The lower cap fits all results alone.
        let budget = baseline + table + 1024;
        let budget = if admits { budget } else { baseline + table - 1 };
        let mut actor = program.runtime(limits(budget));
        let text = actor.root_string(&text, &cancel).unwrap();
        let pattern = actor.root_string(&pattern, &cancel).unwrap();
        let found = actor.call(reverse, (&text, &pattern), &cancel);
        if admits {
            assert_eq!(found.unwrap(), (field.len() + 'é'.len_utf8()) as u64);
        } else {
            assert_limit(found.unwrap_err().fault);
        }
        for call in [split_once, split] {
            let first = actor.call(call, (&text, &pattern), &cancel);
            if admits {
                assert_eq!(actor.string(&first.unwrap()).unwrap(), field);
            } else {
                let Err(error) = first else {
                    panic!("the split prefix table cannot fit");
                };
                assert_limit(error.fault);
            }
        }
    }
}

#[test]
fn replacen_charges_the_prefix_table_and_output_scratch_at_their_combined_peak() {
    let cancel = CancellationToken::default();
    let program = program(&cancel);
    let replace = program
        .bind::<(StringRoot, StringRoot, StringRoot), StringRoot>("replace_first")
        .unwrap();
    let reverse = program
        .bind::<(StringRoot, StringRoot), u64>("reverse")
        .unwrap();
    let pattern = "é".repeat(WORK_BYTES / 2 + 1);
    let replacement = "🙂".repeat(WORK_BYTES / 8);
    // The source is the same root as the pattern. One append to empty scratch
    // is the only growth; no prefix/suffix bytes or old capacity coexist.
    let baseline = string_bytes(pattern.len()) + string_bytes(replacement.len());
    let table = pattern.len() * size_of::<usize>();
    let output_scratch = StringScratch::default()
        .growth_layout(replacement.len())
        .unwrap()
        .unwrap()
        .size();
    assert!(string_bytes(replacement.len()) < table);
    let peak = baseline + table + output_scratch;
    for admits in [false, true] {
        let mut actor = program.runtime(limits(peak - usize::from(!admits)));
        let pattern = actor.root_string(&pattern, &cancel).unwrap();
        let replacement_root = actor.root_string(&replacement, &cancel).unwrap();
        let result = actor.call(replace, (&pattern, &pattern, &replacement_root), &cancel);
        if admits {
            assert_eq!(actor.string(&result.unwrap()).unwrap(), replacement);
        } else {
            let Err(error) = result else {
                panic!("the prefix table plus output scratch cannot fit");
            };
            assert_limit(error.fault);
        }
        // The table must be refunded after either return, not merely when the
        // actor is dropped. A second table cannot fit at this cap.
        assert_eq!(
            actor.call(reverse, (&pattern, &pattern), &cancel).unwrap(),
            0
        );
    }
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
    let mut bytes = 0;
    let stopped = StringBuilder::new_with_poll(len as u32, |layout_bytes| {
        bytes = layout_bytes;
        Err(GcError::LimitExceeded)
    });
    assert!(matches!(stopped, Err(GcError::LimitExceeded)));
    bytes
}

fn limits(max_heap_bytes: usize) -> Limits {
    Limits {
        max_heap_bytes,
        ..Limits::default()
    }
}

fn assert_limit(fault: Fault) {
    assert!(
        matches!(fault, Fault::Heap(GcError::LimitExceeded)),
        "{fault:?}"
    );
}
