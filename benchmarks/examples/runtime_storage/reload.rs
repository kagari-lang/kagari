//! Publish a successor while one actor retains the previous lambda.

use super::{changes::Producer, engine, sample};
use kagari::engine::source::{SourceSession, prepare};
use kagari_base::cancellation::CancellationToken;
use kagari_runtime::compact::RuntimeLimits;
use kagari_source::source::SourceFile;
use std::time::Instant;

const SOURCE: &str = include_str!("reload.kgr");
const DRIVER: &str = include_str!("reload_driver.kgr");
const FILE: &str = "reload.kgr";
const ITERATIONS: i32 = 5_000;

pub(super) fn run(check: bool) {
    let count = if check { 7 } else { ITERATIONS };
    let cancel = CancellationToken::default();
    let source = SourceSession::standard(None, &cancel).unwrap();
    let engine = engine(&cancel);
    let lowering = Default::default();
    let authored = format!("{SOURCE}\n{DRIVER}");
    let start = Instant::now();
    let checked = source
        .compile_source(SourceFile::new(FILE, &authored))
        .unwrap();
    let original_check_ns = start.elapsed().as_nanos();
    let start = Instant::now();
    let original = engine
        .link(prepare(&checked, &lowering).unwrap(), &cancel)
        .unwrap()
        .into_shared();
    let original_prepare_link_ns = start.elapsed().as_nanos();
    let start = Instant::now();
    let producer = Producer::new(&checked, &cancel);
    let producer_capture_ns = start.elapsed().as_nanos();

    assert_eq!(SOURCE.matches("value + 1").count(), 1);
    assert_eq!(SOURCE.matches("total + 10").count(), 1);
    let revised = authored
        .replace("value + 1", "value + 2")
        .replace("total + 10", "total + 100");
    let start = Instant::now();
    let candidate = source
        .new_session()
        .compile_source(SourceFile::new(FILE, &revised))
        .unwrap();
    let candidate_check_ns = start.elapsed().as_nanos();
    let start = Instant::now();
    let fresh_program = engine
        .link(prepare(&candidate, &lowering).unwrap(), &cancel)
        .unwrap();
    let candidate_prepare_link_ns = start.elapsed().as_nanos();
    let start = Instant::now();
    let edit = source
        .analyze_source(SourceFile::new(FILE, revised), &cancel)
        .unwrap();
    let (update, _next) = producer.prepare(&original, &edit, &cancel);
    let update_analyze_check_prepare_ns = start.elapsed().as_nanos();

    let previous = count * (count + 1) / 2;
    let expected = count * (count + 3) / 2;
    let mut fresh = fresh_program.runtime(RuntimeLimits::default());
    let fresh_current = fresh_program.bind::<(i32,), i32>("current").unwrap();
    let fresh_retain = fresh_program.bind::<(), ()>("retain").unwrap();
    let fresh_retained = fresh_program.bind::<(i32,), i32>("retained").unwrap();
    assert_eq!(
        fresh
            .call_with_cancel(fresh_retained, (count,), &cancel)
            .unwrap(),
        -1
    );
    fresh.call_with_cancel(fresh_retain, (), &cancel).unwrap();
    assert_eq!(
        fresh
            .call_with_cancel(fresh_retained, (count,), &cancel)
            .unwrap(),
        expected + 100
    );
    sample("reload_current_fresh", count, check, || {
        assert_eq!(
            fresh
                .call_with_cancel(fresh_current, (count,), &cancel)
                .unwrap(),
            expected
        );
        count
    });
    drop(fresh);
    drop(fresh_program);

    let mut actor = original.runtime(RuntimeLimits::default());
    let current = original.bind::<(i32,), i32>("current").unwrap();
    let retain = original.bind::<(), ()>("retain").unwrap();
    let retained = original.bind::<(i32,), i32>("retained").unwrap();
    let release = original.bind::<(), ()>("release").unwrap();
    assert_eq!(
        actor.call_with_cancel(current, (count,), &cancel).unwrap(),
        previous
    );
    actor.call_with_cancel(retain, (), &cancel).unwrap();
    sample("reload_retained_before", count, check, || {
        assert_eq!(
            actor.call_with_cancel(retained, (count,), &cancel).unwrap(),
            previous + 10
        );
        count
    });

    let start = Instant::now();
    original.publish(update).unwrap();
    let publication_ns = start.elapsed().as_nanos();
    sample("reload_current_old_alive", count, check, || {
        assert_eq!(
            actor.call_with_cancel(current, (count,), &cancel).unwrap(),
            expected
        );
        count
    });
    sample("reload_retained_after", count, check, || {
        // The old lambda keeps +10. Its ordinary calls now enter the +2 helper.
        assert_eq!(
            actor.call_with_cancel(retained, (count,), &cancel).unwrap(),
            expected + 10
        );
        count
    });

    actor.call_with_cancel(release, (), &cancel).unwrap();
    assert_eq!(
        actor.call_with_cancel(retained, (count,), &cancel).unwrap(),
        -1
    );
    sample("reload_current_old_released", count, check, || {
        assert_eq!(
            actor.call_with_cancel(current, (count,), &cancel).unwrap(),
            expected
        );
        count
    });
    if !check {
        println!(
            "reload_setup,original_check_ns={original_check_ns},original_prepare_link_ns={original_prepare_link_ns},producer_capture_ns={producer_capture_ns},candidate_check_ns={candidate_check_ns},candidate_prepare_link_ns={candidate_prepare_link_ns},update_analyze_check_prepare_ns={update_analyze_check_prepare_ns},publication_ns={publication_ns}"
        );
    }
}
