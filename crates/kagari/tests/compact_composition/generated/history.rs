//! A small state model for current calls and retained bodies across publication.
use super::{CancellationToken, Rng, Scenario, load, package, save};
use crate::{
    patch::bodies,
    stripped::{build, engines},
};
use kagari::engine::{core_engine, source::SourceSession};
use kagari_bytecode::{
    edit::rewrite,
    patch::Error as BytecodeError,
    program::contract::BodyRole,
    verify::{Rule, VerifyError},
    word::Operands,
};
use kagari_runtime::compact::{DriveStatus, patch::Error as PatchError};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
pub(super) enum Action {
    Save(i8),
    Create(i8),
    Resume,
    Bump(i8),
    Publish,
    Reject,
}

pub(super) fn generate(rng: &mut Rng) -> Scenario {
    let mut steps = vec![
        Action::Save(rng.i8(..)),
        Action::Create(rng.i8(..)),
        Action::Bump(rng.i8(..)),
        Action::Reject,
        Action::Publish,
        Action::Resume,
    ];
    for _ in 0..rng.u8(3..=10) {
        let action = match rng.u8(0..6) {
            0 => Action::Save(rng.i8(..)),
            1 => Action::Create(rng.i8(..)),
            2 => Action::Resume,
            3 => Action::Bump(rng.i8(..)),
            4 => Action::Publish,
            _ => Action::Reject,
        };
        steps.insert(usize::from(rng.u8(0..=steps.len() as u8)), action);
    }
    Scenario::Reload { steps }
}

pub(super) struct Versions {
    compatible: [Vec<u8>; 3],
    selected: Vec<usize>,
}

pub(super) fn versions(cancel: &CancellationToken) -> Versions {
    let session = SourceSession::core(None, cancel).unwrap();
    let artifact = build(
        &session,
        "memory:///history.kgr",
        include_str!("../../fixtures/embedding/reload/generated-history.kgr"),
    );
    let input = artifact.program().program();
    let compatible = [1, 2, 3].map(|version| {
        let mut draft = input.clone();
        let mut markers = [0, 0];
        for body in &mut draft.functions {
            rewrite(body, cancel, |mut op| {
                if let Operands::Imm { imm, .. } = &mut op.operands {
                    match *imm {
                        1000 => {
                            markers[0] += 1;
                            *imm *= version;
                        }
                        11 => {
                            markers[1] += 1;
                            *imm *= version;
                        }
                        _ => {}
                    }
                }
                vec![(op.opcode, op.operands)]
            })
            .unwrap();
        }
        assert_eq!(markers, [2, 1]);
        package(draft, false, cancel)
    });
    let selected = input
        .functions
        .iter()
        .enumerate()
        .filter_map(|(i, f)| {
            let changed = matches!(
                f.identity.declaration.name(),
                Some("current" | "work" | "save")
            ) || matches!(f.role, BodyRole::Captured | BodyRole::Resume);
            changed.then_some(i)
        })
        .collect();
    Versions {
        compatible,
        selected,
    }
}

pub(super) fn check(images: &Versions, steps: &[Action], cancel: &CancellationToken) {
    assert!(steps.len() <= 16);
    for (i, image) in images.compatible.iter().enumerate() {
        save(&format!("version-{}.kbc", i + 1), image);
    }
    for (engine, jit) in engines(|| core_engine(cancel).unwrap()) {
        let shared = engine
            .link(load(&images.compatible[0], cancel), cancel)
            .unwrap()
            .into_shared();
        let mut actor = shared.runtime(Default::default());
        let current = shared.bind::<(), i32>("current").unwrap();
        let capture = shared.bind::<(i32,), ()>("save").unwrap();
        let saved = shared.bind::<(), i32>("saved").unwrap();
        let bump = shared.bind::<(i32,), i32>("bump").unwrap();
        let work = shared.bind_async::<(i32,), i32>("work").unwrap();
        let mut version = 1;
        let mut total = 0;
        let mut closure = None;
        let mut pending = vec![];
        // Draining also observes Futures whose explicit Resume was removed during reduction.
        let mut actions = steps.iter().copied();
        while let Some(action) = actions
            .next()
            .or_else(|| (!pending.is_empty()).then_some(Action::Resume))
        {
            eprintln!("KAGARI-CHECK reload jit={jit} action={action:?} version={version}");
            match action {
                Action::Save(x) => {
                    actor.call(capture, (i32::from(x),)).unwrap();
                    closure = Some(version * 1000 + i32::from(x));
                }
                Action::Bump(x) => {
                    total += i32::from(x);
                    assert_eq!(actor.call(bump, (i32::from(x),)).unwrap(), total);
                }
                Action::Create(x) => {
                    let future = actor.create_future(work, (i32::from(x),), cancel).unwrap();
                    pending.push((future, version * 1000 + i32::from(x)));
                }
                Action::Resume => {
                    let Some((future, base)) = pending.pop() else {
                        continue;
                    };
                    let scope = actor.task_scope();
                    let task = scope.spawn(&mut actor, &future).unwrap();
                    assert!(task.outcome().is_none());
                    assert_eq!(actor.drive_ready().unwrap(), DriveStatus::Idle);
                    let result = task.outcome().unwrap().result().unwrap();
                    eprintln!("future={result} expected={}", base + 11 * version);
                    assert_eq!(result, base + 11 * version);
                    scope.close(&mut actor).unwrap();
                }
                Action::Publish | Action::Reject => {
                    let next = version % 3 + 1;
                    let product = load(&images.compatible[next as usize - 1], cancel);
                    let (patch, mut owners) = bodies(product.program(), &images.selected, cancel);
                    let bytes = patch
                        .encode(shared.patch_predecessor().unwrap(), cancel)
                        .unwrap();
                    if matches!(action, Action::Reject) {
                        owners.clear();
                    }
                    let change = shared.patch_base().prepare_bytes(&bytes, &owners, cancel);
                    if matches!(action, Action::Reject) {
                        let err = change.err().unwrap();
                        assert!(
                            matches!(
                                err,
                                PatchError::Patch(BytecodeError::Verify(
                                    VerifyError::InvalidProduct {
                                        rule: Rule::Link,
                                        reason: "unauthorized function owner",
                                        ..
                                    }
                                ))
                            ),
                            "{err:?}"
                        );
                    } else {
                        shared.publish(change.unwrap()).unwrap();
                        version = next;
                    }
                }
            }
            let before = actor.jit_entries();
            let observed = actor.call(current, ()).unwrap();
            let native = actor.jit_entries() > before;
            let stored = actor.call(bump, (0,)).unwrap();
            let captured = actor.call(saved, ()).unwrap();
            let wanted = closure.map_or(-1, |base| base + version * 11);
            eprintln!(
                "native={native} current={observed} expected={} total={stored}/{total} closure={captured}/{wanted}",
                version * 11
            );
            assert_eq!(native, jit);
            assert_eq!(observed, 11 * version);
            assert_eq!(stored, total);
            assert_eq!(captured, wanted);
        }
        assert!(pending.is_empty());
    }
}
