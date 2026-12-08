//! Execution-only profiling windows and an independent opcode observation pass.
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::compact::word::{CompactOp, Opcode};
use kagari_runtime::compact::{DebugPoint, DriveStatus, Runtime};
use mlua::{Function, HookTriggers, Lua, VmState};
use std::{
    cell::Cell,
    cmp::Reverse,
    hint::black_box,
    io::{self, Write},
    mem::size_of,
    rc::Rc,
    time::{Duration, Instant},
};

pub(super) fn count_lua(lua: &Lua, entry: &Function, expected: i32) {
    let count = Rc::new(Cell::new(0_u64));
    let observed = count.clone();
    lua.set_hook(HookTriggers::new().every_nth_instruction(1), move |_, _| {
        observed.set(observed.get() + 1);
        Ok(VmState::Continue)
    })
    .unwrap();
    let result = entry.call::<i32>(());
    lua.remove_hook();
    assert_eq!(result.unwrap(), expected);
    println!("LUA_INSTRUCTION_TOTAL,{}", count.get());
}

pub(super) fn run(name: &str, expected: i32, mut run_entry: impl FnMut() -> i32) {
    for _ in 0..3 {
        assert_eq!(black_box(run_entry()), expected);
    }
    println!("PROFILE_LAYOUT,word_bytes={}", size_of::<CompactOp>());
    println!("PROFILE_READY,{name}");
    io::stdout().flush().unwrap();
    let start = Instant::now();
    let mut calls = 0_u64;
    while start.elapsed() < Duration::from_secs(10) {
        assert_eq!(black_box(run_entry()), expected);
        calls += 1;
    }
    let elapsed = start.elapsed();
    println!(
        "PROFILE_DONE,{name},calls={calls},ns={}",
        elapsed.as_nanos()
    );
    io::stdout().flush().unwrap();
}

pub(super) fn count_entry(actor: &mut Runtime, expected: i32) {
    let task = actor.start_entry(&CancellationToken::default()).unwrap();
    let mut counts = [None::<(Opcode, u64)>; 256];
    let mut observer = |point: &mut DebugPoint<'_, '_>| {
        let opcode = point.opcode();
        counts[opcode as usize].get_or_insert((opcode, 0)).1 += 1;
    };
    while let DriveStatus::Runnable = actor.drive_observed(100_000, &mut observer).unwrap() {}
    let result = task.outcome().expect("terminal entry outcome");
    assert_eq!(result.result().unwrap().scalar::<i32>(), Some(expected));
    let mut collected: Vec<_> = counts.into_iter().flatten().collect();
    collected.sort_by_key(|(_, count)| Reverse(*count));
    println!(
        "INSTRUCTION_TOTAL,{}",
        collected.iter().map(|(_, count)| count).sum::<u64>()
    );
    for (opcode, count) in collected {
        println!("INSTRUCTION,{opcode:?},{count}");
    }
}
