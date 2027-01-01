use kagari_base::cancellation::CancellationToken;
use kagari_source::source::SourceFile;
use kagari_types::{arithmetic::ArithmeticError, scalar::error::ScalarError};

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

struct Split;

impl NativeNominalSchema for Split {
    const PACKAGE: &'static str = "kagari-alloc";
    const MODULE: &'static [&'static str] = &["string"];
    const NAME: &'static str = "Split";
}

type SplitRoot = ValueRoot<TextObject<Split>>;

fn program(cancel: &CancellationToken) -> Program {
    let fixture = SourceFile::new(
        "compact-kernel-string-cursors.kgr",
        include_str!("../../../../../tests/fixtures/compact-kernel-string-cursors.kgr"),
    );
    let product = stripped_product(compile_fixture(fixture, None, &[], cancel), cancel);
    CompactProviders::core(cancel)
        .unwrap()
        .into_engine()
        .link(product, cancel)
        .unwrap()
}

#[test]
fn string_cursors_deliver_explicit_utf8_items_through_direct_and_interface_calls() {
    let cancel = CancellationToken::default();
    let program = program(&cancel);
    let mut actor = program.runtime(RuntimeLimits::default());
    for name in ["lexical_split", "other_cursors"] {
        let check = program.bind::<(), bool>(name).unwrap();
        assert!(
            actor.call_with_cancel(check, (), &cancel).unwrap(),
            "{name}"
        );
    }
}

#[test]
fn string_cursor_alias_retries_same_field_after_precommit_quota_failure() {
    let cancel = CancellationToken::default();
    let program = program(&cancel);
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 110 * 1024,
        ..RuntimeLimits::default()
    });
    let make = program
        .bind::<(StringRoot, StringRoot), SplitRoot>("make_split")
        .unwrap();
    let make_view = program
        .bind_interface_func::<(SplitRoot,)>("split_view")
        .unwrap();
    let pull = program.bind::<(SplitRoot,), StringRoot>("pull").unwrap();
    let trap = program
        .bind::<(SplitRoot, i32), i32>("pull_then_trap")
        .unwrap();

    let field = "🙂".repeat(10 * 1024);
    let source = actor
        .root_string_with_cancel(&format!("{field}é|discardé|élast"), &cancel)
        .unwrap();
    let separator = actor.root_string_with_cancel("é|", &cancel).unwrap();
    let cursor = actor
        .call_with_cancel(make, (&source, &separator), &cancel)
        .unwrap();
    let view = actor
        .call_interface_func(&make_view, (&cursor,), &cancel)
        .unwrap();
    let next = program
        .bind_interface_method::<(), ValueRoot<Option<String>>>(&view, "next")
        .unwrap();
    drop((source, separator));

    let blocker = actor
        .root_string_with_cancel(&"x".repeat(45 * 1024), &cancel)
        .unwrap();
    let Err(error) = actor.call_interface_method(&view, &next, (), &cancel) else {
        panic!("the first String item should not fit alongside the rooted blocker");
    };
    assert!(
        matches!(error.fault, Fault::Heap(GcError::LimitExceeded)),
        "{error:?}"
    );
    drop(blocker);
    let item = actor.call_with_cancel(pull, (&cursor,), &cancel).unwrap();
    assert_eq!(actor.borrow(&item).unwrap(), field);
    drop(item);

    assert!(
        matches!(actor.call_with_cancel(trap, (&cursor, 0), &cancel), Err(error) if matches!(error.fault, Fault::Numeric(ScalarError::Arithmetic(ArithmeticError::DivisionByZero))))
    );
    let item = actor
        .call_interface_method(&view, &next, (), &cancel)
        .unwrap();
    let field = actor
        .decode_value(&item, Default::default(), &cancel)
        .unwrap();
    assert_eq!(
        field.as_deref(),
        Some("élast"),
        "an outer trap must not undo a completed pull"
    );
}
