//! Compare identical stripped endpoints via scripts/hot_reload.py --cases recovery.
use kagari::{
    JitMode, Result, Runtime, TypedFunc,
    engine::{core_engine, with_jit},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{artifact::CompactArtifact, native::jit::project_image};
use kagari_runtime::compact::SharedProgram;
use std::{
    env, fs, thread,
    time::{Duration, Instant},
};

// Use the same requested-byte counter as the other allocation control.
#[path = "architecture_baseline/memory.rs"]
mod memory;

use memory::live_bytes;

#[global_allocator]
static ALLOCATOR: memory::CountingAllocator = memory::CountingAllocator;

type Call = TypedFunc<(), i32>;

fn probe(actor: &mut Runtime, call: Call, expected: i32) -> Result<bool> {
    actor.start_backend_observation();
    let before = actor.jit_entries();
    assert_eq!(actor.call(call, ())?, expected);
    let counts = actor.take_backend_observation().unwrap();
    Ok((
        counts.interpreted,
        counts.jit,
        counts.aot,
        actor.jit_entries() - before,
    ) == (0, 1, 0, 1))
}

fn warm(
    program: &SharedProgram,
    actor: &mut Runtime,
    calls: [Call; 4],
    expected: i32,
) -> Result<()> {
    let start = Instant::now();
    loop {
        let mut native = true;
        for (call, value) in calls.into_iter().zip([20, 20, expected, expected]) {
            native &= probe(actor, call, value)?;
        }
        let Some(stats) = program.tiered_stats() else {
            assert_eq!(actor.jit_entries(), 0);
            return Ok(());
        };
        assert!(
            stats.first_error.is_none() && start.elapsed() < Duration::from_secs(60),
            "{stats:?}"
        );
        if native {
            return Ok(());
        }
        thread::yield_now();
    }
}

fn steady(actor: &mut Runtime, call: Call, expected: i32, per_call: u64) -> Result<(u128, u64)> {
    const N: u64 = 32768;
    let mut samples = [0; 11];
    let entries = actor.jit_entries();
    for ns in &mut samples {
        let start = Instant::now();
        for _ in 0..N {
            assert_eq!(actor.call(call, ())?, expected);
        }
        *ns = start.elapsed().as_nanos();
    }
    samples.sort_unstable();
    let transfers = actor.jit_entries() - entries;
    let calls = N * samples.len() as u64;
    assert_eq!(transfers, calls * per_call);
    Ok((samples[samples.len() / 2] / u128::from(N), transfers))
}

fn handler(
    actor: &mut Runtime,
    saved: Call,
    expected: i32,
    tiered: bool,
) -> Result<(u128, u128, u128, u64, u64)> {
    let start = Instant::now();
    assert_eq!(actor.call(saved, ())?, expected);
    let first = start.elapsed().as_nanos();
    let (per_call, public) = loop {
        actor.start_backend_observation();
        let before = actor.jit_entries();
        assert_eq!(actor.call(saved, ())?, expected);
        let counts = actor.take_backend_observation().unwrap();
        let entries = actor.jit_entries() - before;
        if !tiered {
            assert_eq!(entries, 0);
            break (0, 0);
        }
        if counts.interpreted == 0 && counts.jit > 0 && counts.aot == 0 && entries == 2 {
            break (entries, counts.jit);
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{counts:?} physical={entries}"
        );
        thread::yield_now();
    };
    let ready = start.elapsed().as_nanos();
    let (ns, _) = steady(actor, saved, expected, per_call)?;
    actor.start_backend_observation();
    let before = actor.jit_entries();
    assert_eq!(actor.call(saved, ())?, expected);
    let after = actor.take_backend_observation().unwrap();
    assert_eq!(actor.jit_entries() - before, per_call);
    assert_eq!(after.jit, public);
    if tiered {
        assert_eq!((after.interpreted, after.aot), (0, 0));
    }
    Ok((first, ready, ns, per_call, public))
}

fn projection() -> Result<()> {
    let cancel = CancellationToken::default();
    let (initial, source) =
        CompactArtifact::from_bytes(&fs::read("final.kbc")?, &cancel)?.into_parts();
    assert!(source.is_none());
    let before = live_bytes();
    let projected = project_image(&initial, &cancel).unwrap();
    let delta = live_bytes() - before;
    println!(
        "projected={} projection_bytes={delta}",
        projected.iter().flatten().count()
    );
    Ok(())
}

fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let tiered = match args.next().as_deref() {
        Some("project") => return projection(),
        Some("tiered") => true,
        Some("vm") => false,
        _ => panic!("expected tiered or vm"),
    };
    let count: usize = args.next().unwrap().parse().unwrap();
    assert!(count > 1);
    let edits: usize = args.next().unwrap().parse().unwrap();
    let cancel = CancellationToken::default();
    let engine = core_engine(&cancel)?;
    let engine = if tiered {
        with_jit(engine, JitMode::Tiered).unwrap()
    } else {
        engine
    };
    let mut patches = [
        fs::read("before.patch")?,
        fs::read("after.patch")?,
        fs::read("final.patch")?,
    ];
    let bytes = fs::read(if edits == 0 {
        "final.kbc"
    } else {
        "before.kbc"
    })?;
    let base_heap = live_bytes();
    let load = Instant::now();
    let (initial, source) = CompactArtifact::from_bytes(&bytes, &cancel)?.into_parts();
    assert!(source.is_none());
    let graph = initial.program();
    let owners = [graph.modules[graph.root.index()].identity.clone()].into();
    let program = engine.link(initial, &cancel)?.into_shared();
    let load_ns = load.elapsed().as_nanos();
    let linked = live_bytes() - base_heap;
    let low = program.bind("low")?;
    let high = program.bind("high")?;
    let calls = [
        low,
        program.bind("f000000")?,
        high,
        program.bind(&format!("f{:06}", count - 1))?,
    ];
    let mut actor = program.runtime(Default::default());
    let initial = if edits == 0 { 24 } else { 22 };
    let start = Instant::now();
    assert_eq!(actor.call(high, ())?, initial);
    let cold_ns = start.elapsed().as_nanos();
    let saved = program.bind::<(), i32>("saved")?;
    let save = program.bind::<(i32,), ()>("save")?;
    actor.call(save, (22,))?;

    warm(&program, &mut actor, calls, initial)?;
    let initial_ready_ns = start.elapsed().as_nanos();
    let pre_handler = handler(&mut actor, saved, initial + 22, tiered)?;
    let (before_ns, pre_entries) = steady(&mut actor, high, initial, u64::from(tiered))?;
    let before = live_bytes() - base_heap;
    let mut first_ns = 0;
    let mut first_entries = 0;
    let mut recover_ns = 0;
    for round in 1..=edits {
        let index = if round == edits { 2 } else { round % 2 };
        let patch = &mut patches[index];
        let base = program.patch_base();
        patch[..32].copy_from_slice(&base.directory()?.predecessor());
        let draft = base.prepare_bytes(patch, &owners, &cancel)?;
        program.publish(draft)?;
        let entries = actor.jit_entries();
        let start = Instant::now();
        assert_eq!(actor.call(high, ())?, [22, 23, 24][index]);
        first_ns = start.elapsed().as_nanos();
        first_entries = actor.jit_entries() - entries;
        assert_eq!(probe(&mut actor, low, 20)?, tiered);
        if round == edits {
            warm(&program, &mut actor, calls, 24)?;
            recover_ns = start.elapsed().as_nanos();
        }
    }
    let (after_ns, post_entries) = steady(&mut actor, high, 24, u64::from(tiered))?;
    let old = handler(&mut actor, saved, 46, tiered)?;
    let retained = live_bytes() - base_heap;
    let stats = program.tiered_stats();
    let mut peers = Vec::with_capacity(15);
    for _ in 0..15 {
        let mut peer = program.runtime(Default::default());
        assert_eq!(probe(&mut peer, high, 24)?, tiered);
        assert_eq!(probe(&mut peer, low, 20)?, tiered);
        peers.push(peer);
    }
    assert_eq!(program.tiered_stats(), stats);
    let shared = live_bytes() - base_heap;
    let stats = stats.unwrap_or_default();
    // One actor can still have a live binding under the old generation's
    // short tag. Measure that case separately from a clean final heap.
    peers[0].call(save, (22,))?;
    let fresh = handler(&mut peers[0], saved, 46, tiered)?;
    actor.call(save, (22,))?;
    let mixed = handler(&mut actor, saved, 46, tiered)?;
    // Distinguish a successful overwrite from a no-op on equal captures.
    actor.call(save, (23,))?;
    assert_eq!(actor.call(saved, ())?, 47);
    println!("handlers pre={pre_handler:?} old={old:?} fresh={fresh:?} mixed={mixed:?}");
    println!(
        "tiered={tiered} edits={edits} load_ns={load_ns} cold_ns={cold_ns} initial_ready_ns={initial_ready_ns} before_ns={before_ns} first_ns={first_ns} first_entries={first_entries} recover_ns={recover_ns} after_ns={after_ns} pre_entries={pre_entries} post_entries={post_entries} linked={linked} before={before} retained={retained} shared={shared} batches={} entries={} detached={} text={} tables={} dependencies={}",
        stats.batches,
        stats.entries,
        stats.detached_entries,
        stats.code_bytes,
        stats.table_bytes,
        stats.dependency_bytes
    );
    Ok(())
}
