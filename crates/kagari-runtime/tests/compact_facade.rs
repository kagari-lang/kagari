mod completion;
mod generic_native;
mod generic_publication;
mod host;
mod inspection;
mod reload;

use kagari_base::cancellation::CancellationToken;
use kagari_runtime::compact::{CompactProviders, DriveStatus, Limits};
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
    let mut runtime = program.runtime(Limits::default());
    let value = runtime.run_entry(&cancel).unwrap();
    let failure = runtime.entry_failure(&value).unwrap().expect("outer Err");
    let text = failure.payload.string_root().unwrap();
    let mut sibling = program.runtime(Limits::default());
    assert_eq!(
        sibling.string(&text).unwrap_err().code(),
        "KG_RUNTIME_STALE_HANDLE"
    );
    assert_eq!(runtime.string(&text).unwrap(), "original error");
    let trace = failure.trace.unwrap();
    let frame = &trace.frames()[0];
    assert_eq!(frame.function().declaration.name(), Some("produce"));
    let source = frame.source().unwrap();
    assert!(source.uri().ends_with(URI));
    let span = source.span();
    assert_eq!(
        &SOURCE[span.start as usize..span.end as usize],
        "Err(\"original {label}\")"
    );

    let task = sibling.start_entry(&cancel).unwrap();
    assert_eq!(sibling.drive_bounded(0).unwrap(), DriveStatus::Runnable);
    assert!(task.outcome().is_none());
    cancel.cancel();
    assert_eq!(sibling.drive_bounded(1).unwrap(), DriveStatus::Runnable);
    assert!(task.outcome().is_none());
    assert_eq!(sibling.drive_bounded(1).unwrap(), DriveStatus::Idle);
    let outcome = task.outcome().unwrap();
    let error = outcome.result().err().expect("cancelled entry");
    assert_eq!(error.code(), "KG_RUNTIME_CANCELLED");
    let location = error.location().unwrap();
    assert_eq!(location.function().declaration.name(), Some("main"));
    assert_eq!(location.word_pc(), 0, "the queued entry has not run");
}
