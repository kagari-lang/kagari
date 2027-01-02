//! Native method input staging and receiver lifetime through the public SDK.
#![cfg(feature = "source")]

use std::num::NonZeroU64;

use kagari::{
    Engine, Program, Root, RuntimeErrorKind, RuntimeLimits,
    advanced::{CancellationToken, ConversionLimits, NativeRoot},
};
use kagari_derive::{KagariValue, NativeType};
use kagari_runtime::compact::gc_stress::Schedule;

const LINE_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, NativeType)]
#[kagari(name = "Counter")]
struct Tally {
    total: i32,
}

#[derive(KagariValue)]
#[kagari(value_struct)]
struct Step {
    points: i32,
    count: i32,
}

#[derive(KagariValue)]
struct Ticket {
    label: String,
    points: i32,
}

type Issue = (NativeRoot<Tally>, Root<Ticket>, bool);

fn program() -> kagari::Result<Program> {
    Engine::builder()
        .module("game", |m| {
            m.native_type::<Tally>()?;
            m.value_type::<Step>()?;
            m.value_type::<Ticket>()?;
            m.method(
                "apply",
                |c: &mut Tally,
                 left: &str,
                 credit: i32,
                 name: String,
                 steps: Vec<Step>,
                 debit: i32,
                 ticket: Ticket,
                 right: &str| {
                    assert_eq!((left, name.as_str(), right), ("左", "score", "右"));
                    assert_eq!(ticket.label, "bonus");
                    let [first, second] = steps.as_slice() else {
                        panic!("expected two steps");
                    };
                    c.total += credit * first.points * first.count
                        + debit * second.points * second.count
                        + ticket.points;
                    c.total
                },
            )?;
            m.method(
                "issue",
                |cancel: &CancellationToken,
                 c: &mut Tally,
                 fill: &str,
                 ticket: Ticket,
                 stop: bool| {
                    c.total += ticket.points;
                    if stop {
                        cancel.cancel();
                    }
                    vec![fill.repeat(LINE_BYTES), ticket.label]
                },
            )?;
            m.method("summary", |c: &Tally, label: &str, points: i32| {
                format!("{label} +{points}: {}", c.total)
            })
        })?
        .build()?
        .compile(include_str!("fixtures/sdk/native-inputs.kgr"))
}

#[test]
fn mixed_banks_survive_collection_during_owned_input_decoding() -> kagari::Result<()> {
    type Apply = (
        NativeRoot<Tally>,
        Root<Vec<String>>,
        Root<Vec<Step>>,
        Root<Ticket>,
    );
    let program = program()?;
    let apply = program.bind::<Apply, i32>("apply")?;
    let mut actor = program.actor();
    let counter = actor.root_native(Tally { total: 23 })?;
    let words = actor.root(vec!["左".to_owned(), "score".to_owned(), "右".to_owned()])?;
    let steps = actor.root(vec![
        Step {
            points: 7,
            count: 2,
        },
        Step {
            points: 5,
            count: 3,
        },
    ])?;
    let ticket = actor.root(Ticket {
        label: "bonus".into(),
        points: 7,
    })?;

    // All inputs are already rooted and the result is scalar. Decoding the
    // inline Step array materializes each element after staging the first &str.
    actor.set_gc_stress(Schedule::Every(NonZeroU64::MIN));
    let total = actor.call(apply, (&counter, &words, &steps, &ticket))?;
    assert!(actor.gc_stress_statistics().unwrap().completed > 0);
    assert_eq!(total, 42);
    assert_eq!(actor.read_native(&counter, |c| c.total)?, 42);
    Ok(())
}

#[test]
fn failed_input_skips_mutation_and_failed_output_releases_staged_roots() -> kagari::Result<()> {
    let program = program()?;
    let issue = program.bind::<Issue, String>("issue")?;
    // One large line fits, but a leaked root from the failed output would
    // prevent the retry from allocating another even after a full collection.
    let mut actor = program.actor_with_limits(RuntimeLimits {
        max_heap_bytes: 96 * 1024,
        ..RuntimeLimits::default()
    });
    let counter = actor.root_native(Tally { total: 28 })?;
    let ticket = actor.root(Ticket {
        label: "win".into(),
        points: 7,
    })?;
    let args = (&counter, &ticket, false);
    // First reject the ticket label during method decoding. Then allow the
    // first output line, but not the label in the second array element.
    for (max_string_bytes, expected) in [(2, 28), (LINE_BYTES, 35)] {
        actor = actor.with_conversion_limits(ConversionLimits {
            max_string_bytes,
            ..ConversionLimits::default()
        });
        let error = actor.call(issue, args).unwrap_err();
        assert_eq!(
            error.kind(),
            RuntimeErrorKind::ResourceLimitExceeded,
            "{error}"
        );
        assert_eq!(actor.read_native(&counter, |c| c.total)?, expected);
        actor.collect_idle()?;
    }
    let mut actor = actor.with_conversion_limits(ConversionLimits::default());
    assert_eq!(actor.call(issue, args)?, "win +7: 42");
    assert_eq!(actor.read_native(&counter, |c| c.total)?, 42);
    Ok(())
}

#[cfg(feature = "cancellation")]
#[test]
fn cancellation_preserves_completed_edits_and_allows_retry() -> kagari::Result<()> {
    let program = program()?;
    let issue = program.bind::<Issue, String>("issue")?;
    let mut actor = program.actor();
    let counter = actor.root_native(Tally { total: 10 })?;
    let ticket = actor.root(Ticket {
        label: "paid".into(),
        points: 4,
    })?;
    let cancel = CancellationToken::default();
    let error = actor
        .call_with_cancel(issue, (&counter, &ticket, true), &cancel)
        .unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::Cancelled);
    assert!(cancel.check().is_err());
    assert_eq!(actor.read_native(&counter, |c| c.total)?, 14);

    let args = (&counter, &ticket, false);
    let error = actor.call_with_cancel(issue, args, &cancel).unwrap_err();
    assert_eq!(error.kind(), RuntimeErrorKind::Cancelled);
    assert_eq!(actor.read_native(&counter, |c| c.total)?, 14);
    assert_eq!(actor.call(issue, args)?, "paid +4: 18");
    assert_eq!(actor.read_native(&counter, |c| c.total)?, 18);
    Ok(())
}
