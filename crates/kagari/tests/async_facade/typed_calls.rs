use kagari::engine::{
    core_engine,
    source::{ArtifactOptions, SourceSession, export},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::CompactArtifact;
use kagari_runtime::error::RuntimeErrorKind;
use kagari_source::source::SourceFile;

const URI: &str = "memory:///typed-calls.kgr";
const FIRST: &str = include_str!("../fixtures/embedding/typed/current-handles-v1.kgr");
const SECOND: &str = include_str!("../fixtures/embedding/typed/current-handles-v2.kgr");

#[test]
fn typed_handles_and_retained_callables_follow_their_reload_contracts() {
    let cancel = CancellationToken::default();
    let source = SourceSession::core(None, &cancel).unwrap();
    let first = source.compile_source(SourceFile::new(URI, FIRST)).unwrap();
    let bytes = export(&first, Default::default())
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    let (product, attachment) = CompactArtifact::from_bytes(&bytes, &cancel)
        .unwrap()
        .into_parts();
    assert!(attachment.is_none());
    let engine = core_engine(&cancel).unwrap();
    let independent = CompactArtifact::from_bytes(&bytes, &cancel)
        .unwrap()
        .into_parts()
        .0;
    let mut foreign = engine
        .link(independent, &cancel)
        .unwrap()
        .runtime(Default::default());
    let initial = engine.link(product, &cancel).unwrap();
    let selected = initial.bind::<(), i32>("selected").unwrap();
    let save = initial.bind::<(), ()>("save").unwrap();
    let [named, closure, item, view] = ["saved_named", "saved_closure", "saved_item", "saved_view"]
        .map(|name| initial.bind::<(), i32>(name).unwrap());
    let shared = initial.into_shared();
    let mut actor = shared.runtime(Default::default());
    actor.call_with_cancel(save, (), &cancel).unwrap();
    assert_eq!(actor.call_with_cancel(selected, (), &cancel).unwrap(), 1);
    assert_eq!(actor.call_with_cancel(named, (), &cancel).unwrap(), 10);
    assert_eq!(actor.call_with_cancel(closure, (), &cancel).unwrap(), 11);
    assert_eq!(actor.call_with_cancel(item, (), &cancel).unwrap(), 2);
    assert_eq!(actor.call_with_cancel(view, (), &cancel).unwrap(), 2);

    let next = source
        .check_file_replacement(&first, URI.into(), SECOND.into(), &cancel)
        .unwrap();
    let publish = |candidate| {
        let update = source
            .prepare_update(&shared, candidate, &ArtifactOptions::default().lowering)
            .unwrap();
        shared.publish(update).unwrap();
    };
    publish(&next);
    let rebound = shared.bind::<(), i32>("selected").unwrap();
    assert_eq!(actor.call_with_cancel(selected, (), &cancel).unwrap(), 2);
    assert_eq!(actor.call_with_cancel(rebound, (), &cancel).unwrap(), 7);
    assert_eq!(actor.call_with_cancel(named, (), &cancel).unwrap(), 20);
    // The retained body adds 10. Only its ordinary helper call sees the update.
    assert_eq!(actor.call_with_cancel(closure, (), &cancel).unwrap(), 12);
    assert_eq!(actor.call_with_cancel(item, (), &cancel).unwrap(), 3);
    assert_eq!(actor.call_with_cancel(view, (), &cancel).unwrap(), 3);

    // Keep the callback alive through a second edit and a failed candidate.
    let helper = |value: &str| SECOND.replacen("\n    2\n", &format!("\n    {value}\n"), 1);
    let third = source
        .check_file_replacement(&next, URI.into(), helper("3"), &cancel)
        .unwrap();
    publish(&third);
    assert_eq!(actor.call_with_cancel(closure, (), &cancel).unwrap(), 13);
    let rejected = source
        .check_file_replacement(&third, URI.into(), helper("false"), &cancel)
        .unwrap_err();
    assert_eq!(actor.call_with_cancel(selected, (), &cancel).unwrap(), 3);
    let fourth = source
        .check_file_replacement(&third, URI.into(), helper("4"), &cancel)
        .unwrap();
    publish(&fourth);
    assert_eq!(actor.call_with_cancel(selected, (), &cancel).unwrap(), 4);
    assert_eq!(actor.call_with_cancel(closure, (), &cancel).unwrap(), 14);
    actor.call_with_cancel(save, (), &cancel).unwrap();
    assert_eq!(actor.call_with_cancel(closure, (), &cancel).unwrap(), 104);
    let report = rejected.diagnostics().unwrap();
    let [diagnostic] = report.records() else {
        panic!("{report:?}");
    };
    assert_eq!(diagnostic.code, "E0229");
    assert_eq!(report.excerpt(diagnostic.span.unwrap()), Some("false"));
    let error = foreign.call_with_cancel(selected, (), &cancel).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::InvalidHandle);
    assert!(error.location().is_none());
}
