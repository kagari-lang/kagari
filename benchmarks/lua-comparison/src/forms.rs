//! Same recurrence through concrete and dynamic boundaries, plus bounded byte state.
#[cfg(feature = "diagnostics")]
use crate::diagnostics;

use crate::{Options, profile};
use kagari::{
    context::ExecutionContext,
    declaration_export::ModuleDecl,
    engine::{
        KagariEngine,
        source_bindings::{NativeBindings, NativeTarget},
    },
    program::Program,
};
use kagari_bytecode::instruction::BinaryOp;
use kagari_common::identity::{ModuleIdentity, PackageId};
use kagari_runtime::{
    native::{binding::NativeResult, context::NativeCall},
    numeric,
    value::view::ValueView,
};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase},
};
use mlua::{Error as LuaError, Function, Lua};
use std::{hint::black_box, slice, time::Instant};

const N: i32 = 5_000;
const SOURCE: &str = include_str!("../workloads/source_forms.kgr");

fn native_step(_: &mut NativeCall<'_>, state: i32) -> NativeResult<i32> {
    host_step(state)
}

fn host_step(state: i32) -> NativeResult<i32> {
    let multiplied = numeric::binary(BinaryOp::Mul, ValueView::from(state), ValueView::from(3i32))?;
    let added = numeric::binary(BinaryOp::Add, multiplied, ValueView::from(7i32))?;
    Ok(
        numeric::binary(BinaryOp::Rem, added, ValueView::from(251i32))?
            .as_i32()
            .expect("checked scalar recurrence"),
    )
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

pub(super) fn run(options: &Options) {
    let cancel = Default::default();
    let bench = PackageId("bench".into());
    let native = ModuleDecl::from_source(
        ModuleIdentity {
            package: bench.clone(),
            path: vec!["numeric".into()],
        },
        include_str!("../workloads/source_forms_numeric.kgr"),
    )
    .unwrap();
    let mut bindings = NativeBindings::new(&native);
    bindings
        .bind(
            NativeTarget::Function {
                name: "native_step",
            },
            native_step,
        )
        .unwrap();
    let mut builder = KagariEngine::builder().unwrap();
    builder
        .install_standard_and_providers(
            None,
            slice::from_ref(&native),
            PackageEnvironment::new([(bench.clone(), Default::default())].into()).unwrap(),
            vec![bindings],
            Default::default(),
            &cancel,
        )
        .unwrap();
    let engine = builder.build().unwrap();
    let start = Instant::now();
    let root = ModuleIdentity {
        package: PackageId("source-forms".into()),
        path: vec![],
    };
    let packages = PackageEnvironment::new(
        [
            (
                root.package.clone(),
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
    let snapshot = SourceDatabase::default()
        .replace_captured(
            vec![
                CapturedSource {
                    key: "memory://source_forms.kgr".into(),
                    display_name: "source_forms.kgr".into(),
                    module: root.clone(),
                    text: SOURCE.into(),
                },
                CapturedSource {
                    key: "memory://source_forms_numeric.kgr".into(),
                    display_name: "source_forms_numeric.kgr".into(),
                    module: native.identity().clone(),
                    text: native.text().into(),
                },
            ],
            packages,
            &cancel,
        )
        .unwrap();
    let file = snapshot.module(&root).unwrap().id();
    let checked = engine
        .compile_snapshot(snapshot, file, &cancel)
        .expect("source forms compilation");
    let artifact = engine
        .emit_artifact(&checked, Default::default())
        .expect("source forms emission");
    println!(
        "source_to_artifact,forms_module,kagari_vm,{N},1,0,{},0",
        start.elapsed().as_nanos()
    );
    let start = Instant::now();
    let prepared = Program::from_artifact(artifact, &Default::default(), &Default::default())
        .expect("forms verification");
    println!(
        "artifact_prepare,forms_module,kagari_vm,{N},1,0,{},0",
        start.elapsed().as_nanos()
    );
    let context = ExecutionContext::default();
    let start = Instant::now();
    let mut runtime = engine.runtime(context.clone());
    println!(
        "runtime_init,forms_module,kagari_vm,{N},1,0,{},0",
        start.elapsed().as_nanos()
    );
    let start = Instant::now();
    let loaded = runtime.load_program(&prepared, Default::default()).unwrap();
    println!(
        "program_link,forms_module,kagari_vm,{N},1,0,{},0",
        start.elapsed().as_nanos()
    );
    let lua = Lua::new();
    lua.globals()
        .set(
            "host_step",
            lua.create_function(|_, state: i32| host_step(state).map_err(LuaError::external))
                .unwrap(),
        )
        .unwrap();
    let mut names = [
        "direct",
        "helper",
        "concrete_generic",
        "interface",
        "shared_generic",
        "capture_cell",
        "field",
        "native",
        "byte_state",
        "host_callback",
        "string_constants",
        "string_calls",
    ];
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
        // Keep the benchmark row name stable; `native` is a Kagari keyword.
        let export = if name == "native" {
            "native_call"
        } else {
            name
        };
        let expected = reference(name);
        let mut execute = |engine: &str| {
            if engine == "lua54" {
                return entry.call::<i32>(()).unwrap();
            }
            let report = runtime.execute(&loaded, export, &[], &context).unwrap();
            report.return_value.as_i32().expect("i32 forms result")
        };
        #[cfg(feature = "diagnostics")]
        if options.diagnostics {
            assert_eq!(execute("lua54"), expected);
            let mut diagnostic_runtime = engine.runtime(context.clone());
            let diagnostic_module = diagnostic_runtime
                .load_program(&prepared, Default::default())
                .unwrap();
            diagnostics::measure(
                &mut diagnostic_runtime,
                &diagnostic_module,
                &context,
                export.into(),
                name,
                expected,
            );
            continue;
        }
        for _ in 0..options.warmups {
            for engine in ["kagari_vm", "lua54"] {
                assert_eq!(execute(engine), expected);
            }
        }
        if options.profile.is_some() {
            profile::count_lua(&lua, &entry, expected);
            profile::run(
                &mut runtime,
                &loaded,
                &context,
                export.into(),
                name,
                expected,
            );
            continue;
        }
        for sample in 0..options.samples {
            let mut engines = ["kagari_vm", "lua54"];
            if (sample % 2 == 1) != options.reverse {
                engines.reverse();
            }
            for engine in engines {
                let start = Instant::now();
                let value = black_box(execute(engine));
                let elapsed = start.elapsed().as_nanos();
                assert_eq!(value, expected, "{name}/{engine}");
                println!("execute,forms_{name},{engine},{N},1,{sample},{elapsed},{value}");
            }
        }
    }
}
