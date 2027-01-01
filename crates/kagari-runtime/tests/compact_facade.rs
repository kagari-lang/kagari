mod completion;
mod history;
mod host;
mod inspection;
mod reload;

use kagari_base::cancellation::CancellationToken;
use kagari_runtime::compact::{CompactProviders, DriveStatus, RuntimeLimits};
use kagari_source::source::SourceFile;

use crate::compact_fixture::{compile_fixture, stripped_product};

const URI: &str = "compact-kernel-entry-result.kgr";
const SOURCE: &str = include_str!("fixtures/compact-kernel-entry-result.kgr");

#[test]
fn verified_product_runs_through_the_compact_facade() {
    let cancel = CancellationToken::default();
    let draft = compile_fixture(
        SourceFile::new(URI, SOURCE),
        None,
        &["result", "convert"],
        &cancel,
    );
    let product = stripped_product(draft, &cancel);
    let engine = CompactProviders::core(&cancel).unwrap().into_engine();
    let program = engine.link(product, &cancel).unwrap();
    let mut runtime = program.runtime(RuntimeLimits::default());
    let value = runtime.run_entry_with_cancel(&cancel).unwrap();
    let failure = runtime.entry_failure(&value).unwrap().expect("outer Err");
    let text = failure.payload.string_root().unwrap();
    let mut sibling = program.runtime(RuntimeLimits::default());
    assert_eq!(
        sibling.borrow(&text).unwrap_err().code(),
        "KG_RUNTIME_STALE_HANDLE"
    );
    assert_eq!(runtime.borrow(&text).unwrap(), "original error");

    let task = sibling.start_entry_with_cancel(&cancel).unwrap();
    assert!(task.outcome().is_none());
    cancel.cancel();
    assert_eq!(sibling.drive_ready().unwrap(), DriveStatus::Idle);
    let outcome = task.outcome().unwrap();
    let error = outcome.result().err().expect("cancelled entry");
    assert_eq!(error.code(), "KG_RUNTIME_CANCELLED");
    let location = error.location().unwrap();
    assert_eq!(location.function().declaration.name(), Some("main"));
    assert_eq!(location.word_pc(), 0, "the queued entry has not run");
}
