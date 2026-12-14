//! Matched finite arithmetic/bit/conversion workloads across every numeric type.
use crate::{Options, benchmark_sdk, compile_artifact, verify_artifact};
use kagari_base::cancellation::CancellationToken;
use kagari_source::source::SourceFile;
use mlua::{Function, Lua};
use std::{hint::black_box, time::Instant};

const TYPES: &[&str] = &[
    "i8", "i16", "i32", "i64", "u8", "u16", "u32", "u64", "f32", "f64",
];
const N: i32 = 20_000;

fn source(ty: &str) -> String {
    let float = ty.starts_with('f');
    let literal = if float { ".0" } else { "" };
    let bits = if float {
        String::new()
    } else {
        format!("state = ((state ^ 5{ty}) << 1u32) >> 1u32;")
    };
    format!("fn numeric_{ty}(n: i32) -> i32 {{
        var state: {ty} = 1{literal}{ty};
        var sum = 0;
        var i = 0;
        while i < n {{
            state = (((state + 7{literal}{ty}) * 2{literal}{ty}) / 2{literal}{ty}) % 31{literal}{ty};
            {bits}
            sum += state as i32;
            i += 1;
        }}
        sum
    }}
    pub fn main_{ty}() -> i32 {{ numeric_{ty}({N}) }}")
}

fn expected(float: bool) -> i32 {
    let mut state = 1;
    let mut sum = 0;
    for _ in 0..N {
        state = (state + 7) % 31;
        if !float {
            state ^= 5;
        }
        sum += state;
    }
    sum
}

pub(super) fn run(options: &Options) {
    let mut types = TYPES.to_vec();
    if options.reverse {
        types.reverse();
    }
    let text = types
        .iter()
        .map(|ty| source(ty))
        .collect::<Vec<_>>()
        .join("\n");
    let (sdk, engine) = benchmark_sdk();
    let cancel = CancellationToken::default();
    let start = Instant::now();
    let artifact = compile_artifact(
        &sdk,
        SourceFile::new("numeric_matrix.kgr", text),
        options.overflow_checks,
        &cancel,
    );
    eprintln!(
        "numeric source_to_artifact_ns={}",
        start.elapsed().as_nanos()
    );
    let start = Instant::now();
    let verified = verify_artifact(&artifact, &cancel);
    eprintln!("numeric artifact_prepare_ns={}", start.elapsed().as_nanos());
    let program = engine.link(verified, &cancel).expect("numeric link");
    let mut runtime = program.runtime(Default::default());
    let lua = Lua::new();
    for ty in types {
        let float = ty.starts_with('f');
        let division = if float { "/" } else { "//" };
        let bits = if float {
            ""
        } else {
            "state = ((state ~ 5) << 1) >> 1"
        };
        let entry: Function = lua
            .load(format!(
                "local function run(n)
            local state, sum = 1, 0
            for i = 1, n do
                state = (((state + 7) * 2) {division} 2) % 31
                {bits}
                sum = sum + state
            end
            return sum
        end
        return function() return run({N}) end"
            ))
            .eval()
            .expect("numeric Lua compilation");
        let name = format!("numeric_{ty}");
        let entry_name = format!("main_{ty}");
        let function = program.bind::<(), i32>(&entry_name).expect("numeric entry");
        let reference = expected(float);
        let mut run = |engine: &str| {
            if engine == "lua54" {
                return entry.call::<i32>(()).expect("numeric Lua execution");
            }
            runtime
                .call_with_cancel(function, (), &cancel)
                .expect("numeric execution")
        };
        for _ in 0..options.warmups {
            for engine in ["kagari_vm", "lua54"] {
                assert_eq!(run(engine), reference);
            }
        }
        for sample in 0..options.samples {
            let mut engines = ["kagari_vm", "lua54"];
            if (sample % 2 == 1) != options.reverse {
                engines.reverse();
            }
            for engine in engines {
                let start = Instant::now();
                let value = black_box(run(engine));
                let elapsed = start.elapsed().as_nanos();
                assert_eq!(value, reference, "{ty}/{engine}");
                println!("execute,{name},{engine},{N},1,{sample},{elapsed},{value}");
            }
        }
    }
}
