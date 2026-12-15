use super::{MANIFEST, Target, clean, digest};
use crate::{
    args::ScriptBuild,
    compact::{export_artifact, source_session},
    delivery::Delivery,
    progress::Request,
    project::{Acquisition, tests::fixture},
};
use kagari::engine::source::driver::Driver;
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::ArtifactKind;
use std::{fs, thread};

#[test]
fn competing_publications_read_one_generation_and_never_revive_a_cleaned_root() {
    let workspace = fixture();
    let request = Request::new("Building", Default::default());
    let cancel = &request.cancel;
    let acquired = Acquisition::load(&Default::default(), &workspace, &request).unwrap();
    let inputs = acquired.project.roots["app"].program.as_ref().unwrap();
    let session = source_session(cancel).unwrap();
    let checked = session.compile_package(inputs, cancel).unwrap();
    let script = ScriptBuild::default();
    let artifact = export_artifact(Driver::default(), &checked, script, cancel).unwrap();
    let kind = ArtifactKind::Package;
    let encode = || Delivery::project(inputs, &artifact, kind, cancel).unwrap();
    let target = Target::open(&workspace, None, script).unwrap();
    let begin = || target.begin(inputs.root(), kind, cancel).unwrap();
    let old = begin();
    let first = begin();
    let same = begin();
    let manifest = first.dir.join(MANIFEST);
    let id = digest(b"first");
    let left = encode();
    let right = encode();
    let (a, b) = thread::scope(|scope| {
        let key = id.clone();
        let pending = scope.spawn(move || first.commit(key, left, None, cancel).unwrap());
        let b = same.commit(id.clone(), right, None, cancel).unwrap();
        (pending.join().unwrap(), b)
    });
    assert_eq!(a.product.path, b.product.path);
    assert_eq!(a.product.dependencies, b.product.dependencies);
    assert_eq!(a.product.dependencies.len(), 1);
    let committed = fs::read(&manifest).unwrap();
    let stale = old
        .commit(digest(b"stale"), encode(), None, cancel)
        .err()
        .unwrap();
    assert!(stale.to_string().contains("stale build"));
    assert_eq!(fs::read(&manifest).unwrap(), committed);

    let reader = begin();
    let before = {
        let _guard = target.store.read(cancel).unwrap();
        reader.acquire(&id, cancel).unwrap().unwrap().1
    };
    // A cancelled candidate must neither replace the commit nor refresh a copy.
    let pending = begin();
    let cancelled = CancellationToken::default();
    let output = workspace.join("later.kbc");
    let next = digest(b"second");
    let delivery = encode();
    cancelled.cancel();
    assert!(
        pending
            .commit(next.clone(), delivery, Some(&output), &cancelled)
            .is_err()
    );
    assert!(!output.exists());
    assert_eq!(fs::read(&manifest).unwrap(), committed);
    begin()
        .commit(next.clone(), encode(), None, cancel)
        .unwrap();
    assert!(reader.restore(&id, Some(&output), cancel).is_err());
    assert!(!output.exists());
    let latest = begin();
    assert!(latest.restore(&id, None, cancel).unwrap().is_none());
    let fresh = latest
        .build(next.clone(), Some(&output), true, cancel, || {
            panic!("unchanged build called the compiler")
        })
        .unwrap();
    assert!(fresh.reused);
    let forced = begin()
        .build(next.clone(), None, false, cancel, || Ok(encode()))
        .unwrap();
    assert!(!forced.reused);
    assert_eq!(fs::read(&output).unwrap(), before.root);
    fs::File::options()
        .write(true)
        .open(&manifest)
        .unwrap()
        .set_len(super::MAX_RECORD as u64 + 1)
        .unwrap();
    let repaired = begin()
        .build(next.clone(), None, true, cancel, || Ok(encode()))
        .unwrap();
    assert!(!repaired.reused);
    assert!(
        begin()
            .restore(&next, None, cancel)
            .unwrap()
            .unwrap()
            .reused
    );

    // A second workspace still claims the same delivery in the shared target.
    let peer = Target::open(
        &workspace.join("app"),
        Some(workspace.join("target")),
        script,
    )
    .unwrap();
    let published = peer
        .begin(inputs.root(), kind, cancel)
        .unwrap()
        .commit(next.clone(), encode(), None, cancel)
        .unwrap();
    assert_eq!(published.product.path, a.product.path);
    let before_clean = begin();
    clean::remove(&target.store, &target.workspace, None, false, cancel).unwrap();
    assert!(!manifest.exists());
    assert!(a.product.path.is_file());
    assert!(a.product.dependencies[0].1.is_file());
    clean::remove(&peer.store, &peer.workspace, None, false, cancel).unwrap();
    assert!(!a.product.path.exists());
    assert!(!a.product.dependencies[0].1.exists());
    assert!(before_clean.commit(next, encode(), None, cancel).is_err());
    before.verify(kind, cancel).unwrap();
    assert_eq!(fs::read(output).unwrap(), before.root);
}
