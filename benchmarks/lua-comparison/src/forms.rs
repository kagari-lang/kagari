//! Same recurrence through concrete and dynamic boundaries, plus bounded byte state.
#[cfg(feature = "diagnostics")]
use crate::diagnostics;

use crate::{
    Options, benchmark_sdk,
    comparison::{Case, Comparison, Entry, Report},
    compile_artifact, profile, unused_output, verify_artifact,
};
use kagari::engine::source::{self, SourceSession};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, callable::CallableImplementation, executable::ExecutableModule,
    },
    native_import::binding_id,
};
use kagari_runtime::compact::{Engine, HostPackage, NativeCtx, NativeFault, NativeFn, typed};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source::SourceFile,
    source_database::{CapturedSource, SourceDatabase},
};
use kagari_stdlib::portable;
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    scalar::BuiltinType,
    ty::Ty,
};
use mlua::{Error as LuaError, Function, Lua};
use std::{fmt::Write, hint::black_box, time::Instant};

const N: i32 = 5_000;
const SOURCE: &str = include_str!("../workloads/source_forms.kgr");
const NATIVE_SOURCE: &str = include_str!("../workloads/source_forms_numeric.kgr");
const FORMS: &[&str] = &[
    "direct",
    "helper",
    "concrete_generic",
    "interface",
    "capture_cell",
    "field",
    "native",
    "byte_state",
    "host_callback",
    "string_constants",
    "string_calls",
];

pub(super) fn emit_fixture(enabled: bool, name: &str, source: &str) {
    if enabled {
        // Report the embedded compiler inputs, not a second read from the working tree.
        let mut hex = String::with_capacity(source.len() * 2);
        for byte in source.bytes() {
            write!(hex, "{byte:02x}").unwrap();
        }
        eprintln!("BENCH_FIXTURE,{name},{hex}");
    }
}

struct NativeStep;

impl NativeFn for NativeStep {
    type Args = (i32,);
    type Output = i32;

    fn call<'call>(_: &mut NativeCtx<'call, '_>, (state,): (i32,)) -> Result<i32, NativeFault> {
        host_step(state)
    }
}

fn host_step(state: i32) -> Result<i32, NativeFault> {
    state
        .checked_mul(3)
        .and_then(|value| value.checked_add(7))
        .and_then(|value| value.checked_rem(251))
        .ok_or(NativeFault::Failed("checked scalar recurrence"))
}

fn reference(name: &str) -> i32 {
    if matches!(name, "string_constants" | "string_calls") {
        return (0..N).map(|i| if i % 2 == 0 { 62 } else { 68 }).sum();
    }
    let mut state = 1u32;
    let mut sum = 0;
    let mut memory = [0u8; 256];
    for i in 0..N {
        if name == "byte_state" {
            state = ((state * 13 + 17) & 255) ^ (state >> 3);
            let slot = &mut memory[i as usize & 255];
            *slot = slot.wrapping_add(state as u8);
            sum += i32::from(*slot);
        } else {
            state = (state * 3 + 7) % 251;
            sum += state as i32;
        }
    }
    sum
}

fn lua_source(name: &str) -> String {
    if matches!(name, "string_constants" | "string_calls") {
        let transfer = if name == "string_calls" {
            "text = identity(text);"
        } else {
            ""
        };
        return format!(
            "return function() local function identity(text) return text end; local sum, i = 0, 0; while i < {N} do local text; if i % 2 == 0 then text = 'abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ' else text = '0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ-extra' end; {transfer} sum = sum + #text; i = i + 1 end; return sum end"
        );
    }
    let (setup, action) = match name {
        "direct" => ("", "state = (state * 3 + 7) % 251"),
        "helper" | "native" => (
            "local function step(x) return (x * 3 + 7) % 251 end",
            "state = step(state)",
        ),
        "host_callback" => ("", "state = host_step(state)"),
        "concrete_generic" => (
            "local function add(a, b) return a + b end",
            "state = add(state * 3, 7) % 251",
        ),
        "shared_generic" => (
            "local receiver = { forward = function(self, value) return value end }",
            "state = receiver:forward((state * 3 + 7) % 251)",
        ),
        "interface" => (
            "local receiver = { step = function(self, x) return (x * 3 + 7) % 251 end }",
            "state = receiver:step(state)",
        ),
        "capture_cell" => (
            "local function step() state = (state * 3 + 7) % 251; return state end",
            "state = step()",
        ),
        "field" => (
            "local counter = { value = 1 }",
            "counter.value = (counter.value * 3 + 7) % 251; state = counter.value",
        ),
        "byte_state" => (
            "local memory = {}; for j = 0, 255 do memory[j] = 0 end",
            "state = (((state * 13 + 17) & 255) ~ (state >> 3)); local j = i & 255; memory[j] = (memory[j] + state) & 255; sum = sum + memory[j]",
        ),
        _ => unreachable!(),
    };
    let accumulate = if name == "byte_state" {
        ""
    } else {
        "sum = sum + state"
    };
    format!(
        "return function() local state, sum, i = 1, 0, 0; {setup}; while i < {N} do {action}; {accumulate}; i = i + 1 end; return sum end"
    )
}

fn compile_forms(options: &Options) -> (Engine, Vec<u8>) {
    emit_fixture(options.fixture_evidence, "source_forms.kgr", SOURCE);
    emit_native_fixture(options.fixture_evidence);
    let text = options.profile.as_ref().map_or_else(
        || SOURCE.to_owned(),
        |name| {
            assert!(
                FORMS.contains(&name.as_str()),
                "unknown source-form workload"
            );
            format!("{SOURCE}\nfn main() -> i32 {{ {}() }}\n", export_name(name))
        },
    );
    compile_native_fixture("source-forms", "source_forms.kgr", &text, |start| {
        setup("source_to_artifact", "forms_module", N, start);
    })
}

pub(super) fn emit_native_fixture(enabled: bool) {
    emit_fixture(enabled, "source_forms_numeric.kgr", NATIVE_SOURCE);
}

pub(super) fn compile_native_fixture(
    root: &str,
    filename: &str,
    text: &str,
    record_compile: impl FnOnce(Instant),
) -> (Engine, Vec<u8>) {
    let cancel = CancellationToken::default();
    let bench = PackageId::new("bench");
    let native = ModuleIdentity::new(bench.clone(), ["numeric"]).unwrap();
    let root = ModuleIdentity::root(root);
    let packages = PackageEnvironment::new(
        [
            (
                root.package().clone(),
                PackageScope {
                    dependency_aliases: [("bench".into(), bench.clone())].into(),
                    ..Default::default()
                },
            ),
            (bench, Default::default()),
        ]
        .into(),
    )
    .unwrap();
    let capture = |name: &str, module, text: &str| {
        SourceDatabase::default()
            .replace_captured(
                vec![CapturedSource {
                    key: format!("memory://{name}"),
                    display_name: name.into(),
                    module,
                    text: text.into(),
                }],
                packages.clone(),
                &cancel,
            )
            .unwrap()
    };
    let providers = capture("source_forms_numeric.kgr", native.clone(), NATIVE_SOURCE);
    let application = capture(filename, root.clone(), text);
    let binding = binding_id(&native, "native_step").unwrap();
    let scalar = Ty::builtin(BuiltinType::I32);
    let contract = ExecutableModule {
        identity: native,
        native_declarations: vec![NativeDeclaration {
            declaration: binding.clone(),
            function: FnDecl {
                signature: FnSignatureCore {
                    name: "native_step".into(),
                    params: vec![Param {
                        name: "state".into(),
                        ty: scalar.clone(),
                        mutable: false,
                    }],
                    generic_params: vec![],
                    bounds: vec![],
                    return_type: scalar,
                },
                implementation: CallableImplementation::Native(binding.clone()),
                method_policy: Default::default(),
                host_policy: None,
            },
            concrete_result: None,
            callable_requirements: vec![],
        }],
        native_storage: vec![],
        host_schemas: vec![],
        host_fields: vec![],
    };
    let source = SourceSession::standard(None, &cancel)
        .unwrap()
        .with_providers(providers, vec![contract.clone()], &cancel)
        .unwrap();
    let providers = portable::installation(
        portable::InstallationOptions {
            output: Some(unused_output()),
            ..Default::default()
        },
        &cancel,
    )
    .unwrap();
    let (engine, ()) =
        HostPackage::install_with_providers(providers, &[contract], &cancel, |host| {
            host.bind_native(&binding, typed::<NativeStep>())
        })
        .unwrap();

    let start = Instant::now();
    let file = application.module(&root).unwrap().id();
    let checked = source
        .compile_snapshot(application, file, &cancel)
        .unwrap_or_else(|error| panic!("{filename} compilation: {error:?}"));
    let artifact = source::export(&checked, Default::default()).expect("benchmark artifact");
    let bytes = artifact
        .to_bytes(&cancel)
        .expect("benchmark artifact encoding");
    record_compile(start);
    (engine, bytes)
}

fn compile_migration(options: &Options) -> (Engine, Vec<u8>) {
    let name = "source_forms_shared_generic_fixed.kgr";
    let source = include_str!("../workloads/source_forms_shared_generic_fixed.kgr");
    emit_fixture(options.fixture_evidence, name, source);
    let (sdk, engine) = benchmark_sdk();
    let cancel = CancellationToken::default();
    let start = Instant::now();
    let artifact = compile_artifact(&sdk, SourceFile::new(name, source), &cancel);
    setup("source_to_artifact", "forms_migration_module", N, start);
    (engine, artifact)
}

pub(super) fn setup(phase: &str, module: &str, size: i32, start: Instant) {
    println!(
        "{phase},{module},kagari_vm,{size},1,0,{},0",
        start.elapsed().as_nanos()
    );
}

pub(super) fn lua_with_native_step() -> Lua {
    let lua = Lua::new();
    lua.globals()
        .set(
            "host_step",
            lua.create_function(|_, state: i32| host_step(state).map_err(LuaError::external))
                .unwrap(),
        )
        .unwrap();
    lua
}

fn timing_engines(options: &Options, reverse: bool) -> &'static [&'static str] {
    if options.kagari_only {
        &["kagari_vm"]
    } else if reverse {
        &["lua54", "kagari_vm"]
    } else {
        &["kagari_vm", "lua54"]
    }
}

pub(super) fn warm_pair(
    options: &Options,
    name: &str,
    expected: i32,
    mut execute: impl FnMut(&str) -> i32,
) {
    for _ in 0..options.warmups {
        for &engine in timing_engines(options, false) {
            assert_eq!(execute(engine), expected, "warmup {name}/{engine}");
        }
    }
}

pub(super) fn measure_pair(
    options: &Options,
    name: &str,
    size: i32,
    expected: i32,
    mut execute: impl FnMut(&str) -> i32,
) {
    for sample in 0..options.samples {
        let reverse = (sample % 2 == 1) != options.reverse;
        for &engine in timing_engines(options, reverse) {
            let start = Instant::now();
            let value = black_box(execute(engine));
            let elapsed = start.elapsed().as_nanos();
            assert_eq!(value, expected, "{name}/{engine}");
            println!("execute,{name},{engine},{size},1,{sample},{elapsed},{value}");
        }
    }
}

pub(super) fn run(options: &Options) {
    let (module, names, (engine, artifact)) = if options.shared_generic_migration {
        (
            "forms_migration_module",
            ["shared_generic"].as_slice(),
            compile_migration(options),
        )
    } else {
        ("forms_module", FORMS, compile_forms(options))
    };
    let cancel = CancellationToken::default();
    let start = Instant::now();
    let verified = verify_artifact(&artifact, &cancel);
    setup("artifact_prepare", module, N, start);
    let start = Instant::now();
    let program = engine.link(verified, &cancel).unwrap();
    setup("program_link", module, N, start);
    let comparison = options.compare_native().then(|| {
        Comparison::prepare(
            &program,
            engine,
            &artifact,
            Report {
                name: module,
                size: N,
            },
            Default::default(),
            &cancel,
            options.aot,
        )
    });
    let mut paired_runtime = comparison.is_none().then(|| {
        let start = Instant::now();
        let runtime = program.runtime(Default::default());
        setup("runtime_init", module, N, start);
        runtime
    });
    let lua = lua_with_native_step();
    let mut names = names.to_vec();
    if let Some(selected) = &options.profile {
        assert!(
            names.contains(&selected.as_str()),
            "unknown source-form workload"
        );
    }
    if options.reverse {
        names.reverse();
    }
    for name in names {
        if options
            .profile
            .as_ref()
            .is_some_and(|selected| selected != name)
        {
            continue;
        }
        let entry: Function = lua.load(lua_source(name)).eval().unwrap();
        let expected = reference(name);
        if let Some(comparison) = &comparison {
            let workload = format!("forms_{name}");
            let start = Instant::now();
            let mut runtime = program.runtime(Default::default());
            setup("runtime_init", &workload, N, start);
            let case = Case {
                report: Report {
                    name: &workload,
                    size: N,
                },
                batch: 1,
                expected,
            };
            comparison.measure(
                options,
                case,
                Entry::Named(export_name(name)),
                &mut runtime,
                || entry.call::<i32>(()).unwrap(),
            );
            continue;
        }
        let runtime = paired_runtime.as_mut().expect("interpreter timing actor");
        let function = program.bind::<(), i32>(export_name(name)).unwrap();
        let mut execute = |engine: &str| {
            if engine == "lua54" {
                return entry.call::<i32>(()).unwrap();
            }
            runtime.call(function, (), &cancel).unwrap()
        };
        #[cfg(feature = "diagnostics")]
        if options.diagnostics {
            assert_eq!(execute("lua54"), expected);
            diagnostics::measure(name, expected, || execute("kagari_vm"));
            continue;
        }
        warm_pair(options, name, expected, &mut execute);
        if options.profile.is_some() {
            profile::count_lua(&lua, &entry, expected);
            profile::run(name, expected, || execute("kagari_vm"));
            profile::count_entry(runtime, expected);
            continue;
        }
        measure_pair(options, &format!("forms_{name}"), N, expected, execute);
    }
}

fn export_name(name: &str) -> &str {
    if name == "native" {
        "native_call"
    } else {
        name
    }
}
