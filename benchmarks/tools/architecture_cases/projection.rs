//! Cross a real last-bit callback, refill from the next word in generated
//! code, then invoke every escaped closure after collection.
use kagari::{Engine, JitMode};
use kagari_runtime::compact::{
    gc_stress::Schedule,
    jit::{InvocationEntry, measure_invocation},
};
use std::num::NonZeroU64;

pub(super) fn run() {
    let engine = Engine::builder().with_jit(JitMode::Eager).build().unwrap();
    let bytes = engine.export_bytes(include_str!("h1.kgr")).unwrap();
    let program = engine.load_bytes(&bytes).unwrap();
    let prepare = program.bind::<(u64,), u64>("prepare").unwrap();
    let replace = program.bind::<(u64,), u64>("replace").unwrap();
    let inspect = program.bind::<(u64,), u64>("inspect").unwrap();
    for public in [true, false] {
        let mut actor = program.actor();
        actor.set_public_jit_entries(public);
        assert_eq!(actor.call(prepare, (96,)).unwrap(), 96);
        for start in [1000, 2000, 3000] {
            if start == 3000 {
                actor.set_gc_stress(Schedule::Every(NonZeroU64::MIN));
            }
            let (value, work) = measure_invocation(|| actor.call(replace, (start,)).unwrap());
            let work = work.unwrap();
            println!("PROJECTION public={public} start={start} {work:?}");
            assert_eq!(value, 96);
            assert_eq!(work.first_entry, Some(InvocationEntry::Jit));
            assert_eq!((work.allocations, work.allocated_bytes), (96, 96 * 16));
            if public {
                assert_eq!((work.inline_allocations, work.reservation_calls), (0, 0));
            } else {
                assert!(work.inline_allocations > 0);
                let [reservation, row, claim, publication] = work.projections;
                assert!(row > 0);
                assert_eq!((row, publication), (claim, claim));
                if start != 3000 {
                    // Each 96-slot burst must exhaust at least one word.
                    // A rooted exit alone cannot supply the last-bit hit.
                    assert!(work.reservation_calls > work.reservation_misses);
                    assert!(reservation > 1 && claim >= reservation);
                }
            }
            if start == 3000 {
                let stats = actor.gc_stress_statistics().unwrap();
                assert_eq!((stats.opportunities, stats.completed), (96, 96));
                if !public {
                    assert!(stats.post_trace_hits > 0);
                }
            }
            assert_eq!(actor.call(inspect, (start,)).unwrap(), 96);
        }
    }
}
