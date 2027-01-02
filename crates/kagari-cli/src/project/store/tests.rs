use super::{MANIFEST, OWNER, Owner, Reuse, Sessions, Target, clean, digest, sessions};
use crate::{
    args::{ProjectAction, ProjectArgs, ScriptBuild},
    checking,
    compact::{runtime_engine, source_session},
    delivery::Delivery,
    progress::{Operation, Request},
    project::{Acquisition, CaptureMode, tests::fixture},
    toolchain::Toolchain,
};
use kagari::{DriveStatus, engine::source::driver::Driver};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::ArtifactKind;
use rstest::rstest;
use std::{fs, num::NonZeroUsize, thread};

#[rstest]
#[case::release_first(false)]
#[case::debug_first(true)]
fn exact_run_cache_preserves_the_requested_watches(#[case] debug_first: bool) {
    let workspace = fixture();
    fs::write(
        workspace.join("app/src/lib.kgr"),
        include_str!("../../../tests/fixtures/cache-watch.kgr"),
    )
    .unwrap();
    let script = ScriptBuild::default();
    let request = Request::new(Operation::Build(script), Default::default());
    let cancel = &request.cancel;
    let acquired = Acquisition::load(
        &Default::default(),
        &workspace,
        &request,
        CaptureMode::Check,
    )
    .unwrap();
    let inputs = acquired.project.roots["app"].program.as_ref().unwrap();
    let session = source_session(cancel).unwrap();
    let package = session.package_fingerprint(inputs, cancel).unwrap();
    let engine = runtime_engine(cancel).unwrap();
    let target = Target::open(&workspace, None, script).unwrap();
    let toolchain = Toolchain::capture(cancel).unwrap();
    let kind = ArtifactKind::Package;
    for debug in [debug_first, !debug_first, debug_first] {
        for warm in [false, true] {
            let options = script.options(cancel);
            let options = if debug { options.debuggable() } else { options };
            let input = toolchain
                .fingerprint(inputs, &package, script, kind, &options)
                .unwrap();
            let ticket = target
                .begin(inputs, ProjectAction::Run, NonZeroUsize::MIN, cancel)
                .unwrap();
            let published = ticket
                .build(input, None, Reuse::Exact, false, cancel, |_, ticket, _| {
                    assert!(!warm, "unchanged delivery must hit");
                    let mut product = Driver::default()
                        .build_package(&session, inputs, options, None)
                        .unwrap();
                    let (delivery, _) =
                        Delivery::project(inputs, &mut product, kind, false, cancel)?;
                    ticket.program = Some(product.into_artifact().into_parts().0);
                    Ok((delivery, None))
                })
                .unwrap();
            assert_eq!(published.reused, warm);
            published.export.unwrap();
            let program = engine.link(published.program.unwrap(), cancel).unwrap();
            let mut actor = program.runtime(Default::default());
            let task = actor.start_entry_with_cancel(cancel).unwrap();
            let mut observed = false;
            let mut watched = false;
            let status = actor
                .drive_observed(&mut |point| {
                    observed = true;
                    let score = point.watch(0, "score").unwrap();
                    if score.ty().is_some() {
                        assert_eq!(score.scalar::<i32>(), Some(42));
                        watched = true;
                    }
                })
                .unwrap();
            assert_eq!(status, DriveStatus::Idle);
            assert!(observed);
            assert_eq!(watched, debug);
            assert_eq!(
                task.outcome().unwrap().result().unwrap().scalar::<i32>(),
                Some(43)
            );
        }
    }
    fs::remove_dir_all(workspace).unwrap();
}

#[test]
fn competing_publications_read_one_generation_and_never_revive_a_cleaned_root() {
    let workspace = fixture();
    let request = Request::new(Operation::Build(Default::default()), Default::default());
    let cancel = &request.cancel;
    let acquired = Acquisition::load(
        &Default::default(),
        &workspace,
        &request,
        CaptureMode::Check,
    )
    .unwrap();
    let inputs = acquired.project.roots["app"].program.as_ref().unwrap();
    let session = source_session(cancel).unwrap();
    let script = ScriptBuild::default();
    let mut product = Driver::default()
        .build_package(&session, inputs, script.options(cancel), None)
        .unwrap();
    let kind = ArtifactKind::Package;
    let mut encode = || {
        Delivery::project(inputs, &mut product, kind, false, cancel)
            .unwrap()
            .0
    };
    let target = Target::open(&workspace, None, script).unwrap();
    let begin = || {
        target
            .begin(
                inputs,
                ProjectAction::Build(kind),
                NonZeroUsize::MIN,
                cancel,
            )
            .unwrap()
    };
    let root = inputs.root().family.package_id();
    let frames = |bytes| Some(Sessions::from([(root.clone(), bytes)]));
    let history_path = |target: &Target| {
        let owner = Owner::new(&target.workspace, target.profile, inputs.root(), "queries");
        target
            .profile_dir()
            .join("roots")
            .join(owner.scope().unwrap())
            .join(sessions::NAME)
    };
    let old = begin();
    let mut first = begin();
    let mut same = begin();
    first.sessions(true, cancel).unwrap();
    same.sessions(true, cancel).unwrap();
    let manifest = first.dir.join(MANIFEST);
    let history = history_path(&target);
    let id = digest(b"first");
    let left = encode();
    let right = encode();
    let (a, b) = thread::scope(|scope| {
        let key = id.clone();
        let pending = scope.spawn(move || {
            first
                .commit(key, left, frames(vec![1]), None, cancel)
                .unwrap()
        });
        let b = same
            .commit(id.clone(), right, frames(vec![1]), None, cancel)
            .unwrap();
        (pending.join().unwrap(), b)
    });
    assert_eq!(a.product.path, b.product.path);
    assert_eq!(a.product.dependencies, b.product.dependencies);
    assert_eq!(a.product.dependencies.len(), 1);
    let committed = fs::read(&manifest).unwrap();
    let stale = old
        .commit(digest(b"stale"), encode(), frames(vec![9]), None, cancel)
        .err()
        .unwrap();
    assert!(stale.to_string().contains("stale build"));
    assert_eq!(fs::read(&manifest).unwrap(), committed);

    let reader = begin();
    let before = {
        let _guard = target.store.read(cancel).unwrap();
        reader.acquire(Some(&id), cancel).unwrap().unwrap().1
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
            .commit(
                next.clone(),
                delivery,
                frames(vec![9]),
                Some(&output),
                &cancelled
            )
            .is_err()
    );
    assert!(!output.exists());
    assert_eq!(fs::read(&manifest).unwrap(), committed);
    let dependency = inputs
        .packages()
        .keys()
        .find(|s| *s != inputs.root())
        .unwrap()
        .family
        .package_id();
    begin()
        .build(
            next.clone(),
            None,
            Reuse::Incremental,
            true,
            cancel,
            |sessions, ticket, _| {
                ticket.output_inputs = Some(vec![4, 2]);
                assert_eq!(sessions[&root], [vec![1]]);
                assert!(sessions[&dependency].is_empty());
                Ok((
                    encode(),
                    Some(Sessions::from([
                        (root.clone(), vec![2]),
                        (dependency.clone(), vec![7]),
                    ])),
                ))
            },
        )
        .unwrap();
    assert!(reader.restore(&id, Some(&output), cancel).is_err());
    assert!(!output.exists());
    let latest = begin();
    let (record, prior) = latest.previous_output(cancel).unwrap().unwrap();
    assert_eq!(record, [4, 2]);
    assert_eq!(prior.root, before.root);
    let local = latest.dir.join(sessions::NAME);
    let mut damaged = fs::read(&local).unwrap();
    *damaged.last_mut().unwrap() ^= 1;
    fs::write(&local, damaged).unwrap();
    assert!(latest.previous_output(cancel).unwrap().is_none());
    assert!(latest.restore(&id, None, cancel).unwrap().is_none());
    let saved = fs::read(&history).unwrap();
    let fresh = latest
        .build(
            next.clone(),
            Some(&output),
            Reuse::Exact,
            true,
            cancel,
            |_, _, _| panic!("unchanged build called the compiler"),
        )
        .unwrap();
    assert!(fresh.reused);
    let forced = begin()
        .build(
            next.clone(),
            None,
            Reuse::Bypass,
            true,
            cancel,
            |sessions, _, _| {
                assert!(sessions.is_empty());
                Ok((encode(), frames(vec![9])))
            },
        )
        .unwrap();
    assert!(!forced.reused);
    assert_eq!(fs::read(&history).unwrap(), saved);
    assert_eq!(fs::read(&output).unwrap(), before.root);
    fs::File::options()
        .write(true)
        .open(&manifest)
        .unwrap()
        .set_len(1024 * 1024 + 1)
        .unwrap();
    let repaired = begin()
        .build(
            next.clone(),
            None,
            Reuse::Incremental,
            true,
            cancel,
            |sessions, _, _| {
                assert_eq!(sessions[&root], [vec![2], vec![1]]);
                assert_eq!(sessions[&dependency], [vec![7]]);
                Ok((encode(), frames(b"replacement".to_vec())))
            },
        )
        .unwrap();
    assert!(!repaired.reused);
    assert!(
        begin()
            .restore(&next, None, cancel)
            .unwrap()
            .unwrap()
            .reused
    );

    // The manifest stays current while its root and newest session need
    // repair. The previous distinct generation remains independently usable.
    fs::remove_file(&repaired.product.path).unwrap();
    let mut damaged = fs::read(&history).unwrap();
    let index = damaged
        .windows(b"replacement".len())
        .position(|s| s == b"replacement")
        .unwrap();
    damaged[index] ^= 1;
    fs::write(&history, damaged).unwrap();
    let rebuilt = begin()
        .build(
            next.clone(),
            None,
            Reuse::Incremental,
            true,
            cancel,
            |sessions, _, _| {
                assert_eq!(sessions[&root], [vec![2]]);
                // A damaged root and a repair without supplier writes leave its history intact.
                assert_eq!(sessions[&dependency], [vec![7]]);
                Ok((encode(), frames(vec![3])))
            },
        )
        .unwrap();
    assert!(!rebuilt.reused);
    assert_eq!(rebuilt.product.path, repaired.product.path);
    begin()
        .build(
            digest(b"third"),
            None,
            Reuse::Incremental,
            true,
            cancel,
            |sessions, _, _| {
                assert_eq!(sessions[&root], [vec![3], vec![2]]);
                Ok((encode(), frames(vec![4])))
            },
        )
        .unwrap();
    assert_eq!(
        begin().sessions(true, cancel).unwrap()[&root],
        [vec![4], vec![3]]
    );
    let committed = fs::read(&manifest).unwrap();
    fs::write(&history, b"truncated").unwrap();
    assert!(begin().sessions(true, cancel).unwrap()[&root].is_empty());
    target
        .check(inputs, true, cancel, |previous, _| {
            assert!(previous[&root].is_empty());
            // This check finishes while the first one is still analyzing.
            target
                .check(inputs, true, cancel, |_, _| {
                    Ok((frames(vec![6]).unwrap(), vec![6]))
                })
                .unwrap()
                .unwrap();
            Ok((frames(vec![5]).unwrap(), vec![5]))
        })
        .unwrap()
        .unwrap();
    // Merge independent body histories, but don't overwrite a newer root.
    target
        .check(inputs, true, cancel, |_, verdict| {
            assert_eq!(verdict, [vec![6]]);
            Ok((Sessions::new(), Vec::new()))
        })
        .unwrap()
        .unwrap();
    let mut app = target
        .begin(
            inputs,
            ProjectAction::Build(ArtifactKind::Application),
            NonZeroUsize::MIN,
            cancel,
        )
        .unwrap();
    assert_eq!(
        app.sessions(true, cancel).unwrap()[&root],
        [vec![5], vec![6]]
    );
    assert_eq!(fs::read(&manifest).unwrap(), committed);

    // An invalid store owner affects this root only. A later independent
    // root still reports its own source error, and rules still succeeds.
    let owner = history.with_file_name(OWNER);
    let original = fs::read(&owner).unwrap();
    fs::copy(manifest.with_file_name(OWNER), &owner).unwrap();
    let report = checking::project_report(
        &ProjectArgs {
            workspace: true,
            incremental: Some(true),
            ..Default::default()
        },
        &workspace,
        None,
        &Request::new(Operation::Check, Default::default()),
    );
    assert!(report.has_diagnostic("KG_INPUT", "owner mismatch"));
    assert!(report.has_diagnostic("E0229", "return type mismatch"));
    assert_eq!(report.summary.incomplete, 1);
    assert_eq!(report.summary.succeeded, 1);
    assert_eq!(report.summary.failed, 1);
    fs::write(owner, original).unwrap();

    // A second workspace still claims the same delivery in the shared target.
    let peer = Target::open(
        &workspace.join("app"),
        Some(workspace.join("target")),
        script,
    )
    .unwrap();
    let mut ticket = peer
        .begin(
            inputs,
            ProjectAction::Build(kind),
            NonZeroUsize::MIN,
            cancel,
        )
        .unwrap();
    ticket.sessions(true, cancel).unwrap();
    let foreign = history_path(&peer);
    let receipt = foreign
        .parent()
        .unwrap()
        .join("claims")
        .join(sessions::NAME);
    let published = ticket
        .commit(next.clone(), encode(), frames(vec![0]), None, cancel)
        .unwrap();
    // Even a well-formed copy from the other workspace is ineligible.
    fs::write(&foreign, saved).unwrap();
    let mut mismatched = peer
        .begin(
            inputs,
            ProjectAction::Build(kind),
            NonZeroUsize::MIN,
            cancel,
        )
        .unwrap();
    assert!(mismatched.sessions(true, cancel).unwrap()[&root].is_empty());
    fs::remove_file(receipt).unwrap();
    fs::write(&foreign, b"unclaimed").unwrap();
    assert_eq!(published.product.path, a.product.path);
    let before_clean = begin();
    target
        .check(inputs, true, cancel, |_, _| {
            // A check that started before clean cannot revive its query frames.
            clean::remove(&target.store, &target.workspace, None, false, cancel).unwrap();
            Ok((frames(vec![10]).unwrap(), Vec::new()))
        })
        .unwrap()
        .unwrap();
    assert!(!manifest.exists());
    assert!(!history.exists());
    assert!(a.product.path.is_file());
    assert!(a.product.dependencies[0].1.is_file());
    clean::remove(&peer.store, &peer.workspace, None, false, cancel).unwrap();
    assert!(!a.product.path.exists());
    assert!(!a.product.dependencies[0].1.exists());
    assert!(
        before_clean
            .commit(next, encode(), frames(vec![9]), None, cancel)
            .is_err()
    );
    assert!(!history.exists());
    assert_eq!(fs::read(foreign).unwrap(), b"unclaimed");
    before.verify(kind, NonZeroUsize::MIN, cancel).unwrap();
    assert_eq!(fs::read(output).unwrap(), before.root);
}
