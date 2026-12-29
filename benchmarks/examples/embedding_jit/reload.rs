//! Compare adoption with steady execution and ordinary calls from old code.

use super::{Change, Kernel, N, measure, setup};
use kagari::{
    AsyncFunc, Completion, DriveStatus, Engine, Program, Result, Runtime, Task, TypedFunc,
};
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::compact::{EntryTask, FutureRoot};
use std::time::Instant;

const SOURCE: &str = concat!(
    include_str!("../runtime_storage/reload.kgr"),
    "\n",
    include_str!("../runtime_storage/reload_driver.kgr"),
    "\n",
    include_str!("resume.kgr")
);

type Work = AsyncFunc<(FutureRoot<i32>, i32), i32>;
type Sum = TypedFunc<(i32,), i32>;

struct Suspended {
    parked: Task<i32>,
    wake: Completion<i32>,
    queued: EntryTask,
    cold: FutureRoot<i32>,
    revision: i32,
}

impl Suspended {
    fn start(actor: &mut Runtime, work: Work, revision: i32) -> Result<Self> {
        let (input, wake) = actor.pending::<i32>()?;
        let parked = actor.submit(work, (&input, 11))?;
        let before = actor.jit_entries();
        assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
        assert_eq!(actor.jit_entries() - before, 1);
        assert!(parked.outcome().is_none());

        let cancel = CancellationToken::default();
        let (pending, ready) = actor.pending::<i32>()?;
        let cold = actor.create_future(work, (&pending, 33), &cancel)?;
        assert!(ready.complete(7)?);
        let before = actor.jit_entries();
        // The Future is unclaimed even after its input becomes ready.
        assert_eq!(actor.drive_ready()?, DriveStatus::Waiting);
        let queued = actor.start_entry(&cancel)?;
        assert!(queued.outcome().is_none());
        assert_eq!(actor.jit_entries(), before);
        Ok(Self {
            parked,
            wake,
            queued,
            cold,
            revision,
        })
    }

    fn finish(self, actor: &mut Runtime, label: &str, current: i32, check: bool) -> Result<()> {
        let before = actor.jit_entries();
        if check {
            actor.set_public_jit_entries(true);
            actor.start_backend_observation();
        }
        assert_eq!(
            setup(label, "queued_drive", || actor.drive_ready())?,
            DriveStatus::Waiting
        );
        if check {
            let counts = actor.take_backend_observation().unwrap();
            actor.set_public_jit_entries(false);
            assert_eq!((counts.jit, counts.interpreted, counts.aot), (2, 0, 0));
        }
        assert!(actor.jit_entries() > before);
        let main = self.queued.outcome().unwrap().result().unwrap();
        assert_eq!(
            main.scalar::<i32>(),
            Some(13 + current + self.revision * 300)
        );

        // The two resume bodies stay interpreted. Count their fresh helper entries.
        let expected = |tag, first| (tag + first) * 1000 + tag + 7 + current + self.revision * 100;
        let scope = actor.task_scope();
        let started = scope.spawn(actor, &self.cold)?;
        assert_eq!(started.origin(), self.parked.origin());
        assert!(started.outcome().is_none());
        let before = actor.jit_entries();
        assert_eq!(
            setup(label, "cold_drive", || actor.drive_ready())?,
            DriveStatus::Waiting
        );
        assert_eq!(actor.jit_entries() - before, 2);
        assert_eq!(
            started.outcome().unwrap().result().unwrap(),
            expected(33, current)
        );
        scope.close(actor)?;
        assert!(self.parked.outcome().is_none());

        assert!(self.wake.complete(7)?);
        assert!(self.parked.outcome().is_none());
        let before = actor.jit_entries();
        assert_eq!(
            setup(label, "parked_drive", || actor.drive_ready())?,
            DriveStatus::Idle
        );
        assert_eq!(actor.jit_entries() - before, 1);
        assert_eq!(
            self.parked.outcome().unwrap().result().unwrap(),
            expected(11, self.revision)
        );
        Ok(())
    }
}

fn transition(
    installation: &Program,
    actor: &mut Runtime,
    current: Sum,
    label: &str,
    replacement: &Change,
    expected: i32,
) -> Result<()> {
    let cancel = CancellationToken::default();
    let bytes = setup(label, "encode_patch", || {
        replacement.encode(installation, &cancel)
    });
    let start = Instant::now();
    let update = installation.prepare_patch(&bytes, &replacement.owners, &cancel)?;
    let prepare = start.elapsed().as_nanos();
    let start = Instant::now();
    installation.publish(update)?;
    let publish = start.elapsed().as_nanos();
    let entries = actor.jit_entries();
    let start = Instant::now();
    let first = actor.call(current, (1,))?;
    let adopt = start.elapsed().as_nanos();
    let start = Instant::now();
    let second = actor.call(current, (1,))?;
    let repeat = start.elapsed().as_nanos();
    assert_eq!((first, second), (expected, expected));
    assert!(actor.jit_entries() - entries >= 2);
    eprintln!("{label},prepare_patch,{prepare}");
    eprintln!("{label},publish,{publish}");
    eprintln!("{label},first_call,{adopt}");
    eprintln!("{label},second_call,{repeat}");
    Ok(())
}

fn sums(
    actor: &mut Runtime,
    label: &str,
    function: Sum,
    revision: i32,
    closure_bias: Option<i32>,
    check: bool,
) {
    let phase = if closure_bias.is_some() {
        "closure"
    } else {
        "current"
    };
    for (name, n) in [("entry", 1), ("loop", N)] {
        let kernel = Kernel {
            name,
            n,
            frames: n as u64 + 1 + u64::from(closure_bias.is_some()),
            expected: n * (n - 1) / 2 + n * revision + closure_bias.unwrap_or_default(),
        };
        measure(actor, label, phase, kernel, check, |actor| {
            actor.call(function, (n,)).unwrap()
        });
    }
}

pub(super) fn run(engine: &Engine, check: bool, reverse: bool) -> Result<()> {
    assert_eq!(SOURCE.matches("value + 1").count(), 1);
    assert_eq!(SOURCE.matches("total + 10").count(), 1);
    assert_eq!(SOURCE.matches("helper(reply) + 100").count(), 1);
    assert_eq!(SOURCE.matches("helper(13) + 300").count(), 1);
    let next = SOURCE
        .replace("value + 1", "value + 2")
        .replace("helper(reply) + 100", "helper(reply) + 200")
        .replace("helper(13) + 300", "helper(13) + 600");

    let v1 = setup("install", "export_v1", || engine.export_bytes(SOURCE))?;
    let v2 = setup("install", "export_v2", || engine.export_bytes(&next))?;
    let unrelated = next.replace("helper(13) + 600", "helper(13) + 900");
    let v3 = setup("install", "export_v3", || engine.export_bytes(&unrelated))?;
    let program = setup("install", "load_jit", || engine.load_bytes(&v1))?;
    let changed = ["helper", "work", "main"];
    let v1 = Change::select(&v1, &changed)?;
    let v2 = Change::select(&v2, &changed)?;
    let v3 = Change::select(&v3, &["main"])?;
    assert!(program.overflow_checks());
    let current = program.bind::<(i32,), i32>("current")?;
    let retain = program.bind::<(), ()>("retain")?;
    let retained = program.bind::<(i32,), i32>("retained")?;
    let release = program.bind::<(), ()>("release")?;
    let work = program.bind_async::<(FutureRoot<i32>, i32), i32>("work")?;
    let mut fixed = program.fixed_actor();
    let mut live = program.actor();
    let mut baseline = [("fixed", &mut fixed), ("live", &mut live)];
    if reverse {
        baseline.reverse();
    }
    for (label, actor) in baseline {
        sums(actor, label, current, 1, None, check);
    }

    live.call(retain, ())?;
    let suspended = Suspended::start(&mut live, work, 1)?;
    sums(&mut live, "before", retained, 1, Some(10), check);
    transition(&program, &mut live, current, "once", &v2, 2)?;
    assert_eq!(fixed.call(current, (1,))?, 1);
    drop(fixed);

    let expected = N * (N - 1) / 2 + 2 * N + 10;
    #[cfg(feature = "jit-dump")]
    let initial_entries = live.jit_entries();
    let first = setup("old", "first_retained", || live.call(retained, (N,)))?;
    assert_eq!(first, expected);
    #[cfg(feature = "jit-dump")]
    {
        let initial = live.jit_entries() - initial_entries;
        assert_eq!(initial, N as u64 + 2);
        eprintln!("old,first_entries,{initial}");
        // The diagnostic build counts actual machine
        // entries until only the caller and its retained closure survive.
        let start = Instant::now();
        loop {
            let before = live.jit_entries();
            assert_eq!(live.call(retained, (N,))?, expected);
            let entries = live.jit_entries() - before;
            if entries == 2 {
                eprintln!("old,first_expanded,{}", start.elapsed().as_nanos());
                break;
            }
            assert_eq!(entries, N as u64 + 2);
            assert!(start.elapsed().as_secs() < 20, "no retained expansion");
        }
    }

    let mut fresh = program.actor();
    fresh.call(retain, ())?;
    let matched = Suspended::start(&mut fresh, work, 2)?;
    assert_ne!(
        suspended.parked.origin().image_id,
        matched.parked.origin().image_id
    );
    let mut rows = [
        ("old", &mut live, suspended),
        ("fresh", &mut fresh, matched),
    ];
    if reverse {
        rows.reverse();
    }
    for (label, actor, state) in rows {
        sums(actor, label, current, 2, None, check);
        sums(actor, label, retained, 2, Some(10), check);
        state.finish(actor, label, 2, check)?;
        actor.call(release, ())?;
        assert_eq!(actor.call(retained, (1,))?, -1);
    }
    drop(fresh);
    sums(&mut live, "once", current, 2, None, check);

    // Every update is prepared anew. Reuse the original bound handle and actor.
    for cycle in 0..if check { 2 } else { 14 } {
        let (replacement, expected) = if cycle % 2 == 0 { (&v1, 1) } else { (&v2, 2) };
        transition(
            &program,
            &mut live,
            current,
            &format!("cycle{cycle:02}"),
            replacement,
            expected,
        )?;
    }
    sums(&mut live, "repeated", current, 2, None, check);

    // Change only main. Confirm adoption independently of the unchanged loop.
    transition(&program, &mut live, current, "unrelated", &v3, 2)?;
    sums(&mut live, "unrelated", current, 2, None, check);
    let entry = live.start_entry(&CancellationToken::default())?;
    assert_eq!(live.drive_ready()?, DriveStatus::Idle);
    assert_eq!(
        entry.outcome().unwrap().result().unwrap().scalar::<i32>(),
        Some(915)
    );

    if check {
        // Distinguish selected bodies separately from timing identical handlers.
        live.call(retain, ())?;
        let tagged = SOURCE.replace("total + 10", "total + 20");
        let bytes = engine.export_bytes(&tagged)?;
        let tagged = Change::select(&bytes, &["saved", "helper", "work", "main"])?;
        transition(&program, &mut live, current, "tagged", &tagged, 1)?;
        sums(&mut live, "selected", retained, 1, Some(10), true);
        live.call(release, ())?;
        live.call(retain, ())?;
        sums(&mut live, "created", retained, 1, Some(20), true);
        live.call(release, ())?;
    }
    Ok(())
}
