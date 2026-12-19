//! Single-operation contrasts with matched script inputs and independent Rust oracles.
use std::{
    cell::LazyCell,
    collections::HashSet,
    fs::{self, File},
    io::Write,
    slice,
    time::Instant,
};

use kagari::engine::source::SourceSession;

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::declarations::{
    TypeDeclaration, TypeDef, TypeDefKind,
    executable::ExecutableModule,
    host::{HostReflectionPolicy, HostTypeOwnership, HostTypePolicy},
};
use kagari_runtime::compact::{Engine, HostPackage, RuntimeLimits};
use kagari_source::source::SourceFile;
use kagari_stdlib::portable;
use mlua::{Function, Lua, Table};

use crate::{
    MicroKbc, Options,
    comparison::{Case as ComparisonCase, Comparison, Entry, Report},
    compile_artifact,
    forms::{emit_fixture, measure_pair, setup, warm_pair},
    profile, run_entry, unused_output, verify_artifact,
};

#[derive(Clone, Copy)]
struct Fixture {
    stem: &'static str,
    kagari: &'static str,
    lua: &'static str,
}

macro_rules! fixture {
    ($stem:literal) => {
        Fixture {
            stem: $stem,
            kagari: include_str!(concat!("../suites/matched/micro_ops/", $stem, ".kgr")),
            lua: include_str!(concat!("../suites/matched/micro_ops/", $stem, ".lua")),
        }
    };
}

const CONTROL: Fixture = fixture!("control");
const DATA: Fixture = fixture!("data");
const DYNAMIC: Fixture = fixture!("dynamic");
const VALUES: Fixture = fixture!("values");
const ABSTRACTION: Fixture = fixture!("abstraction");
const WINDOW: Fixture = fixture!("window");
const PALETTE: Fixture = fixture!("palette");
const N: i32 = 50_003;

struct Case {
    name: &'static str,
    fixture: Fixture,
    n: i32,
    reference: fn(i32) -> i32,
}

impl Case {
    const fn new(name: &'static str, fixture: Fixture, reference: fn(i32) -> i32) -> Self {
        Self {
            name,
            fixture,
            n: N,
            reference,
        }
    }

    const fn with_size(self, n: i32) -> Self {
        Self { n, ..self }
    }

    fn export(&self) -> &str {
        if self.has_host_registry() {
            "array_ref_rw"
        } else {
            self.name
        }
    }

    fn has_host_registry(&self) -> bool {
        self.name == "array_ref_rw_host"
    }

    fn compile(
        &self,
        sdk: &SourceSession,
        overflow_checks: bool,
        cancel: &CancellationToken,
    ) -> Vec<u8> {
        let source = format!(
            "{}\nfn main() -> i32 {{ {}() }}\n",
            self.fixture.kagari.replace("__N__", &self.n.to_string()),
            self.export(),
        );
        let start = Instant::now();
        let artifact = compile_artifact(
            sdk,
            SourceFile::new(format!("micro_{}.kgr", self.name), source),
            overflow_checks,
            cancel,
        );
        setup("source_to_artifact", self.name, self.n, start);
        artifact
    }

    fn lua(&self) -> (Lua, Function) {
        let lua = Lua::new();
        assert_eq!(lua.globals().get::<String>("_VERSION").unwrap(), "Lua 5.4");
        let exports: Table = lua
            .load(self.fixture.lua.replace("__N__", &self.n.to_string()))
            .set_name(self.name)
            .eval()
            .unwrap();
        let entry = exports.get(self.export()).unwrap();
        (lua, entry)
    }
}

const CASES: &[Case] = &[
    Case::new("switch_dispatch", CONTROL, switch_score),
    Case::new("switch_call", CONTROL, switch_score),
    Case::new("tail_recursion", CONTROL, |n| n * (n + 1) / 2).with_size(1000),
    Case::new("call_one_arg_scalar", CONTROL, |n| 13 * n),
    Case::new("call_multi_arg_scalar", CONTROL, |n| 13 * n),
    Case::new("call_one_arg_ref", CONTROL, |n| 13 * n),
    Case::new("call_multi_arg_ref", CONTROL, |n| 13 * n),
    Case::new("nested_loop", CONTROL, nested_score).with_size(3127),
    Case::new("delta_call", DATA, delta_score),
    // Rebase at 2, 10, ... before measuring. Each suppresses exactly
    // one rising step, never the initial value or a 127 to -128 reset.
    Case::new("delta_pair", DATA, |n| delta_score(n) - (n + 5) / 8),
    Case::new("delta_window", WINDOW, window_score),
    Case::new("palette_call", PALETTE, palette_score),
    Case::new("array_i32_rw", DATA, array_score),
    Case::new("array_ref_rw", DATA, ref_array_score),
    Case::new("array_ref_rw_host", DATA, ref_array_score),
    Case::new("struct_field_flat_rw", DATA, fields_score),
    Case::new("struct_field_rw", DATA, fields_score),
    Case::new("enum_match", DATA, enum_score),
    Case::new("enum_construct_match", DATA, enum_score),
    Case::new("option_chain", DATA, option_score),
    Case::new("result_chain", DATA, result_score),
    Case::new("interface_poly", DYNAMIC, |n| {
        6 * (n / 3) + [0, 1, 3][(n % 3) as usize]
    }),
    Case::new("closure_stateless", DYNAMIC, |n| n),
    Case::new("closure_captured_read", DYNAMIC, |n| n),
    Case::new("closure_captured_cell", DYNAMIC, |n| n),
    Case::new("string_eq_equal_length", VALUES, |n| -n),
    Case::new("string_eq_different_length", VALUES, |n| -n),
    Case::new("string_eq_same_ref", VALUES, |n| n),
    Case::new("string_eq_equal_distinct", VALUES, |n| n),
    Case::new("string_concat", VALUES, |n| 164 * (n / 2) + 72 * (n % 2)),
    Case::new("alloc_short_lived_struct", VALUES, |n| n),
    Case::new("alloc_struct_reuse_control", VALUES, |n| n),
    Case::new("alloc_short_lived_enum", VALUES, |n| n),
    Case::new("float_f64_loop", VALUES, |n| 2 + 5 * (n % 2)),
    Case::new("step_flat", ABSTRACTION, |n| n),
    Case::new("step_call", ABSTRACTION, |n| n),
    Case::new("step_generic", ABSTRACTION, |n| n),
    Case::new("step_forward", ABSTRACTION, |n| n),
    Case::new("field_direct", ABSTRACTION, |n| n),
    Case::new("field_methods", ABSTRACTION, |n| n),
    Case::new("field_getter", ABSTRACTION, |n| n),
    Case::new("option_branch", ABSTRACTION, option_score),
    Case::new("result_branch", ABSTRACTION, result_score),
    Case::new("array_index", ABSTRACTION, sequence_score).with_size(50_000),
    Case::new("buffer_read", ABSTRACTION, sequence_score).with_size(50_000),
    Case::new("vec_index", ABSTRACTION, sequence_score).with_size(50_000),
    Case::new("vec_get", ABSTRACTION, sequence_score).with_size(50_000),
    Case::new("vec_iter", ABSTRACTION, sequence_score).with_size(50_000),
    Case::new("vec_each", ABSTRACTION, sequence_score).with_size(50_000),
    Case::new("vec_push_pop", ABSTRACTION, sequence_score).with_size(50_000),
    Case::new("array_push_pop", ABSTRACTION, sequence_score).with_size(50_000),
];

fn option_score(n: i32) -> i32 {
    3 * ((n + 1) / 2)
}

fn result_score(n: i32) -> i32 {
    option_score(n) - 7 * (n / 2)
}

fn sequence_score(n: i32) -> i32 {
    assert_eq!(n % 8, 0);
    36 * (n / 8)
}

fn switch_score(n: i32) -> i32 {
    let scores = [7, 19, 3, 29, 11, 23, 5, 17];
    (n / 8) * scores.iter().sum::<i32>() + scores[..(n % 8) as usize].iter().sum::<i32>()
}

fn nested_score(n: i32) -> i32 {
    120 * n + 16 * (0..n).map(|row| row % 32).sum::<i32>()
}

fn delta_score(n: i32) -> i32 {
    // Including the final sample, each rising step contributes two.
    // The initial value and each 127 to -128 transition cancel out.
    let steps = (n - 1).max(0);
    2 * (steps - steps / 256)
}

fn window_score(n: i32) -> i32 {
    // A four-sample lag starts from zero. At phase two the just-written
    // value replaces the baseline, including across a signed reset.
    let sample = |i: i32| if i < 0 { 0 } else { i % 256 - 128 };
    (0..n)
        .filter(|i| i % 8 != 2)
        .map(|i| (sample(i) - sample(i - 4)).abs())
        .sum::<i32>()
        + sample(n - 1)
}

fn palette_score(n: i32) -> i32 {
    // Each row supplies one tile. Keep a row-major oracle independent of
    // the grouped code keys in the script.
    let tiles = [
        b"OAJDIBNGFLCKPEMH",
        b"BFCIADOEMKJPGLNH",
        b"LKCJBMIAHPGDFONE",
        b"IMGFJDPHELOACNKB",
        b"JLFMBEPIKDONGAHC",
        b"ADHLBMJGEKFPNICO",
        b"HEMKABODJCINPFGL",
        b"BNJGAKIODMFPEHCL",
        b"PGCBEHJNKLOAIDFM",
        b"CGMFBPIHDKALEONJ",
        b"KBNMLPJAOEDHFGIC",
        b"NILJOFEDCGAMHKBP",
        b"AEOPBILFKDNGJCMH",
        b"MDNKFJAIBLOHGPEC",
        b"JCOHLFMAPGIENDBK",
        b"GEFACMBNJHDIPKLO",
    ];
    (0..n)
        .map(|i| i ^ i32::from(tiles[i as usize / 16 % 16][i as usize % 16]))
        .sum()
}

fn array_score(n: i32) -> i32 {
    7 * (n / 256) + i32::from(n % 256 > 0) + 2 * i32::from(n % 256 > 127)
}

fn ref_array_score(n: i32) -> i32 {
    let mut values = [1, 2, 1, 2, 1, 2, 1, 2, 3];
    values.rotate_right(((n / 8) % 9) as usize);
    let tail = (n % 8) as usize;
    let (first, carry) = if tail == 0 {
        (values[0], values[8])
    } else {
        (values[8], values[tail - 1])
    };
    first + 2 * values[7] + 4 * carry
}

fn fields_score(n: i32) -> i32 {
    5 + 3 * (n / 2) + n % 2
}

fn enum_score(n: i32) -> i32 {
    2 * ((n + 1) / 2) + 3 * (n / 2)
}

fn named_case(name: &str) -> &'static Case {
    CASES
        .iter()
        .find(|case| case.name == name)
        .unwrap_or_else(|| panic!("unknown micro case: {name:?}"))
}

fn selected_cases(options: &Options) -> Vec<&'static Case> {
    if let Some(name) = &options.profile {
        return vec![named_case(name)];
    }
    let mut cases: Vec<_> = CASES.iter().collect();
    if let Some(only) = &options.only {
        let mut names = HashSet::new();
        for name in only.split(',') {
            assert!(
                names.insert(named_case(name).name),
                "duplicate micro case: {name}"
            );
        }
        cases.retain(|case| names.contains(case.name));
    }
    if options.reverse {
        cases.reverse();
    }
    cases
}

pub(super) fn run(options: &Options) {
    let cases = selected_cases(options);
    for fixture in [CONTROL, DATA, DYNAMIC, VALUES, ABSTRACTION, WINDOW, PALETTE] {
        emit_fixture(
            options.fixture_evidence,
            &format!("micro_ops/{}.kgr", fixture.stem),
            fixture.kagari,
        );
        emit_fixture(
            options.fixture_evidence,
            &format!("micro_ops/{}.lua", fixture.stem),
            fixture.lua,
        );
    }
    let cancel = CancellationToken::default();
    if let Some(MicroKbc::Emit(directory)) = &options.kbc {
        let mut entries =
            fs::read_dir(directory).expect("--emit-kbc requires an existing directory");
        assert!(
            entries.next().is_none(),
            "--emit-kbc requires an empty directory"
        );
    }
    let sdk = LazyCell::new(|| {
        SourceSession::standard(None, &cancel).expect("standard benchmark sources")
    });
    let mut standard = None;
    let mut with_host = None;
    for case in cases {
        let artifact = match &options.kbc {
            Some(MicroKbc::Load(directory)) => {
                let path = directory.join(format!("{}.kbc", case.name));
                let start = Instant::now();
                let bytes = fs::read(&path)
                    .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
                setup("artifact_read", case.name, case.n, start);
                bytes
            }
            Some(MicroKbc::Emit(directory)) => {
                let bytes = case.compile(&sdk, options.overflow_checks, &cancel);
                let path = directory.join(format!("{}.kbc", case.name));
                File::create_new(&path)
                    .and_then(|mut file| file.write_all(&bytes))
                    .unwrap_or_else(|error| panic!("write {}: {error}", path.display()));
                continue;
            }
            None => case.compile(&sdk, options.overflow_checks, &cancel),
        };
        // Configuring JIT consumes the case's engine after all routes use its
        // exact installation. Paired and diagnostic cases keep reusing theirs.
        let (slot, install): (_, fn(&CancellationToken) -> Engine) = if case.has_host_registry() {
            (&mut with_host, host_engine)
        } else {
            (&mut standard, standard_engine)
        };
        let engine = slot.take().unwrap_or_else(|| install(&cancel));
        *slot = run_case(case, options, artifact, engine, &cancel);
    }
}

fn run_case(
    case: &Case,
    options: &Options,
    artifact: Vec<u8>,
    engine: Engine,
    cancel: &CancellationToken,
) -> Option<Engine> {
    let Case {
        name, n, reference, ..
    } = *case;
    let start = Instant::now();
    let verified = verify_artifact(&artifact, cancel);
    setup("artifact_prepare", name, n, start);
    assert_eq!(
        verified.program().overflow.is_checked(),
        options.overflow_checks,
        "{name}: artifact and requested integer policy differ"
    );
    let start = Instant::now();
    let program = engine.link(verified, cancel).expect("micro ops link");
    setup("program_link", name, n, start);

    let start = Instant::now();
    let mut limits = RuntimeLimits::default();
    if name == "tail_recursion" && options.micro_counts.is_none() {
        // Even the CallFrame records alone for 1000 calls would exceed
        // this storage. The ordinary route must reuse the tail frame.
        limits.max_stack_bytes = 1024;
    }
    let mut runtime = program.runtime(limits);
    setup("runtime_init", name, n, start);
    let expected = reference(n);
    if options.profile.is_some() {
        profile::run(name, expected, || run_entry(&mut runtime, cancel));
        return Some(engine);
    }
    let lua = (!options.kagari_only).then(|| case.lua());
    if let Some(directory) = &options.micro_counts {
        let (lua, entry) = lua.expect("micro counts require Lua");
        fs::write(directory.join(format!("{name}.kbc")), artifact)
            .expect("write micro evidence artifact");
        println!("PROFILE_WORKLOAD,{name}");
        profile::count_lua(&lua, &entry, expected);
        profile::count_entry(&mut runtime, expected);
        return Some(engine);
    }
    let execute_lua = || {
        let (_, entry) = lua.as_ref().expect("Lua route enabled");
        entry.call::<i32>(()).expect("micro ops Lua execution")
    };
    if options.compare_native() {
        let report = Report { name, size: n };
        let case = ComparisonCase {
            report,
            batch: 1,
            expected,
        };
        Comparison::prepare(
            &program,
            engine,
            &artifact,
            report,
            limits,
            cancel,
            options.aot,
        )
        .measure(options, case, Entry::Main, &mut runtime, execute_lua);
        return None;
    }
    let mut execute = |route: &str| match route {
        "lua54" => execute_lua(),
        _ => run_entry(&mut runtime, cancel),
    };
    warm_pair(options, name, expected, &mut execute);
    measure_pair(options, name, n, expected, execute);
    Some(engine)
}

fn standard_engine(cancel: &CancellationToken) -> Engine {
    portable::installation(
        portable::InstallationOptions {
            output: Some(unused_output()),
            ..Default::default()
        },
        cancel,
    )
    .expect("standard benchmark providers")
    .into_engine()
}

fn host_engine(cancel: &CancellationToken) -> Engine {
    let identity = ModuleIdentity::root("micro-host");
    let declaration = DefinitionId::root(identity.clone())
        .and_then(|root| root.child(DefinitionKind::HostType, "Marker", 0))
        .unwrap();
    let provider = ExecutableModule {
        identity,
        host_schemas: vec![TypeDeclaration {
            declaration: declaration.clone(),
            definition: TypeDef {
                name: "Marker".into(),
                kind: TypeDefKind::Host(HostTypePolicy {
                    ownership: HostTypeOwnership::HostRoot,
                    reflection: HostReflectionPolicy::Metadata,
                }),
                generic_params: vec![],
                bounds: vec![],
                fields: vec![],
                variants: vec![],
            },
        }],
        native_declarations: vec![],
        native_storage: vec![],
        host_fields: vec![],
    };
    let bundled = portable::installation(
        portable::InstallationOptions {
            output: Some(unused_output()),
            ..Default::default()
        },
        cancel,
    )
    .unwrap();
    let (engine, _) = HostPackage::install_with_providers(
        bundled,
        slice::from_ref(&provider),
        cancel,
        |package| package.bind_type::<()>(&declaration),
    )
    .unwrap();
    engine
}
