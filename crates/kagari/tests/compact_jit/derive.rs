//! Retained closures select current derived methods and their member calls.

use super::{edit::editor, release_lowering};
use kagari::{
    JitMode,
    engine::{
        core_engine,
        source::{SourceSession, prepare},
        with_jit,
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::compact::{RuntimeLimits, StringRoot};
use kagari_sema::program::ProgramCheckError;
use kagari_source::source::SourceFile;

#[test]
fn derived_generic_dispatch_survives_rejection_and_two_native_updates() {
    const URI: &str = "memory:///derive-reload.kgr";
    const BEFORE: &str = include_str!("../fixtures/embedding/jit/derive-reload.kgr");
    let cancel = CancellationToken::default();
    let session = SourceSession::core(None, &cancel).unwrap();
    let lowering = release_lowering(&cancel);
    let checked = session
        .compile_source(SourceFile::new(URI, BEFORE))
        .unwrap();
    let product = prepare(&checked, &lowering).unwrap();
    let root = checked.module_identity();
    let methods = product
        .program()
        .functions
        .iter()
        .filter(|f| f.identity.declaration.module() == root)
        .filter_map(|f| f.identity.declaration.name())
        .collect::<Vec<_>>();
    assert_eq!(methods.iter().filter(|&&name| name == "debug").count(), 2);
    assert!(!methods.contains(&"hash"), "unused conditional method");
    let program = with_jit(core_engine(&cancel).unwrap(), JitMode::Eager)
        .unwrap()
        .require_jit_entry()
        .link(product, &cancel)
        .unwrap()
        .into_shared();
    let mut update = editor(&checked, &lowering);
    let save = program.bind::<(), ()>("save").unwrap();
    let invoke = program.bind::<(), StringRoot>("invoke").unwrap();
    let fresh = program.bind::<(), StringRoot>("fresh").unwrap();
    let mut actor = program.runtime(RuntimeLimits {
        max_heap_bytes: 8192,
        ..Default::default()
    });
    actor.call(save, ()).unwrap();
    actor.set_public_jit_entries(true);
    actor.start_backend_observation();
    let text = actor.call(fresh, ()).unwrap();
    assert_eq!(actor.borrow(&text).unwrap(), "Label { inner: old }");
    let counts = actor.take_backend_observation().unwrap();
    assert_eq!(
        (counts.interpreted, counts.jit, counts.aot),
        (0, 3, 0),
        "caller, generated method, member"
    );
    actor.set_public_jit_entries(false);
    let bad = BEFORE.replace("Hash, Debug", "Debug");
    let input = session
        .analyze_source(SourceFile::new(URI, bad), &cancel)
        .unwrap();
    let error = input
        .snapshot()
        .check_update(input.root(), checked.program(), &cancel)
        .unwrap_err();
    assert!(
        matches!(error, ProgramCheckError::Update(ref why) if why.contains("removed")),
        "{error:?}"
    );
    let retained = actor.call(invoke, ()).unwrap();
    assert_eq!(
        actor.borrow(&retained).unwrap(),
        "first Label { inner: old }"
    );
    let after = BEFORE
        .replace("Hash, Debug", "Debug, Hash")
        .replace("first ", "second ")
        .replace("old", "updated")
        + "\nstruct Added {} impl Debug for Added { fn debug(self) -> String { \"added\" } }";
    for (version, expected) in [
        (&after, "updated"),
        (&after.replace("updated", "latest"), "latest"),
    ] {
        update(&program, version);
        let retained = actor.call(invoke, ()).unwrap();
        let current = actor.call(fresh, ()).unwrap();
        let label = format!("Label {{ inner: {expected} }}");
        assert_eq!(actor.borrow(&retained).unwrap(), format!("first {label}"));
        assert_eq!(actor.borrow(&current).unwrap(), label);
    }
    actor.call(save, ()).unwrap();
    let newest = actor.call(invoke, ()).unwrap();
    assert_eq!(
        actor.borrow(&newest).unwrap(),
        "second Label { inner: latest }"
    );
}
