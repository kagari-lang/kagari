//! Direct host JIT controls for matched and micro workloads.
//! No Kagari compiler or runtime calls. Times include the call and local setup.
mod captures;
mod cell;
mod choice;
mod dynamic;
mod groups;
mod history;
mod joined;
mod kernels;
mod keys;
mod packed;
mod pressure;
mod terrain;

use self::{groups::Workload, packed::Storage, terrain::Mode as TerrainMode};
use cranelift_codegen::{
    ir::{AbiParam, FuncRef, Type, Value, types::I32},
    settings::{self, Configurable, Flags},
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{FuncId, Linkage, Module, default_libcall_names};
use cranelift_native::builder as native_builder;
#[cfg(feature = "jit-dump")]
use kagari_codegen_cranelift::dump::Recording;
use kagari_exec::heap::{self, ArrayKind};
use std::{collections::HashMap, env, hint::black_box, mem, ptr, time::Instant};

const CASES: [(&str, i32, i32); 67] = [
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
    ("array_i32_rw_proven", 50003, 1366),
    ("switch_dispatch", 50003, 712529),
    ("switch_call", 50003, 712529),
    ("switch_dispatch_table", 50003, 712529),
    ("switch_call_table", 50003, 712529),
    ("nested_loop", 3127, 1149080),
    ("array_ref_rw", 50003, 13),
    ("struct_field_rw", 50003, 75009),
    ("arithmetic_unsigned_bounded", 50000, 2398830),
    ("branches_specialized_bounded", 30000, 775385),
    ("calls_specialized_bounded", 10000, 8283268),
    ("forms_specialized_bounded", 5000, 569840),
    ("fib_inline_bounded", 20, 6765),
    ("fib_depth_3_bounded", 20, 6765),
    ("fib_depth_4_bounded", 20, 6765),
    ("fib_depth_5_bounded", 20, 6765),
    ("fib_depth_6_bounded", 20, 6765),
    ("switch_call_bounded", 50003, 712529),
    ("switch_dispatch_bounded", 50003, 712529),
    ("nested_loop_bounded", 3127, 1149080),
    ("delta_call", 50003, 99614),
    ("delta_call_bounded", 50003, 99614),
    ("delta_flat", 50003, 99614),
    ("delta_flat_bounded", 50003, 99614),
    ("delta_scalarized", 50003, 99614),
    ("delta_scalarized_bounded", 50003, 99614),
    ("delta_pair", 50003, 93363),
    ("delta_pair_bounded", 50003, 93363),
    ("delta_pair_flat", 50003, 93363),
    ("delta_pair_flat_bounded", 50003, 93363),
    ("delta_pair_scalarized", 50003, 93363),
    ("delta_pair_scalarized_bounded", 50003, 93363),
    ("delta_window", 50003, 320410),
    ("delta_window_bounded", 50003, 320410),
    ("delta_window_flat", 50003, 320410),
    ("delta_window_flat_bounded", 50003, 320410),
    ("delta_window_scalarized", 50003, 320410),
    ("delta_window_scalarized_bounded", 50003, 320410),
    ("branches_divisible", 30000, 775385),
    ("branches_divisible_bounded", 30000, 775385),
    ("palette_call", 50003, 1250128678),
    ("palette_call_bounded", 50003, 1250128678),
    ("palette_call_switch", 50003, 1250128678),
    ("palette_call_switch_bounded", 50003, 1250128678),
    ("palette_flat", 50003, 1250128678),
    ("palette_flat_bounded", 50003, 1250128678),
    ("palette_flat_switch", 50003, 1250128678),
    ("palette_flat_switch_bounded", 50003, 1250128678),
];

// The private bounded entries are called only with 0..=n. The original
// checked entries remain independently timed. The bounds cover every
// intermediate, including the two helper arguments on the switch edge.
fn checked_domain(name: &str, n: i32) -> &str {
    let Some(kernel) = name.strip_suffix("_bounded") else {
        return name;
    };
    let max = match kernel {
        "arithmetic_unsigned" | "branches_specialized" | "branches_divisible" => i32::MAX / 96,
        "calls_specialized" => i32::MAX / (96 * 17 + 13),
        "forms_specialized" => i32::MAX / 250,
        "switch_call" | "switch_dispatch" => i32::MAX / 29,
        // i XOR a palette byte is at most i + 80. Even 60,000 terms
        // sum to at most 60,000 * (59,999 + 160) / 2 < i32::MAX.
        "palette_call" | "palette_call_switch" | "palette_flat" | "palette_flat_switch" => 60_000,
        "nested_loop" => i32::MAX / (16 * (31 + 15)),
        // Distances are in 0..=255. The last sample is in -128..=127.
        "delta_call"
        | "delta_flat"
        | "delta_scalarized"
        | "delta_pair"
        | "delta_pair_flat"
        | "delta_pair_scalarized"
        | "delta_window"
        | "delta_window_flat"
        | "delta_window_scalarized" => (i32::MAX - 127) / 255,
        // Every result in the recursion tree is at most 2^n.
        _ if kernels::recursion_depth(kernel).is_some() => 30,
        _ => unreachable!(),
    };
    assert!((7..=max).contains(&n));
    kernel
}

const BUCKETS: usize = 2048;
const ROWS: i32 = 1000;
const _: () = assert!(BUCKETS.is_power_of_two() && BUCKETS * (BUCKETS / 2) < i32::MAX as usize);
const COLLECTIONS: [(&str, i32, i32); 3] = [
    ("vec_expanded_reserved", ROWS, 141985),
    ("map_expanded_full", ROWS, 47995),
    ("map_expanded_clustered", ROWS, 47995),
];
const RELOAD: [(&str, i32, i32); 3] = [
    ("reload_inline", 5000, 12_507_510),
    ("reload_direct", 5000, 12_507_510),
    ("reload_indirect", 5000, 12_507_510),
];
// Input is the runtime delta. The hot loop has exactly 15,000 iterations.
const SITES: [(&str, i32, i32); 2] = [("sites_inline", 3, 45_000), ("sites_direct", 3, 45_000)];
const RANGES: (&str, i32, i32) = ("integer_ranges", 50_003, 1_250_125_003);
const INCREMENT: (&str, i32, i32) = ("increment_direct", 50_003, 1_250_175_006);
const FIELDS: (&str, i32, i32) = ("fields_direct", 50_003, 1_250_875_048);
const FIELD_HELPERS: [&str; 3] = ["fields_leaf", "fields_relay", "fields_score"];
const READERS: [&str; 3] = ["read_first", "read_second", "read_third"];
static PALETTE: &[u8; 256] = b"\
    OAJDIBNGFLCKPEMHBFCIADOEMKJPGLNHLKCJBMIAHPGDFONEIMGFJDPHELOACNKB\
    JLFMBEPIKDONGAHCADHLBMJGEKFPNICOHEMKABODJCINPFGLBNJGAKIODMFPEHCL\
    PGCBEHJNKLOAIDFMCGMFBPIHDKALEONJKBNMLPJAOEDHFGICNILJOFEDCGAMHKBP\
    AEOPBILFKDNGJCMHMDNKFJAIBLOHGPECJCOHLFMAPGIENDBKGEFACMBNJHDIPKLO";

// Same offsets and canonical tail words as epoch-zero compact objects.
// Storage is private to the benchmark. There is no collector or allocation charge.
#[repr(C)]
struct Object<T> {
    header: u64,
    tail: T,
}

type Cell = Object<i64>;
type Edges = Object<[*const Cell; 8]>;
type Window = Object<[i32; 8]>;
type Pair = Object<[i64; 2]>;
type Wrapper = Object<*mut Pair>;

const _: () = assert!(
    mem::offset_of!(Edges, tail) == heap::HEADER as usize
        && mem::offset_of!(Window, tail) == heap::HEADER as usize
        && mem::offset_of!(Cell, tail) == heap::HEADER as usize
        && mem::offset_of!(Wrapper, tail) == heap::HEADER as usize
        && mem::offset_of!(Pair, tail) == heap::HEADER as usize
);

// Two-word interface surrogate. The call site already has the implementation
// address in place of a managed witness. The receiver has an eight-byte
// header followed by one canonical sign-extended field.
#[repr(C)]
struct Method {
    entry: *const u8,
    receiver: *const [i64; 2],
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kernels {
    Default,
    Collections,
    Recursion,
    Reload,
    Sites,
    Increment,
    Pressure,
    Captures,
    Cell,
    Choice,
    Dynamic,
    Terrain(TerrainMode),
    History,
    Joined,
    Keys,
    Packed(Storage),
    Ranges,
    Fields,
    Groups(Workload),
}

// Each target represents one call site in the emitted control. An
// indirect call uses the target's signature but reads the address at run time.
// Check the machine sites, including those on untaken edges, before timing.
fn define_control<const N: usize>(
    module: &mut impl Module,
    name: &str,
    params: impl IntoIterator<Item = Type>,
    returns: impl IntoIterator<Item = Type>,
    targets: [FuncId; N],
    emit: impl FnOnce(&mut FunctionBuilder, &[Value], [FuncRef; N]),
) -> FuncId {
    let mut ctx = module.make_context();
    let sig = &mut ctx.func.signature;
    sig.params.extend(params.into_iter().map(AbiParam::new));
    sig.returns.extend(returns.into_iter().map(AbiParam::new));
    let id = module.declare_function(name, Linkage::Local, sig).unwrap();
    let calls = targets.map(|id| module.declare_func_in_func(id, &mut ctx.func));
    let mut fc = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut ctx.func, &mut fc);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    let args = b.block_params(entry).to_vec();
    emit(&mut b, &args, calls);
    b.seal_all_blocks();
    b.finalize(module.target_config());
    ctx.verify(module.isa()).unwrap();
    module.define_function(id, &mut ctx).unwrap();
    let code = ctx.compiled_code().unwrap();
    assert_eq!(code.buffer.call_sites().count(), N, "{name}");
    id
}

fn compile<const LATCH: bool>(
    opt: &str,
    overflow_checks: bool,
    group: Kernels,
) -> (JITModule, HashMap<&'static str, FuncId>) {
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
    let mut owner = JITModule::new(JITBuilder::with_isa(isa, default_libcall_names()));
    let module = &mut owner;
    #[cfg(feature = "jit-dump")]
    // SAFETY: the default JITModule provider makes finalized pages readable.
    let module = &mut unsafe { Recording::new(module) }.expect("open diagnostic image");
    let mut ids = HashMap::new();
    match group {
        Kernels::Groups(workload) => {
            ids.insert(workload.case().0, groups::define(module, workload));
        }
        Kernels::Pressure => pressure::define::<LATCH>(module, &mut ids),
        Kernels::Captures => captures::define::<LATCH>(module, &mut ids),
        Kernels::Cell => {
            ids.insert(cell::CASE.0, cell::define::<LATCH>(module));
        }
        Kernels::Choice => choice::define::<LATCH>(module, &mut ids),
        Kernels::Dynamic => dynamic::define::<LATCH>(module, &mut ids),
        Kernels::Terrain(mode) => {
            ids.insert(mode.case().0, mode.define::<LATCH>(module));
        }
        Kernels::Keys => {
            ids.insert(keys::CASE.0, keys::define::<LATCH>(module));
        }
        Kernels::Packed(storage) => {
            ids.insert(storage.case().0, packed::define::<LATCH>(module, storage));
        }
        Kernels::Joined => {
            ids.insert(joined::CASE.0, joined::define::<LATCH>(module));
        }
        Kernels::History => {
            ids.insert(history::CASE.0, history::define::<LATCH>(module));
        }
        _ => {}
    }
    if !ids.is_empty() {
        module.finalize_definitions().unwrap();
        return (owner, ids);
    }
    let fields = group == Kernels::Fields;
    let sites = group == Kernels::Sites;
    let ranges = group == Kernels::Ranges;
    let increment = group == Kernels::Increment;
    for label in [
        "mix",
        "step",
        "switch_step",
        "switch_step_table",
        "switch_step_bounded",
        "delta_step",
        "delta_step_bounded",
        "delta_pair_step",
        "delta_pair_step_bounded",
        "delta_window_step",
        "delta_window_step_bounded",
        "palette_step",
        "palette_step_switch",
    ]
    .into_iter()
    .chain(CASES.map(|case| case.0))
    .chain(READERS)
    .chain(["vec_expanded_reserved", "map_expanded"])
    .chain(["reload_helper"])
    .chain(RELOAD.map(|case| case.0))
    .chain(sites.then_some("sites_op"))
    .chain(SITES.into_iter().filter(|_| sites).map(|case| case.0))
    .chain(ranges.then_some(RANGES.0))
    .chain(increment.then_some("increment_step"))
    .chain(increment.then_some(INCREMENT.0))
    .chain(FIELD_HELPERS.into_iter().filter(|_| fields))
    .chain(fields.then_some(FIELDS.0))
    {
        let name = label.strip_suffix("_bounded").unwrap_or(label);
        let mut ctx = module.make_context();
        let sig = &mut ctx.func.signature;
        let pointer = module.target_config().pointer_type();
        sig.params.push(AbiParam::new(
            if READERS.contains(&name)
                || FIELD_HELPERS.contains(&name)
                || matches!(name, "delta_pair_step" | "delta_window_step")
            {
                pointer
            } else {
                I32
            },
        ));
        if FIELD_HELPERS.contains(&name) {
            if name == "fields_score" {
                sig.params.push(AbiParam::new(pointer));
            }
            sig.params.push(AbiParam::new(I32));
        } else if name == "delta_window_step" {
            sig.params.extend([AbiParam::new(I32); 3]);
        } else if matches!(
            name,
            "switch_step" | "switch_step_table" | "sites_op" | "sites_inline" | "sites_direct"
        ) {
            sig.params.push(AbiParam::new(I32));
        } else if matches!(name, "array_ref_rw" | "delta_pair" | "delta_pair_flat") {
            sig.params.extend([AbiParam::new(pointer); 2]);
        } else if name == "map_expanded" {
            sig.params
                .extend([I32, pointer, pointer].map(AbiParam::new));
        } else if matches!(
            name,
            "array_i32_rw"
                | "fields_direct"
                | "array_i32_rw_proven"
                | "delta_step"
                | "delta_pair_step"
                | "delta_call"
                | "delta_flat"
                | "delta_window"
                | "delta_window_flat"
                | "vec_expanded_reserved"
                | "struct_field_flat_rw"
                | "struct_field_rw"
                | "forms_indirect"
                | "reload_indirect"
                | "interface_poly"
                | "interface_poly_scalarized"
        ) {
            sig.params.push(AbiParam::new(pointer));
        }
        sig.returns.push(AbiParam::new(I32));
        if FIELD_HELPERS.contains(&name) || (name == "increment_step" && overflow_checks) {
            sig.returns.push(AbiParam::new(I32));
        }
        let id = module.declare_function(label, Linkage::Local, sig).unwrap();
        let callee = match label {
            "switch_call_bounded" => Some(ids["switch_step_bounded"]),
            "delta_call" => Some(ids["delta_step"]),
            "delta_call_bounded" => Some(ids["delta_step_bounded"]),
            "delta_pair" => Some(ids["delta_pair_step"]),
            "delta_pair_bounded" => Some(ids["delta_pair_step_bounded"]),
            "delta_window" => Some(ids["delta_window_step"]),
            "delta_window_bounded" => Some(ids["delta_window_step_bounded"]),
            "palette_call" | "palette_call_bounded" => Some(ids["palette_step"]),
            "palette_call_switch" | "palette_call_switch_bounded" => {
                Some(ids["palette_step_switch"])
            }
            "calls" => Some(ids["mix"]),
            "reload_direct" => Some(ids["reload_helper"]),
            "sites_direct" => Some(ids["sites_op"]),
            "increment_direct" => Some(ids["increment_step"]),
            "fields_relay" => Some(ids["fields_leaf"]),
            "fields_score" => Some(ids["fields_relay"]),
            "fields_direct" => Some(ids["fields_score"]),
            "switch_call" => Some(ids["switch_step"]),
            "switch_call_table" => Some(ids["switch_step_table"]),
            "forms_helper" => Some(ids["step"]),
            _ if kernels::recursion_depth(name).is_some() => Some(id),
            _ => None,
        };
        let target = callee.map(|f| module.declare_func_in_func(f, &mut ctx.func));
        let mut fc = FunctionBuilderContext::new();
        let mut b = FunctionBuilder::new(&mut ctx.func, &mut fc);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let args = b.block_params(entry).to_vec();
        let emit = if overflow_checks && label == name {
            kernels::emit::<true, LATCH>
        } else {
            kernels::emit::<false, LATCH>
        };
        emit(&mut b, name, &args, target);
        b.seal_all_blocks();
        b.finalize(module.target_config());
        ctx.verify(module.isa()).unwrap();
        module.define_function(id, &mut ctx).unwrap();
        ids.insert(label, id);
    }
    module.finalize_definitions().unwrap();
    (owner, ids)
}

fn oracle(name: &str, n: i32) -> i32 {
    match name {
        "terrain" | "inline_terrain" => return terrain::oracle(n),
        "keys_rejected" => return 0,
        "niche" => return (0..n).map(|i| [1, 3, 4, 0][(i & 3) as usize]).sum(),
        "receipts" => return (1..n).step_by(2).sum(),
        "wide_array" => return (0..n).step_by(2).sum::<i32>() + 2 * (n / 4),
        "packed" | "fixed" => return (0..n).step_by(2).map(|i| 1 + (i & 2)).sum(),
        "joined" => return 7 + (n / 2) * 11 + (n & 1) * 6,
        "fields_direct" => return (0..n).map(|i| 7 + 7 + (i + 1)).sum(),
        "integer_ranges" | "filtered" | "pair_identity" | "wide_pairs" | "wide_buffer"
        | "mixed" | "running" | "history" => {
            return (0..n).sum();
        }
        "nested_option" | "flow" => return (0..n as u64).sum::<u64>() as i32,
        "increment_direct" | "wide_tuples" | "pressure26" | "pressure27" | "dynamic" => {
            return (1..=n).sum();
        }
        "many253" | "many254" => return n * n,
        "choice_local" | "choice_relay" => {
            let x = if n & 1 == 0 { 1 } else { -1 };
            return (0..n).map(|i| i + x).sum();
        }
        "sites_inline" | "sites_direct" => return 15_000 * n,
        "reload_inline" | "reload_direct" | "reload_indirect" => return n * (n + 3) / 2 + 10,
        "palette_call" | "palette_call_switch" | "palette_flat" | "palette_flat_switch" => {
            return (0..n)
                .zip(PALETTE.iter().cycle())
                .map(|(i, &v)| i ^ i32::from(v))
                .sum();
        }
        "delta_window" | "delta_window_flat" | "delta_window_scalarized" => {
            let mut history = [0; 8];
            let mut sum = 0;
            for i in 0..n {
                let current = i % 256 - 128;
                let slot = i as usize % 8;
                history[slot] = current;
                let read = if slot == 2 { slot } else { (slot + 4) % 8 };
                sum += (current - history[read]).abs();
            }
            return sum + history[(n as usize + 7) % 8];
        }
        "float_f64_loop" => return 2 + 5 * (n % 2),
        "switch_dispatch" | "switch_call" | "switch_dispatch_table" | "switch_call_table" => {
            let scores = [7, 19, 3, 29, 11, 23, 5, 17];
            return (0..n).map(|i| scores[(i % 8) as usize]).sum();
        }
        "delta_call"
        | "delta_flat"
        | "delta_scalarized"
        | "delta_pair"
        | "delta_pair_flat"
        | "delta_pair_scalarized" => {
            let paired = name.starts_with("delta_pair");
            let (mut previous, mut total) = (0, 0);
            for i in 0..n {
                let sample = i % 256 - 128;
                // A rebase updates the baseline without recording movement.
                if !paired || i % 8 != 2 {
                    total += (sample - previous).abs();
                }
                previous = sample;
            }
            return total + previous;
        }
        "nested_loop" => {
            return (0..n)
                .map(|i| (0..16).map(|j| i % 32 + j).sum::<i32>())
                .sum();
        }
        "array_ref_rw" => {
            let mut slots = [1, 2, 1, 2, 1, 2, 1, 2];
            let mut carry = 3;
            for i in 0..n {
                mem::swap(&mut slots[(i % 8) as usize], &mut carry);
            }
            return slots[0] + 2 * slots[7] + 4 * carry;
        }
        "vec_expanded_reserved" => return (0..n).map(|i| i % 97 * 3 + 1).sum(),
        "map_expanded_full" | "map_expanded_clustered" => return (0..n).map(|i| i % 97 + 1).sum(),
        "struct_field_flat_rw" | "struct_field_scalarized" | "struct_field_rw" => {
            return 5 + 3 * (n / 2) + n % 2;
        }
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
            "branches" | "branches_specialized" | "branches_divisible" => {
                state = (state * 17 + 13) % 65521;
                sum += state % if state % 3 == 0 { 97 } else { 31 };
            }
            "forms_helper" | "forms_direct" | "forms_specialized" | "forms_indirect" => {
                state = (state * 3 + 7) % 251;
                sum += state;
            }
            "calls" | "calls_inline" | "calls_specialized" => sum += (i % 97 * 17 + 13) % 65521,
            _ if kernels::recursion_depth(name).is_some() => (x, y) = (y, x + y),
            "array_i32_rw" | "array_i32_rw_proven" => {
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
    let kernel = checked_domain(name, n);
    if kernel.starts_with("palette_") {
        // Every successive prefix distinguishes one more byte mapping.
        for input in 1..=256 {
            assert_eq!(run(input), oracle(kernel, input), "{name}({input})");
        }
    }
    if kernel.starts_with("delta_") {
        // Cross a signed reset, the subsequent rebase and its next step.
        for input in [255, 256, 257, 259, 260] {
            assert_eq!(run(input), oracle(kernel, input), "{name}({input})");
        }
    }
    for input in [0, 1, 2, 3, 7, n / 2, n - 1, n] {
        assert_eq!(run(input), oracle(kernel, input), "{name}({input})");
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
    let mut group = Kernels::Default;
    let mut reverse = false;
    let mut latch = false;
    for arg in args {
        let selected = match arg.as_str() {
            "--check" => {
                check = true;
                continue;
            }
            "--overflow-checks=on" | "--overflow-checks=off" => {
                overflow_checks = arg.ends_with("=on");
                continue;
            }
            "--reverse" => {
                reverse = true;
                continue;
            }
            "--latch" => {
                latch = true;
                continue;
            }
            "--collections" => Kernels::Collections,
            "--recursion" => Kernels::Recursion,
            "--reload" => Kernels::Reload,
            "--sites" => Kernels::Sites,
            "--ranges" => Kernels::Ranges,
            "--increment" => Kernels::Increment,
            "--pressure" => Kernels::Pressure,
            "--captures" => Kernels::Captures,
            "--cell" => Kernels::Cell,
            "--choice" => Kernels::Choice,
            "--dynamic" => Kernels::Dynamic,
            "--terrain" => Kernels::Terrain(TerrainMode::Called),
            "--inline-terrain" => Kernels::Terrain(TerrainMode::Inline),
            "--keys" => Kernels::Keys,
            "--packed" => Kernels::Packed(Storage::Vacant),
            "--niche" => Kernels::Packed(Storage::Nested),
            "--fixed" => Kernels::Packed(Storage::Initialized),
            "--wide-array" => Kernels::Packed(Storage::WideArray),
            "--receipts" => Kernels::Packed(Storage::Receipts),
            "--wide-buffer" => Kernels::Packed(Storage::WideBuffer),
            "--joined" => Kernels::Joined,
            "--history" => Kernels::History,
            "--filtered" => Kernels::Groups(Workload::Filter),
            "--pair-identity" => Kernels::Groups(Workload::PairIdentity),
            "--wide-pairs" => Kernels::Groups(Workload::Pairs),
            "--wide-tuples" => Kernels::Groups(Workload::Tuples),
            "--mixed" => Kernels::Groups(Workload::Mixed),
            "--nested-option" => Kernels::Groups(Workload::NestedOption),
            "--flow" => Kernels::Groups(Workload::Flow),
            "--fields" => Kernels::Fields,
            _ => panic!("unknown option {arg}"),
        };
        assert!(
            group == Kernels::Default || group == selected,
            "select one kernel group"
        );
        group = selected;
    }
    #[cfg(feature = "jit-dump")]
    assert!(check, "diagnostic builds require --check");
    let mut cases = match group {
        Kernels::Groups(workload) => {
            assert!(
                overflow_checks && usize::BITS == 64 && !latch,
                "checked 64-bit call control without latch"
            );
            vec![workload.case()]
        }
        Kernels::Fields => vec![FIELDS],
        Kernels::Ranges => vec![RANGES],
        Kernels::Increment => vec![INCREMENT],
        Kernels::Packed(storage) => {
            assert!(
                overflow_checks && usize::BITS == 64 && cfg!(target_endian = "little"),
                "checked little-endian 64-bit array control"
            );
            vec![storage.case()]
        }
        Kernels::Joined | Kernels::Keys | Kernels::History => {
            assert!(
                overflow_checks && usize::BITS == 64,
                "checked i32 aggregate control on a 64-bit host"
            );
            vec![match group {
                Kernels::Keys => keys::CASE,
                Kernels::Joined => joined::CASE,
                Kernels::History => history::CASE,
                _ => unreachable!(),
            }]
        }
        Kernels::Terrain(mode) => {
            assert!(
                overflow_checks && usize::BITS == 64,
                "checked i32 terrain control on a 64-bit host"
            );
            vec![mode.case()]
        }
        Kernels::Captures | Kernels::Cell | Kernels::Choice | Kernels::Dynamic => {
            assert!(
                overflow_checks && usize::BITS == 64 && cfg!(target_endian = "little"),
                "checked little-endian 64-bit closure control"
            );
            if group == Kernels::Captures {
                captures::CASES.to_vec()
            } else if group == Kernels::Cell {
                vec![cell::CASE]
            } else if group == Kernels::Dynamic {
                vec![dynamic::CASE]
            } else {
                choice::CASES.to_vec()
            }
        }
        Kernels::Pressure => {
            assert!(
                overflow_checks && usize::BITS == 64,
                "checked 64-bit pressure control"
            );
            pressure::CASES
                .map(|case| (case.name, INCREMENT.1, INCREMENT.2))
                .to_vec()
        }
        Kernels::Sites => SITES.to_vec(),
        Kernels::Reload => RELOAD.to_vec(),
        Kernels::Collections => COLLECTIONS.to_vec(),
        Kernels::Recursion => CASES
            .into_iter()
            .filter(|&(name, n, _)| kernels::recursion_depth(checked_domain(name, n)).is_some())
            .collect(),
        Kernels::Default => [CASES.as_slice(), &COLLECTIONS].concat(),
    };
    if reverse {
        cases.reverse();
    }
    let start = Instant::now();
    let build = if latch {
        compile::<true>
    } else {
        compile::<false>
    };
    let (module, ids) = build(&opt, overflow_checks, group);
    eprintln!("RAW_LOOP_LATCH,{latch}");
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
        if group == Kernels::Dynamic {
            dynamic::run(&module, &ids, check);
            continue;
        }
        let ptr = module.get_finalized_function(ids[kernel]);
        // SAFETY: compile declares these host C signatures. All pointers
        // address live, aligned storage or finalized functions of the exact
        // signature. No address escapes its call or outlives the module.
        match kernel {
            "packed" | "fixed" | "niche" | "wide_array" | "wide_buffer" | "receipts" => {
                let entry: unsafe extern "C" fn(i32, *mut u8) -> i32 =
                    unsafe { mem::transmute(ptr) };
                let Kernels::Packed(storage) = group else {
                    unreachable!()
                };
                packed::run(storage, check, entry);
            }
            "keys_rejected" => {
                let entry: unsafe extern "C" fn(i32, *const Pair) -> i32 =
                    unsafe { mem::transmute(ptr) };
                keys::run(check, entry);
            }
            "joined" => {
                let entry: unsafe extern "C" fn(i32, *mut Cell, *mut Cell) -> i32 =
                    unsafe { mem::transmute(ptr) };
                joined::run(check, entry);
            }
            "running" => {
                let entry: unsafe extern "C" fn(i32, *const *mut Wrapper) -> i32 =
                    unsafe { mem::transmute(ptr) };
                cell::run(check, entry);
            }
            "history" => {
                let entry: unsafe extern "C" fn(i32, *mut history::Sample) -> i32 =
                    unsafe { mem::transmute(ptr) };
                history::run(check, entry);
            }
            "many253" | "many254" => captures::run(&module, &ids, case, check),
            "choice_local" | "choice_relay" => {
                let entry: unsafe extern "C" fn(i32, i32, *const *mut Cell) -> i32 =
                    unsafe { mem::transmute(ptr) };
                choice::run(case, check, entry);
            }
            "pressure26" | "pressure27" => {
                let control = pressure::CASES
                    .into_iter()
                    .find(|c| c.name == kernel)
                    .unwrap();
                let entry = |name: &str| {
                    let ptr = module.get_finalized_function(ids[name]);
                    unsafe { mem::transmute::<*const u8, unsafe extern "C" fn(i32) -> i32>(ptr) }
                };
                let [run, cold, once] = [control.name, control.cold, control.once].map(entry);
                control.check(
                    |n| unsafe { run(n) },
                    |n| unsafe { cold(n) },
                    |n| unsafe { once(n) },
                );
                measure(case, check, |n| unsafe { run(n) });
            }
            "fields_direct" => {
                let f: unsafe extern "C" fn(i32, *const Cell) -> i32 =
                    unsafe { mem::transmute(ptr) };
                let run = |n, hp| {
                    let player = Cell {
                        header: u64::from(heap::STRUCT) | (1 << 48),
                        tail: hp,
                    };
                    unsafe { f(n, &player) }
                };
                if overflow_checks {
                    assert_eq!(run(1, i64::from(i32::MAX)), -2);
                    assert_eq!(run(2, i64::from(i32::MAX / 2)), -3);
                    assert_eq!(run(65_536, 7), -4);
                }
                measure(case, check, |n| run(n, 7));
            }
            "sites_inline" | "sites_direct" => {
                let f: unsafe extern "C" fn(i32, i32) -> i32 = unsafe { mem::transmute(ptr) };
                for marker in [-1, -192, -193] {
                    let extra = i32::from(marker >= -192);
                    assert_eq!(unsafe { f(marker, 3) }, 45_000 + 3 * extra);
                }
                measure(case, check, |delta| unsafe { f(0, delta) });
            }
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
            "array_i32_rw" | "array_i32_rw_proven" => {
                let f: unsafe extern "C" fn(i32, *mut i32) -> i32 = unsafe { mem::transmute(ptr) };
                let mut buffer = [0i32; 256];
                measure(case, check, |n| {
                    buffer.fill(0);
                    unsafe { f(n, buffer.as_mut_ptr()) }
                });
            }
            "array_ref_rw" => {
                let f: unsafe extern "C" fn(i32, *mut Edges, *const Cell) -> i32 =
                    unsafe { mem::transmute(ptr) };
                let cells = [1, 2, 3].map(|tail| Cell {
                    header: u64::from(heap::STRUCT) | (1 << 48),
                    tail,
                });
                let [a, b, carry] = cells.each_ref().map(ptr::from_ref);
                let initial = [a, b, a, b, a, b, a, b];
                let mut edges = Edges {
                    header: (8 << 32)
                        | ((ArrayKind::Ref as u64) << 16)
                        | (u64::from(heap::ARRAY) << 8),
                    tail: initial,
                };
                measure(case, check, |n| {
                    edges.tail = initial;
                    unsafe { f(n, &mut edges, carry) }
                });
                // A full eight-step sweep rotates the nine identities one place.
                let mut ring = [a, b, a, b, a, b, a, b, carry];
                ring.rotate_right((case.1 as usize / 8) % 9);
                for i in 0..case.1 as usize % 8 {
                    ring.swap(i, 8);
                }
                assert_eq!(edges.tail, ring[..8]);
            }
            "delta_window"
            | "delta_window_bounded"
            | "delta_window_flat"
            | "delta_window_flat_bounded" => {
                let f: unsafe extern "C" fn(i32, *mut Window) -> i32 =
                    unsafe { mem::transmute(ptr) };
                let header =
                    (8 << 32) | ((ArrayKind::I32 as u64) << 16) | (u64::from(heap::ARRAY) << 8);
                let mut history = Window {
                    header,
                    tail: [0; 8],
                };
                measure(case, check, |n| {
                    history.tail.fill(0);
                    unsafe { f(n, &mut history) }
                });
                assert_eq!(history.header, header);
                for (i, value) in history.tail.into_iter().enumerate() {
                    let last = case.1 - 1;
                    let written = last - ((last - i as i32) & 7);
                    assert_eq!(value, written % 256 - 128);
                }
            }
            "delta_call"
            | "delta_call_bounded"
            | "delta_flat"
            | "delta_flat_bounded"
            | "delta_pair"
            | "delta_pair_bounded"
            | "delta_pair_flat"
            | "delta_pair_flat_bounded" => {
                let cell = || Cell {
                    header: u64::from(heap::STRUCT) | (1 << 48),
                    tail: 0,
                };
                let mut state = cell();
                let last = case.1 - 1;
                if kernel.starts_with("delta_pair") {
                    let f: unsafe extern "C" fn(i32, *mut Cell, *mut Cell) -> i32 =
                        unsafe { mem::transmute(ptr) };
                    let mut staging = cell();
                    measure(case, check, |n| {
                        state.tail = 0;
                        staging.tail = 0;
                        unsafe { f(n, &mut state, &mut staging) }
                    });
                    // A final rebase leaves the staging field one sample behind.
                    let staged = last - i32::from(last % 8 == 2);
                    assert_eq!(staging.tail, i64::from(staged % 256 - 128));
                    assert_eq!(staging.header, cell().header);
                } else {
                    let f: unsafe extern "C" fn(i32, *mut Cell) -> i32 =
                        unsafe { mem::transmute(ptr) };
                    measure(case, check, |n| {
                        state.tail = 0;
                        unsafe { f(n, &mut state) }
                    });
                }
                assert_eq!(state.tail, i64::from(last % 256 - 128));
                assert_eq!(state.header, cell().header);
            }
            "struct_field_rw" => {
                let f: unsafe extern "C" fn(i32, *const Wrapper) -> i32 =
                    unsafe { mem::transmute(ptr) };
                measure(case, check, |n| {
                    let mut pair = Pair {
                        header: u64::from(heap::STRUCT) | (2 << 48),
                        tail: [1, 2],
                    };
                    let wrapper = Wrapper {
                        header: u64::from(heap::STRUCT) | (1 << 32),
                        tail: &mut pair,
                    };
                    unsafe { f(n, &wrapper) }
                });
            }
            "struct_field_flat_rw" => {
                let f: unsafe extern "C" fn(i32, *mut i64) -> i32 = unsafe { mem::transmute(ptr) };
                measure(case, check, |n| {
                    let mut object = [0i64, 1, 2];
                    unsafe { f(n, object.as_mut_ptr()) }
                });
            }
            "forms_indirect" | "reload_indirect" => {
                let f: unsafe extern "C" fn(i32, *const u8) -> i32 = unsafe { mem::transmute(ptr) };
                let helper = if kernel == "reload_indirect" {
                    "reload_helper"
                } else {
                    "step"
                };
                let step = module.get_finalized_function(ids[helper]);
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
                if matches!(group, Kernels::Terrain(_)) {
                    terrain::validate(check, |n| unsafe { f(n) });
                }
                if matches!(
                    group,
                    Kernels::Groups(Workload::NestedOption | Workload::Flow)
                ) {
                    // Exceed i32::MAX before narrowing the unsigned result.
                    assert_eq!(unsafe { f(65_537) }, -2_147_450_880);
                } else if let Kernels::Groups(workload) = group {
                    // Only tuples sum 1..=n. Both other signed loops sum 0..n.
                    let last = 65_535 + i32::from(workload != Workload::Tuples);
                    assert_eq!(unsafe { f(-1) }, 0);
                    assert_eq!(unsafe { f(last) }, 2_147_450_880);
                    assert_eq!(unsafe { f(last + 1) }, -24);
                }
                if kernel == "integer_ranges" {
                    assert_eq!(unsafe { f(-1) }, 0);
                    assert_eq!(unsafe { f(65_535) }, 2_147_385_345);
                    let expected = if overflow_checks { -1 } else { 2_147_450_880 };
                    assert_eq!(unsafe { f(65_536) }, expected);
                }
                if kernel == "increment_direct" {
                    // The triangular sum first exceeds i32::MAX at 65,536.
                    assert_eq!(unsafe { f(65_535) }, 2_147_450_880);
                    let expected = if overflow_checks { -2 } else { -2_147_450_880 };
                    assert_eq!(unsafe { f(65_536) }, expected);
                }
                measure(case, check, |n| unsafe { f(n) });
            }
        }
    }
    // SAFETY: all calls have returned and the generated functions are unreachable.
    unsafe { module.free_memory() };
}
