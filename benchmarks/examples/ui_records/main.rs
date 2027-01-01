//! BX03.1 producer control. Uses ordinary value arrays, no record adapter.
use std::{
    env,
    error::Error,
    fs,
    mem::{align_of, offset_of, size_of},
    result,
    time::Instant,
};

use kagari::{
    ArrayRoot, Engine, JitMode, Program,
    engine::source::{SourceSession, prepare},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{artifact::CompactArtifact, verify::VerifiedCompactProgram};
use kagari_exec::heap::ArrayKind;
#[cfg(feature = "jit-dump")]
use kagari_runtime::compact::jit::measure_invocation;
use kagari_source::source::SourceFile;

const SOURCE: &str = include_str!("queue.kgr");
type Result<T> = result::Result<T, Box<dyn Error>>;

// Independent Rust row. Never cast the heap or depend on its header layout.
#[repr(C)]
struct Row {
    kind: i32,
    id: i32,
    w: i32,
    h: i32,
    gap: i32,
    flags: i32,
    bg: i32,
    fg: i32,
    border: i32,
    radius: i32,
    px: i32,
    py: i32,
    size: i32,
    weight: i32,
    start: i32,
    length: i32,
    end: i32,
}

fn check_layout(program: &VerifiedCompactProgram) {
    let mut candidates = program
        .program()
        .modules
        .iter()
        .flat_map(|m| &m.layouts)
        .filter_map(|l| l.structure())
        .filter(|r| r.name() == Some("UiNode"));
    let row = candidates.next().unwrap();
    assert!(row.is_value && row.arguments.is_empty() && candidates.next().is_none());
    let plan = program
        .storage_layouts()
        .product_for(&row.application())
        .unwrap();
    assert_eq!(
        (plan.stride(), plan.alignment()),
        (size_of::<Row>(), align_of::<Row>())
    );
    macro_rules! fields {
        ($($name:ident),*) => { [$( (stringify!($name),offset_of!(Row,$name)) ),*] };
    }
    let expected = fields!(
        kind, id, w, h, gap, flags, bg, fg, border, radius, px, py, size, weight, start, length,
        end
    );
    let actual = plan.scalar_fields().unwrap();
    assert_eq!(actual.len(), expected.len());
    assert_eq!(row.fields.len(), expected.len());
    for ((logical, physical), (name, offset)) in row.fields.iter().zip(actual).zip(expected) {
        assert_eq!(logical.name, name);
        assert!(!logical.mutable);
        assert_eq!(physical, (offset, ArrayKind::I32));
    }
}

fn reference(first: i32, count: i32) -> (Vec<i32>, String) {
    let mut words = vec![
        1,
        0,
        -1,
        0,
        2,
        0,
        0x0c1120,
        0xe6ebff,
        -1,
        10,
        8,
        8,
        14,
        400,
        0,
        0,
        1 + count * 8,
    ];
    let mut text = String::new();
    for i in first..first + count {
        let job = i + 1;
        let load = (job * 71 + job / 7) % 101;
        let (color, state) = match load {
            90.. => (0xff7d8a, "Critical"),
            65.. => (0xf7c55d, "Active"),
            _ => (0x62ebc1, "Ready"),
        };
        let bg = if i % 2 == 0 { 0x131b30 } else { 0x10172a };
        let zone = ["East", "West", "South"][i as usize % 3];
        let base = words.len() as i32 / 17;
        let mut emit = |kind, w, h, gap, bg, fg, r, x, y, weight, content: &str, end| {
            words.extend([
                kind,
                0,
                w,
                h,
                gap,
                0,
                bg,
                fg,
                -1,
                r,
                x,
                y,
                if kind == 2 { 13 } else { 14 },
                weight,
                text.len() as i32,
                content.len() as i32,
                base + end,
            ]);
            text.push_str(content);
        };
        emit(0, -1, 32, 10, bg, 0xe6ebff, 6, 12, 6, 400, "", 8);
        emit(0, 8, 8, 0, color, -1, 4, 0, 0, 400, "", 2);
        emit(
            2,
            130,
            0,
            0,
            -1,
            0xe6ebff,
            0,
            0,
            0,
            600,
            &format!("JOB-{job}"),
            3,
        );
        emit(2, 72, 0, 0, -1, 0x9caecd, 0, 0, 0, 400, zone, 4);
        emit(0, 202, 6, 0, 0x232f49, -1, 3, 0, 0, 400, "", 6);
        emit(0, load * 2 + 2, 6, 0, color, -1, 3, 0, 0, 400, "", 6);
        emit(2, 48, 0, 0, -1, color, 0, 0, 0, 600, &format!("{load}%"), 7);
        emit(2, 72, 0, 0, -1, color, 0, 0, 0, 500, state, 8);
    }
    (words, text)
}

fn sample<T>(label: &str, run: impl FnOnce() -> T) -> T {
    #[cfg(feature = "jit-dump")]
    {
        let (value, work) = measure_invocation(run);
        let work = work.unwrap();
        println!(
            "{label} objects={} bytes={} collections={} helpers={} native_calls={}",
            work.allocations,
            work.allocated_bytes,
            work.collections,
            work.helpers,
            work.native_calls
        );
        value
    }
    #[cfg(not(feature = "jit-dump"))]
    {
        let start = Instant::now();
        let value = run();
        println!("{label} us={:.1}", start.elapsed().as_secs_f64() * 1e6);
        value
    }
}

fn compare(program: &Program, jit: bool, count: i32, reverse: bool) -> Result<()> {
    let reserve = program.bind::<(u64, bool), ()>("reserve")?;
    let produce = program.bind::<(i32, i32, bool, bool, bool), i32>("produce")?;
    let inspect = program.bind::<(bool,), ArrayRoot<i32>>("inspect")?;
    let text = program.bind::<(), ArrayRoot<u8>>("text")?;
    let nodes = count * 8 + 1;
    let label = format!("{} nodes={nodes}", if jit { "jit" } else { "vm" });
    let mut cases = [(false, false), (true, false), (false, true), (true, true)];
    if reverse {
        cases.reverse();
    }
    for (backfill, copy) in cases {
        let title = format!("{label} backfill={backfill} utf8={copy}");
        // Inspecting a wide value array can allocate. Isolate its lifetime
        // from all subsequent samples, including the next treatment.
        let mut actors = [program.actor(), program.actor()];
        for (index, actor) in actors.iter_mut().enumerate() {
            let typed = index == 1;
            sample(&format!("{title} typed={typed} reserve"), || {
                actor.call(reserve, (nodes as u64, typed))
            })?;
        }
        let mut times = [Vec::new(), Vec::new()];
        const WARMUPS: i32 = 3;
        let steps = WARMUPS + if cfg!(feature = "jit-dump") { 1 } else { 11 };
        for step in 0..steps {
            let first = step * 71;
            let (expected, bytes) = reference(first, count);
            for j in 0..2 {
                let index = (step as usize + j + usize::from(reverse)) % 2;
                let actor = &mut actors[index];
                let typed = index == 1;
                let args = (first, count, typed, backfill, copy);
                if step == 0 {
                    actor.start_backend_observation();
                }
                let length = if step < WARMUPS {
                    actor.call(produce, args)?
                } else if cfg!(feature = "jit-dump") {
                    sample(&format!("{title} typed={typed}"), || {
                        actor.call(produce, args)
                    })?
                } else {
                    let start = Instant::now();
                    let length = actor.call(produce, args)?;
                    times[index].push(start.elapsed().as_nanos());
                    length
                };
                if step == 0 {
                    let entries = actor.take_backend_observation().unwrap();
                    assert_eq!(entries.jit > 0, jit);
                    assert!(entries.jit + entries.interpreted > 0);
                }
                assert_eq!(length as usize, bytes.len());
            }
            if step + 1 == steps {
                for (index, actor) in actors.iter_mut().enumerate() {
                    let result = actor.call(inspect, (index == 1,))?;
                    assert_eq!(actor.array_slice(&result)?, expected);
                    if copy {
                        let payload = actor.call(text, ())?;
                        assert_eq!(
                            &actor.array_slice(&payload)?[..bytes.len()],
                            bytes.as_bytes()
                        );
                    }
                }
            }
        }
        for (index, values) in times.iter_mut().enumerate() {
            if !values.is_empty() {
                values.sort_unstable();
                println!(
                    "{title} typed={} p50_us={:.1} min_us={:.1} max_us={:.1}",
                    index == 1,
                    values[values.len() / 2] as f64 / 1000.,
                    values[0] as f64 / 1000.,
                    values[values.len() - 1] as f64 / 1000.
                );
            }
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let cancel = CancellationToken::default();
    let checked = SourceSession::core(None, &cancel)?
        .compile_source(SourceFile::new("memory:///queue.kgr", SOURCE))?;
    check_layout(&prepare(&checked, &Default::default())?);
    let engine = Engine::builder().build()?;
    let start = Instant::now();
    let bytes = engine.export_bytes(SOURCE)?;
    println!("export_ms={:.1}", start.elapsed().as_secs_f64() * 1000.);
    let (verified, attachment) = CompactArtifact::from_bytes(&bytes, &cancel)?.into_parts();
    assert!(attachment.is_none());
    check_layout(&verified);
    println!(
        "source + stripped layouts matched, stride={} align={}",
        size_of::<Row>(),
        align_of::<Row>()
    );
    let reverse = env::args_os().any(|arg| arg == "--reverse");
    if let Some(path) = env::var_os("UI_RECORDS_KBC") {
        fs::write(path, &bytes)?;
    }
    let mut engines = [
        (engine, false),
        (Engine::builder().with_jit(JitMode::Eager).build()?, true),
    ];
    let mut sizes = [64, 1250];
    if reverse {
        engines.reverse();
        sizes.reverse();
    }
    for (engine, jit) in engines {
        let start = Instant::now();
        let program = engine.load_bytes(&bytes)?;
        println!(
            "load jit={jit} ms={:.1}",
            start.elapsed().as_secs_f64() * 1000.
        );
        for count in sizes {
            compare(&program, jit, count, reverse)?;
        }
    }
    Ok(())
}
