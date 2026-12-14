//! Direct host JIT controls for matched and micro workloads.
//! No Kagari compiler or runtime calls. Times include the call and local setup.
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

const CASES: [(&str, i32, i32); 19] = [
    ("arithmetic", 50000, 2398830),
    ("branches", 30000, 775385),
    ("calls", 10000, 8283268),
    ("fibonacci", 20, 6765),
    ("forms_direct", 5000, 569840),
    ("forms_helper", 5000, 569840),
    ("array_i32_rw", 50003, 1366),
    ("calls_inline", 10000, 8283268),
    ("fib_inline", 20, 6765),
    ("float_f64_loop", 50003, 7),
    ("struct_field_flat_rw", 50003, 75009),
    ("struct_field_scalarized", 50003, 75009),
    // One recurrence after eliminating the generic, known interface or
    // private field in forms_concrete_generic, forms_interface and forms_field.
    ("forms_specialized", 5000, 569840),
    ("forms_indirect", 5000, 569840),
    ("interface_poly", 50003, 100005),
    ("interface_poly_scalarized", 50003, 100005),
    ("arithmetic_unsigned", 50000, 2398830),
    ("branches_specialized", 30000, 775385),
    ("calls_specialized", 10000, 8283268),
];

const BUCKETS: usize = 2048;
const ROWS: i32 = 1000;
const _: () = assert!(BUCKETS.is_power_of_two() && BUCKETS * (BUCKETS / 2) < i32::MAX as usize);
const COLLECTIONS: [(&str, i32, i32); 3] = [
    ("vec_expanded_reserved", ROWS, 141985),
    ("map_expanded_full", ROWS, 47995),
    ("map_expanded_clustered", ROWS, 47995),
];
const READERS: [&str; 3] = ["read_first", "read_second", "read_third"];

// Two-word interface surrogate. The call site already has the implementation
// address in place of a managed witness. The receiver has an eight-byte
// header followed by one canonical sign-extended field.
#[repr(C)]
struct Method {
    entry: *const u8,
    receiver: *const [i64; 2],
}

fn compile(opt: &str, overflow_checks: bool) -> (JITModule, HashMap<&'static str, FuncId>) {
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
    for name in ["mix", "step"]
        .into_iter()
        .chain(CASES.map(|case| case.0))
        .chain(READERS)
        .chain(["vec_expanded_reserved", "map_expanded"])
    {
        let mut ctx = module.make_context();
        let sig = &mut ctx.func.signature;
        let pointer = module.target_config().pointer_type();
        sig.params.push(AbiParam::new(if READERS.contains(&name) {
            pointer
        } else {
            I32
        }));
        if name == "map_expanded" {
            sig.params
                .extend([I32, pointer, pointer].map(AbiParam::new));
        } else if matches!(
            name,
            "array_i32_rw"
                | "vec_expanded_reserved"
                | "struct_field_flat_rw"
                | "forms_indirect"
                | "interface_poly"
                | "interface_poly_scalarized"
        ) {
            sig.params.push(AbiParam::new(pointer));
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
        let emit = if overflow_checks {
            kernels::emit::<true>
        } else {
            kernels::emit::<false>
        };
        let out = emit(&mut b, name, &args, target);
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
    match name {
        "float_f64_loop" => return 2 + 5 * (n % 2),
        "vec_expanded_reserved" => return (0..n).map(|i| i % 97 * 3 + 1).sum(),
        "map_expanded_full" | "map_expanded_clustered" => return (0..n).map(|i| i % 97 + 1).sum(),
        "struct_field_flat_rw" | "struct_field_scalarized" => return 5 + 3 * (n / 2) + n % 2,
        "interface_poly" | "interface_poly_scalarized" => {
            return 6 * (n / 3) + [0, 1, 3][(n % 3) as usize];
        }
        _ => {}
    }
    let mut state = if name.starts_with("branches") { 7 } else { 1 };
    let (mut x, mut y) = (0, 1);
    let mut sum = 0;
    for i in 0..n {
        match name {
            "arithmetic" | "arithmetic_unsigned" => sum += i % 97,
            "branches" | "branches_specialized" => {
                state = (state * 17 + 13) % 65521;
                sum += state % if state % 3 == 0 { 97 } else { 31 };
            }
            "forms_helper" | "forms_direct" | "forms_specialized" | "forms_indirect" => {
                state = (state * 3 + 7) % 251;
                sum += state;
            }
            "calls" | "calls_inline" | "calls_specialized" => sum += (i % 97 * 17 + 13) % 65521,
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

// Check exact post-replacement positions, including untouched buckets.
// A correct aggregate checksum alone would miss a change in collision policy.
fn check_table(n: i32, stride: i32, keys: &[i32], values: &[i32]) {
    let mut occupied = [false; BUCKETS];
    for i in 0..n {
        let key = i * stride + 1;
        let home = key as usize % BUCKETS;
        let at = (home..BUCKETS)
            .chain(0..home)
            .find(|&j| !occupied[j])
            .unwrap();
        assert_eq!((keys[at], values[at]), (key, i % 97 + 1));
        occupied[at] = true;
    }
    for (i, used) in occupied.into_iter().enumerate() {
        if !used {
            assert_eq!((keys[i], values[i]), (0, 0));
        }
    }
}

fn main() {
    let mut args = env::args().skip(1);
    let opt = args.next().expect("expected none, speed or speed_and_size");
    assert!(matches!(opt.as_str(), "none" | "speed" | "speed_and_size"));
    let mut check = false;
    let mut overflow_checks = true;
    let mut collections = false;
    let mut reverse = false;
    for arg in args {
        match arg.as_str() {
            "--check" => check = true,
            "--overflow-checks=on" => overflow_checks = true,
            "--overflow-checks=off" => overflow_checks = false,
            "--collections" => collections = true,
            "--reverse" => reverse = true,
            _ => panic!("unknown option {arg}"),
        }
    }
    let mut cases = if collections {
        Vec::new()
    } else {
        CASES.to_vec()
    };
    cases.extend(COLLECTIONS);
    if reverse {
        cases.reverse();
    }
    let start = Instant::now();
    let (module, ids) = compile(&opt, overflow_checks);
    eprintln!(
        "CLIF construction, verification and JIT setup (overflow checks {overflow_checks}): {:?}",
        start.elapsed()
    );
    println!("workload,size,batch,sample,ns,checksum");
    for case in cases {
        let kernel = match case.0 {
            "map_expanded_full" | "map_expanded_clustered" => "map_expanded",
            name => name,
        };
        let ptr = module.get_finalized_function(ids[kernel]);
        // SAFETY: compile declares these host C signatures. All pointers
        // address live, aligned storage or finalized functions of the exact
        // signature. No address escapes its call or outlives the module.
        match kernel {
            "map_expanded" => {
                let f: unsafe extern "C" fn(i32, i32, *mut i32, *mut i32) -> i32 =
                    unsafe { mem::transmute(ptr) };
                let mut keys = [0i32; BUCKETS];
                let mut values = [0i32; BUCKETS];
                let mut run = |n: i32, stride: i32| {
                    assert!(n >= 0 && n as usize <= BUCKETS / 2);
                    assert!((1..=BUCKETS as i32).contains(&stride));
                    keys.fill(0);
                    values.fill(0);
                    unsafe { f(n, stride, keys.as_mut_ptr(), values.as_mut_ptr()) }
                };
                // All keys begin in one bucket at the no-growth limit.
                let limit = (BUCKETS / 2) as i32;
                assert_eq!(run(limit, BUCKETS as i32), oracle(case.0, limit));
                let stride = if case.0 == "map_expanded_full" { 17 } else { 8 };
                measure(case, check, |n| run(n, black_box(stride)));
                check_table(case.1, stride, &keys, &values);
            }
            "vec_expanded_reserved" => {
                let f: unsafe extern "C" fn(i32, *mut i32) -> i32 = unsafe { mem::transmute(ptr) };
                let mut data = [0i32; ROWS as usize];
                measure(case, check, |n| {
                    let data = &mut data[..n as usize];
                    data.fill(0);
                    unsafe { f(n, data.as_mut_ptr()) }
                });
                for (i, value) in data.into_iter().enumerate() {
                    assert_eq!(value, i as i32 % 97 * 3 + 1);
                }
            }
            "array_i32_rw" => {
                let f: unsafe extern "C" fn(i32, *mut i32) -> i32 = unsafe { mem::transmute(ptr) };
                let mut buffer = [0i32; 256];
                measure(case, check, |n| {
                    buffer.fill(0);
                    unsafe { f(n, buffer.as_mut_ptr()) }
                });
            }
            "struct_field_flat_rw" => {
                let f: unsafe extern "C" fn(i32, *mut i64) -> i32 = unsafe { mem::transmute(ptr) };
                measure(case, check, |n| {
                    let mut object = [0i64, 1, 2];
                    unsafe { f(n, object.as_mut_ptr()) }
                });
            }
            "forms_indirect" => {
                let f: unsafe extern "C" fn(i32, *const u8) -> i32 = unsafe { mem::transmute(ptr) };
                let step = module.get_finalized_function(ids["step"]);
                measure(case, check, |n| unsafe { f(n, step) });
            }
            "interface_poly" | "interface_poly_scalarized" => {
                let f: unsafe extern "C" fn(i32, *const Method) -> i32 =
                    unsafe { mem::transmute(ptr) };
                let entries = READERS.map(|name| module.get_finalized_function(ids[name]));
                measure(case, check, |n| {
                    let values = [[0i64, 1], [0, 2], [0, 3]];
                    let methods = [0, 1, 2].map(|i| Method {
                        entry: entries[i],
                        receiver: &values[i],
                    });
                    unsafe { f(n, methods.as_ptr()) }
                });
            }
            _ => {
                let f: unsafe extern "C" fn(i32) -> i32 = unsafe { mem::transmute(ptr) };
                measure(case, check, |n| unsafe { f(n) });
            }
        }
    }
    // SAFETY: all calls have returned and the generated functions are unreachable.
    unsafe { module.free_memory() };
}
