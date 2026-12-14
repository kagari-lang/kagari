//! Direct host JIT control for MatchedRunner. No Kagari compiler or runtime calls.
mod kernels;

use cranelift_codegen::{
    ir::{AbiParam, InstBuilder, types::I32},
    settings::{self, Configurable, Flags},
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{FuncId, Linkage, Module, default_libcall_names};
use cranelift_native::builder as native_builder;
use std::{collections::HashMap, env, hint::black_box, mem, time::Instant};

const CASES: [(&str, i32, i32); 9] = [
    ("arithmetic", 50000, 2398830),
    ("branches", 30000, 775385),
    ("calls", 10000, 8283268),
    ("fibonacci", 20, 6765),
    ("forms_direct", 5000, 569840),
    ("forms_helper", 5000, 569840),
    ("array_i32_rw", 50003, 1366),
    ("calls_inline", 10000, 8283268),
    ("fib_inline", 20, 6765),
];

fn compile(opt: &str) -> (JITModule, HashMap<&'static str, FuncId>) {
    let mut flags = settings::builder();
    flags.set("opt_level", opt).unwrap();
    flags.set("use_colocated_libcalls", "false").unwrap();
    let pic = if cfg!(target_arch = "x86_64") {
        "true"
    } else {
        "false"
    };
    flags.set("is_pic", pic).unwrap();
    let isa = native_builder().unwrap().finish(Flags::new(flags)).unwrap();
    let mut module = JITModule::new(JITBuilder::with_isa(isa, default_libcall_names()));
    let mut ids = HashMap::new();
    for name in ["mix", "step"].into_iter().chain(CASES.map(|case| case.0)) {
        let mut ctx = module.make_context();
        let sig = &mut ctx.func.signature;
        sig.params.push(AbiParam::new(I32));
        if name == "array_i32_rw" {
            sig.params
                .push(AbiParam::new(module.target_config().pointer_type()));
        }
        sig.returns.push(AbiParam::new(I32));
        let id = module.declare_function(name, Linkage::Local, sig).unwrap();
        let callee = match name {
            "calls" => Some(ids["mix"]),
            "forms_helper" => Some(ids["step"]),
            "fibonacci" | "fib_inline" => Some(id),
            _ => None,
        };
        let target = callee.map(|f| module.declare_func_in_func(f, &mut ctx.func));
        let mut fc = FunctionBuilderContext::new();
        let mut b = FunctionBuilder::new(&mut ctx.func, &mut fc);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let args = b.block_params(entry).to_vec();
        let out = kernels::emit(&mut b, name, &args, target);
        b.ins().return_(&[out]);
        b.seal_all_blocks();
        b.finalize(module.target_config());
        ctx.verify(module.isa()).unwrap();
        module.define_function(id, &mut ctx).unwrap();
        ids.insert(name, id);
    }
    module.finalize_definitions().unwrap();
    (module, ids)
}

fn oracle(name: &str, n: i32) -> i32 {
    let mut state = if name == "branches" { 7 } else { 1 };
    let (mut x, mut y) = (0, 1);
    let mut sum = 0;
    for i in 0..n {
        match name {
            "arithmetic" => sum += i % 97,
            "branches" => {
                state = (state * 17 + 13) % 65521;
                sum += state % if state % 3 == 0 { 97 } else { 31 };
            }
            "forms_helper" | "forms_direct" => {
                state = (state * 3 + 7) % 251;
                sum += state;
            }
            "calls" | "calls_inline" => sum += (i % 97 * 17 + 13) % 65521,
            "fibonacci" | "fib_inline" => (x, y) = (y, x + y),
            "array_i32_rw" => {
                sum += match i % 256 {
                    0 => 1,
                    127 => 2,
                    255 => 4,
                    _ => 0,
                }
            }
            _ => unreachable!(),
        }
    }
    sum + x
}

fn measure((name, n, expected): (&str, i32, i32), check: bool, mut run: impl FnMut(i32) -> i32) {
    for input in [0, 1, 2, 3, 7, n / 2, n - 1, n] {
        assert_eq!(run(input), oracle(name, input), "{name}({input})");
    }
    assert_eq!(run(n), expected, "{name}");
    if check {
        return;
    }
    let mut batch = |count: i64| {
        let mut sum = 0i64;
        let start = Instant::now();
        for _ in 0..count {
            sum += i64::from(run(black_box(n)));
        }
        let elapsed = start.elapsed().as_nanos();
        assert_eq!(black_box(sum), i64::from(expected) * count, "{name}");
        (elapsed, sum)
    };
    let mut count = 1;
    while batch(count).0 < 20_000_000 {
        count *= 2;
    }
    for _ in 0..6 {
        batch(count);
    }
    for sample in 0..11 {
        let (elapsed, sum) = batch(count);
        println!("{name},{n},{count},{sample},{elapsed},{sum}");
    }
}

fn main() {
    let mut args = env::args().skip(1);
    let opt = args.next().expect("expected none or speed");
    assert!(matches!(opt.as_str(), "none" | "speed"));
    let mut check = false;
    let mut cases = CASES;
    for arg in args {
        match arg.as_str() {
            "--check" => check = true,
            "--reverse" => cases.reverse(),
            _ => panic!("unknown option {arg}"),
        }
    }
    let start = Instant::now();
    let (module, ids) = compile(&opt);
    eprintln!(
        "CLIF construction, verification and JIT setup: {:?}",
        start.elapsed()
    );
    println!("workload,size,batch,sample,ns,checksum");
    for case in cases {
        let ptr = module.get_finalized_function(ids[case.0]);
        // SAFETY: compile declares host C signatures matching these two cases.
        // Only packed receives the aligned 256-element buffer, which remains
        // live until return. No address escapes the call or outlives the module.
        if case.0 == "array_i32_rw" {
            let f: unsafe extern "C" fn(i32, *mut i32) -> i32 = unsafe { mem::transmute(ptr) };
            let mut buffer = [0i32; 256];
            measure(case, check, |n| {
                buffer.fill(0);
                unsafe { f(n, buffer.as_mut_ptr()) }
            });
        } else {
            let f: unsafe extern "C" fn(i32) -> i32 = unsafe { mem::transmute(ptr) };
            measure(case, check, |n| unsafe { f(n) });
        }
    }
    // SAFETY: all calls have returned and the generated functions are unreachable.
    unsafe { module.free_memory() };
}
