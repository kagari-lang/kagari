//! Run the actual wasm32 Runtime and independently projected child in
//! one Store. The host only connects functions, never interprets an effect.
// One declaration table for the host-side compiler and wasm32 guest.
#[path = "../../../../kagari-wasm-runtime/src/evidence.rs"]
mod evidence;
use kagari::engine::source::{SourceSession, prepare};
use kagari_base::cancellation::CancellationToken;
use kagari_base::identity::ModuleIdentity;
use kagari_bytecode::{artifact::CompactArtifact, native::jit::project_for_target};
use kagari_codegen_wasm::emit_banked;
use kagari_compiler::source::lower::instances::MirLoweringOptions;
use kagari_exec::layout::TargetLayout;
use kagari_mir::passes::{OptLevel, PassOptions};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase},
};
use std::{path::Path, process::Command, sync::OnceLock};
use wasmparser::Validator;
use wasmtime::{
    Caller, Config, Engine, Instance, Linker, Module, Ref, RefType, Store, Table, TableType,
    TypedFunc,
};

type Entry = TypedFunc<(u32, u32, u32), i32>;

#[derive(Default)]
struct State {
    entries: Vec<Option<Entry>>,
    trace: Vec<u32>,
    cancel: Option<u32>,
    moved: [bool; 2],
}

fn guest() -> &'static Module {
    static MODULE: OnceLock<Module> = OnceLock::new();
    MODULE.get_or_init(|| {
        let target = "wasm32-unknown-unknown";
        assert!(
            Command::new(env!("CARGO"))
                .args([
                    "build",
                    "--locked",
                    "--target",
                    target,
                    "-p",
                    "kagari-wasm-runtime",
                    "--features",
                    "cancellation,gc-stress,test-host"
                ])
                .status()
                .unwrap()
                .success()
        );
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../../target")
            .join(target)
            .join("debug/kagari_wasm_runtime.wasm");
        let mut config = Config::new();
        config.cranelift_opt_level(wasmtime::OptLevel::None);
        let engine = Engine::new(&config).unwrap();
        Module::from_file(&engine, path).unwrap()
    })
}

fn runtime(store: &mut Store<State>, guest: &Module) -> Instance {
    let mut linker = Linker::new(guest.engine());
    linker
        .func_wrap(
            "driver",
            "select",
            |caller: Caller<'_, State>, wire: u32| {
                if caller
                    .data()
                    .entries
                    .get(wire as usize)
                    .is_some_and(Option::is_some)
                {
                    wire + 1
                } else {
                    0
                }
            },
        )
        .unwrap();
    linker
        .func_wrap(
            "driver",
            "enter",
            |mut caller: Caller<'_, State>, slot: u32, ctx: u32, args: u32, out: u32| {
                let wire = slot - 1;
                let f = caller.data().entries[wire as usize].clone().unwrap();
                caller.data_mut().trace.push(wire);
                if caller.data().cancel == Some(wire) {
                    caller.data_mut().cancel = None;
                    let signal = caller
                        .get_export("kagari_cancel")
                        .unwrap()
                        .into_func()
                        .unwrap();
                    signal.typed::<(), ()>(&caller)?.call(&mut caller, ())?;
                }
                let memory = caller.get_export("memory").unwrap().into_memory().unwrap();
                let bases = |c: &Caller<'_, State>| {
                    [24, 28].map(|offset| {
                        let start = ctx as usize + offset;
                        u32::from_le_bytes(memory.data(c)[start..start + 4].try_into().unwrap())
                    })
                };
                let before = bases(&caller);
                let status = f.call(&mut caller, (ctx, args, out))?;
                for (i, p) in bases(&caller).into_iter().enumerate() {
                    caller.data_mut().moved[i] |= p != before[i];
                }
                Ok::<_, wasmtime::Error>(status)
            },
        )
        .unwrap();
    linker.instantiate(store, guest).unwrap()
}

#[test]
fn mixed_frames() {
    let cancel = CancellationToken::default();
    let module = evidence::evidence();
    let owner = ModuleIdentity::root("mixed");
    let packages = PackageEnvironment::new(
        [
            (module.identity.package().clone(), Default::default()),
            (
                owner.package().clone(),
                PackageScope {
                    dependency_aliases: [("bridge".into(), module.identity.package().clone())]
                        .into(),
                    ..Default::default()
                },
            ),
        ]
        .into(),
    )
    .unwrap();
    let capture = |id: &ModuleIdentity, text: &str| {
        SourceDatabase::default()
            .replace_captured(
                vec![CapturedSource {
                    key: format!("memory://{id}.kgr"),
                    display_name: format!("{id}.kgr"),
                    module: id.clone(),
                    text: text.into(),
                }],
                packages.clone(),
                &cancel,
            )
            .unwrap()
    };
    let providers = capture(&module.identity, include_str!("fixtures/bridge.kgr"));
    let inputs = capture(&owner, include_str!("fixtures/mixed.kgr"));
    let root = inputs.module(&owner).unwrap().id();
    let session = SourceSession::core(None, &cancel)
        .unwrap()
        .with_providers(providers, vec![module], &cancel)
        .unwrap();
    let checked = session.compile_snapshot(inputs, root, &cancel).unwrap();
    let product = prepare(
        &checked,
        &MirLoweringOptions {
            optimization: PassOptions {
                level: OptLevel::None,
            },
            ..Default::default()
        },
    )
    .unwrap();
    let bytes = CompactArtifact::from_verified(product, &cancel)
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    let decode = || {
        CompactArtifact::from_bytes(&bytes, &cancel)
            .unwrap()
            .into_parts()
            .0
    };
    let product = decode();
    let wire = |name: &str| {
        product
            .program()
            .functions
            .iter()
            .position(|f| f.identity.declaration.name() == Some(name))
            .unwrap()
    };
    let mut bodies = project_for_target(decode(), TargetLayout::WASM32, &cancel).unwrap();
    bodies[wire("middle")] = None;
    let image = emit_banked(&bodies, &cancel).unwrap();
    for name in [
        "run", "update", "read", "build", "nested", "inspect", "cards", "prefix", "swap", "boxed",
        "unbox",
    ] {
        assert!(
            image.entries[wire(name)].is_some(),
            "{name}: {:?}",
            bodies[wire(name)]
        );
    }
    Validator::new().validate_all(&image.bytes).unwrap();
    let guest = guest();
    let engine = guest.engine();
    let mut store = Store::new(engine, State::default());
    let rt = runtime(&mut store, guest);
    let memory = rt.get_memory(&mut store, "memory").unwrap();
    let table = Table::new(
        &mut store,
        TableType::new(RefType::FUNCREF, 0, None).unwrap(),
        Ref::Func(None),
    )
    .unwrap();
    let transfer = rt.get_func(&mut store, "kagari_transfer").unwrap();
    let mut child = Linker::new(engine);
    child.define(&store, "kagari", "memory", memory).unwrap();
    child.define(&store, "kagari", "dispatch", table).unwrap();
    child
        .define(&store, "kagari", "kagari_transfer", transfer)
        .unwrap();
    for name in ["kagari_hash_scalar", "kagari_f32_rem", "kagari_f64_rem"] {
        let leaf = rt.get_func(&mut store, name).unwrap();
        child.define(&store, "kagari", name, leaf).unwrap();
    }
    let instance = child
        .instantiate(&mut store, &Module::new(engine, &image.bytes).unwrap())
        .unwrap();
    let entries = image
        .entries
        .iter()
        .map(|s| {
            s.as_ref()
                .map(|s| instance.get_typed_func(&mut store, s).unwrap())
        })
        .collect();
    let ptr = rt
        .get_typed_func::<u32, u32>(&mut store, "kagari_upload")
        .unwrap()
        .call(&mut store, bytes.len() as u32)
        .unwrap();
    memory.write(&mut store, ptr as usize, &bytes).unwrap();
    assert_eq!(
        rt.get_typed_func::<u32, i32>(&mut store, "kagari_load")
            .unwrap()
            .call(&mut store, 32)
            .unwrap(),
        0
    );
    let run = rt
        .get_typed_func::<i32, u64>(&mut store, "kagari_run")
        .unwrap();
    let counts = rt
        .get_typed_func::<(), u64>(&mut store, "kagari_counts")
        .unwrap();
    let gc = rt
        .get_typed_func::<(), u64>(&mut store, "kagari_collections")
        .unwrap();
    let expected = 23;

    let before = counts.call(&mut store, ()).unwrap();
    assert_eq!(before >> 32, 0);
    store.data_mut().entries = entries;
    assert_eq!(run.call(&mut store, 3).unwrap(), expected);
    let delta = counts.call(&mut store, ()).unwrap() - before;
    assert_eq!(delta as u32, 1);
    assert_eq!(delta >> 32, store.data().trace.len() as u64);
    assert_eq!(
        store
            .data()
            .trace
            .iter()
            .filter(|&&id| id == wire("build") as u32)
            .count(),
        10
    );
    assert_eq!(store.data().moved, [true, true]);
    assert!(gc.call(&mut store, ()).unwrap() >= 8);
    assert_eq!(run.call(&mut store, 0).unwrap() >> 32, 2);
    assert_eq!(run.call(&mut store, -40).unwrap() >> 32, 3);
    store.data_mut().cancel = Some(wire("nested") as u32);
    assert_eq!(run.call(&mut store, 3).unwrap() >> 32, 1);
    assert_eq!(run.call(&mut store, 3).unwrap(), expected);
    assert_eq!(run.call(&mut store, 50).unwrap(), 57);
    for name in ["boxed", "unbox"] {
        assert!(store.data().trace.contains(&(wire(name) as u32)));
    }
    // The VM passes a component argument to a compiled callee. Next
    // decline that callee too, restoring both VM windows in turn.
    let fallback: Entry = rt.get_typed_func(&mut store, "kagari_interpret").unwrap();
    for name in ["boxed", "unbox"] {
        store.data_mut().entries[wire(name)] = Some(fallback.clone());
        let before = counts.call(&mut store, ()).unwrap();
        assert_eq!(run.call(&mut store, 50).unwrap(), 57);
        let delta = counts.call(&mut store, ()).unwrap() - before;
        assert_eq!(delta as u32, if name == "boxed" { 1 } else { 2 });
        gc.call(&mut store, ()).unwrap();
    }
    for size in [63, 64, 125, 126, 127, 128, 129] {
        let start = store.data().trace.len();
        assert_eq!(run.call(&mut store, size).unwrap(), 140);
        let calls = &store.data().trace[start..];
        assert!(calls.contains(&(wire("cards") as u32)));
        assert_eq!(
            calls
                .iter()
                .filter(|&&id| id == wire("inspect") as u32)
                .count(),
            2
        );
        gc.call(&mut store, ()).unwrap();
    }
    assert_eq!(run.call(&mut store, 201).unwrap() >> 32, 4);
    gc.call(&mut store, ()).unwrap();
    assert_eq!(run.call(&mut store, 151).unwrap(), 42);
    let start = store.data().trace.len();
    assert_eq!(run.call(&mut store, 100_001).unwrap(), 19);
    assert_eq!(
        store.data().trace[start..],
        [wire("run") as u32, wire("swap") as u32]
    );
    store.data_mut().cancel = Some(wire("swap") as u32);
    assert_eq!(run.call(&mut store, 100_000).unwrap() >> 32, 1);
    assert_eq!(run.call(&mut store, 100_000).unwrap(), 11);
    store.data_mut().entries.clear();
    assert_eq!(run.call(&mut store, 50).unwrap(), 57);
    for size in [63, 64, 125, 126, 127, 128, 129] {
        assert_eq!(run.call(&mut store, size).unwrap(), 140);
    }
    assert_eq!(run.call(&mut store, 3).unwrap(), expected);
}
