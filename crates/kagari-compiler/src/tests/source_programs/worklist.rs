//! Bounded scheduling measurements and post-migration no-regeneration contracts.
//!
//! Run measurements with `--ignored --nocapture --test-threads=1`. Each sample
//! builds fresh deterministic sources and checked inputs; no compiler-output cache
//! is reused. Source checking and lowering have separate clocks. History creation,
//! bytecode emission, KBC export, and Rust build time are excluded from the MIR
//! lowering clock. Counts include test-only hook overhead, not speed gates.
//! Encoded KBC bytes measure output size, not peak memory. Process peak RSS from
//! an external runner also includes checking, history, encoding and allocator
//! retention; it cannot be attributed to lowering or an individual sample here.

use super::{checked, insert, update_demands::history};
use crate::tests::common::{bare_compilation, compilation};
use crate::{
    bytecode::lower_program_to_bytecode,
    source::{
        admission::CheckedCompilation,
        lower::instances::MirLoweringOptions,
        program::lower_program_with_demands,
        work_metrics::{self, Snapshot},
    },
};
use kagari_bytecode::artifact::KbcArtifact;
use kagari_exec::{
    exec_types::{GeneratedEntry, PublicItem},
    updates::BodyClassification,
};
use kagari_mir::program::VerifiedMirProgram;
use kagari_sema::db::SemanticDb;
use kagari_source::{identity::FileId, source_database::SourceDatabase};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::{
    collections::HashSet,
    fmt::Write,
    time::{Duration, Instant},
};

const SIZES: [usize; 3] = [2, 4, 8];
const REPETITIONS: usize = 3;

#[derive(Clone, Copy, Debug)]
enum Shape {
    Tiny,
    Chain(usize),
    Fanout(usize),
}

struct Fixture {
    sources: SourceDatabase,
    root: FileId,
    replacement: String,
    expected_bodies: usize,
}

fn fixture(shape: Shape) -> Fixture {
    let mut sources = SourceDatabase::default();
    let mut imports = String::new();
    let (entry, expected_bodies) = match shape {
        Shape::Tiny => ("7".to_owned(), 1),
        Shape::Chain(size) => {
            assert!((1..=8).contains(&size));
            for index in 0..size {
                let text = if index + 1 == size {
                    "pub fn pass<T>(value: T) -> T { value }".to_owned()
                } else {
                    format!(
                        "use pkg::chain{}; pub fn pass<T>(value: T) -> T {{ chain{}::pass(value) }}",
                        index + 1,
                        index + 1,
                    )
                };
                insert(&mut sources, &format!("chain{index}"), &text);
            }
            imports.push_str("use pkg::chain0; ");
            ("chain0::pass(7)".to_owned(), size + 1)
        }
        Shape::Fanout(size) => {
            assert!((1..=8).contains(&size));
            insert(
                &mut sources,
                "leaf",
                "pub fn pass<T>(value: T) -> T { value }",
            );
            let mut calls = Vec::new();
            for index in 0..size {
                insert(
                    &mut sources,
                    &format!("branch{index}"),
                    "use pkg::leaf; pub fn pass<T>(value: T) -> T { leaf::pass(value) }",
                );
                write!(imports, "use pkg::branch{index}; ").unwrap();
                calls.push(format!("branch{index}::pass(7)"));
            }
            (calls.join(" + "), size + 2)
        }
    };
    let root = insert(
        &mut sources,
        "root",
        &format!("{imports}fn main() -> i32 {{ {entry} }}"),
    );
    Fixture {
        sources,
        root,
        // Imports preserve the checked dependency closure; only demands disappear.
        replacement: format!("{imports}fn main() -> i32 {{ 0 }}"),
        expected_bodies,
    }
}

struct Measurement {
    program: VerifiedMirProgram,
    counts: Snapshot,
    checking: Duration,
    lowering: Duration,
}

fn measure(mut fixture: Fixture, retained: bool, options: MirLoweringOptions) -> Measurement {
    // The synthetic scalar fixtures have no foundation or native dependencies.
    let check = |sources: &SourceDatabase| {
        SemanticDb::default()
            .snapshot(sources.snapshot(), &options.cancel)
            .unwrap()
            .check_program(fixture.root, &options.cancel)
            .unwrap()
    };
    let prior = retained.then(|| {
        let original =
            lower_program_with_demands(&bare_compilation(&check(&fixture.sources)), &options, None)
                .unwrap();
        let prior = history(&original);
        insert(&mut fixture.sources, "root", &fixture.replacement);
        prior
    });
    let start = Instant::now();
    let source = check(&fixture.sources);
    let checking = start.elapsed();
    work_metrics::reset();
    let start = Instant::now();
    let program = match prior {
        Some((demands, headers)) => lower_program_with_demands(
            &bare_compilation(&source),
            &options,
            Some((&demands, &headers)),
        ),
        None => lower_program_with_demands(&bare_compilation(&source), &options, None),
    }
    .unwrap();
    let lowering = start.elapsed();
    let counts = work_metrics::snapshot();
    assert_eq!(body_count(&program), fixture.expected_bodies);
    assert_eq!(unique_bodies(&program), fixture.expected_bodies);
    assert!(
        counts.initializations > 0,
        "module initialization hook missing"
    );
    assert!(counts.bodies > 0, "body generation hook missing");

    assert!(counts.rounds > 0, "scheduling pass hook missing");
    Measurement {
        program,
        counts,
        checking,
        lowering,
    }
}

fn body_count(program: &VerifiedMirProgram) -> usize {
    program.modules().iter().map(|m| m.functions.len()).sum()
}

fn unique_bodies(program: &VerifiedMirProgram) -> usize {
    // Output placement matters: a foreign authored body can belong to a distinct
    // output module. Local vector positions are not semantic instance identities.
    program
        .modules()
        .iter()
        .flat_map(|module| {
            module
                .functions
                .iter()
                .map(|function| (&module.identity, &function.instance))
        })
        .collect::<HashSet<_>>()
        .len()
}

fn assert_no_regeneration(program: &VerifiedMirProgram, counts: Snapshot) {
    assert_eq!(
        counts.initializations,
        program.modules().len(),
        "initialize each authoring module once",
    );
    assert_eq!(
        counts.bodies,
        unique_bodies(program),
        "generate each emitted body once, including generated descendants",
    );
    assert_eq!(
        counts.scanned_bodies,
        unique_bodies(program),
        "extract scheduling uses once per completed body",
    );
    assert_eq!(
        counts.candidates, 1,
        "assemble and verify one closed candidate"
    );
}

fn wrapper_count(program: &VerifiedMirProgram, owner: &str) -> usize {
    let module = program
        .modules()
        .iter()
        .find(|module| module.identity.path_eq(&[owner]))
        .unwrap();
    let tables = module
        .abi
        .public_items
        .iter()
        .filter_map(|item| match item {
            PublicItem::InterfaceTable(table) if table.key.is_bridge() => Some(table.key.clone()),
            _ => None,
        })
        .collect::<HashSet<_>>();
    let wrappers = module.functions.iter().filter(|function| {
        matches!(function.instance.generated.as_deref(), Some(GeneratedEntry::BridgeWrapper(wrapper)) if tables.contains(&wrapper.table))
    });
    let mut count = 0;
    for function in wrappers {
        assert!(program.update_evidence().bodies.iter().any(|body| {
            matches!(&body.classification, BodyClassification::IntrinsicAdapter(identity)
                if identity == &function.instance)
        }));
        count += 1;
    }
    count
}

fn has_late_body(program: &VerifiedMirProgram) -> bool {
    program.modules().iter().any(|module| {
        module.identity.path_eq(&["provider"])
            && module.functions.iter().any(|function| {
                function
                    .instance
                    .declaration
                    .name()
                    .is_some_and(|name| name == "late")
                    && function.instance.arguments == [Ty::builtin(BuiltinType::I32)]
            })
    })
}

fn late_bridge_candidate() -> (VerifiedMirProgram, Snapshot) {
    let mut sources = SourceDatabase::default();
    let provider = "pub fn late<T>(value: T) -> T { value }";
    insert(&mut sources, "provider", provider);
    let root = insert(
        &mut sources,
        "root",
        "use pkg::provider; fn main() -> i32 { provider::late(7) }",
    );
    let original = lower_program_with_demands(
        &compilation(&checked(&sources, root)),
        &Default::default(),
        None,
    )
    .unwrap();
    assert!(has_late_body(&original));
    let (demands, headers) = history(&original);

    // Introduce the tuple bridge only in the candidate. Historical tuple bridge
    // correspondence is a separate update defect, not this scheduling contract.
    insert(
        &mut sources,
        "provider",
        &format!("use std::hash::Hash; {provider} pub fn early() -> Hash {{ (7, true) }}"),
    );
    insert(
        &mut sources,
        "root",
        "use pkg::provider; fn main() -> i32 { 0 }",
    );
    let source = checked(&sources, root);
    let without_history =
        lower_program_with_demands(&compilation(&source), &Default::default(), None).unwrap();
    let wrappers = wrapper_count(&without_history, "provider");
    assert!(
        wrappers > 0,
        "ordinary roots must emit an interface wrapper"
    );
    assert!(!has_late_body(&without_history));

    // The ordinary root emits its wrapper before retained coverage requests the
    // missing generic body in that same output module. The resumed planner must
    // neither regenerate the wrapper nor confuse its output slot with a body.
    work_metrics::reset();
    let candidate = lower_program_with_demands(
        &compilation(&source),
        &Default::default(),
        Some((&demands, &headers)),
    )
    .unwrap();
    let counts = work_metrics::snapshot();
    assert!(has_late_body(&candidate));
    assert_eq!(wrapper_count(&candidate, "provider"), wrappers);
    assert_eq!(body_count(&candidate), body_count(&without_history) + 1);
    lower_program_to_bytecode(&candidate, &Default::default()).unwrap();
    (candidate, counts)
}

fn assert_fixed_slot_box_layout(program: &VerifiedMirProgram) {
    let provider = program
        .modules()
        .iter()
        .find(|module| module.identity.path_eq(&["provider"]))
        .unwrap();
    let methods = provider
        .functions
        .iter()
        .filter(|function| function.instance.declaration.name() == Some("wrap"))
        .collect::<Vec<_>>();
    let [method] = methods.as_slice() else {
        panic!("expected one fixed-slot method, got {}", methods.len());
    };
    let boolean = Ty::builtin(BuiltinType::Bool);
    assert_eq!(method.semantic.params.get(&1), Some(&boolean));
    let layout = provider
        .structures
        .iter()
        .find(|layout| {
            layout.declaration.name() == Some("Box") && layout.arguments == [boolean.clone()]
        })
        .expect("fixed method must carry a concrete Box<bool> layout");
    assert_eq!(layout.fields.len(), 1);
    assert_eq!(layout.fields[0].ty, boolean);
    assert!(matches!(
        method.semantic.result.as_ref().map(Ty::kind),
        Some(TyKind::Struct(result))
            if result.declaration == layout.declaration && result.arguments == layout.arguments
    ));
    assert!(
        provider
            .structures
            .iter()
            .all(|layout| layout.arguments.iter().all(Ty::is_concrete))
    );
}

fn late_layout_candidate() -> (VerifiedMirProgram, Snapshot) {
    let mut sources = SourceDatabase::default();
    insert(
        &mut sources,
        "provider",
        include_str!("../../../tests/fixtures/updates/fixed-slot-layout-provider.kgr"),
    );
    let root = insert(
        &mut sources,
        "root",
        include_str!("../../../tests/fixtures/updates/fixed-slot-layout-live.kgr"),
    );
    let cancel = Default::default();
    let check = |sources: &SourceDatabase| {
        SemanticDb::default()
            .snapshot(sources.snapshot(), &cancel)
            .unwrap()
            .check_program(root, &cancel)
            .unwrap()
    };
    let source = check(&sources);
    let input = CheckedCompilation::from_core_image_source(&source, &[], &cancel).unwrap();
    let original = lower_program_with_demands(&input, &Default::default(), None).unwrap();
    assert!(has_late_body(&original));
    let (demands, headers) = history(&original);
    insert(
        &mut sources,
        "root",
        include_str!("../../../tests/fixtures/updates/fixed-slot-layout-candidate.kgr"),
    );
    let source = check(&sources);
    let input = CheckedCompilation::from_core_image_source(&source, &[], &cancel).unwrap();
    let without_history = lower_program_with_demands(&input, &Default::default(), None).unwrap();
    assert_fixed_slot_box_layout(&without_history);
    assert!(!has_late_body(&without_history));
    lower_program_to_bytecode(&without_history, &Default::default())
        .expect("fixed-slot source-only control must lower to bytecode");
    work_metrics::reset();
    let candidate =
        lower_program_with_demands(&input, &Default::default(), Some((&demands, &headers)))
            .unwrap();
    let counts = work_metrics::snapshot();
    assert_fixed_slot_box_layout(&candidate);
    assert!(has_late_body(&candidate));
    assert!(candidate.modules().iter().any(|module| {
        module.identity.path_eq(&["provider"])
            && module.structures.iter().any(|layout| {
                layout.arguments == [Ty::builtin(BuiltinType::I32)]
                    && layout.fields[0].ty == Ty::builtin(BuiltinType::I32)
            })
    }));
    assert_eq!(body_count(&candidate), body_count(&without_history) + 1);
    lower_program_to_bytecode(&candidate, &Default::default()).unwrap();
    (candidate, counts)
}

#[test]
fn worklist_interface_wrapper_survives_late_retained_body_without_regeneration() {
    let (candidate, counts) = late_bridge_candidate();
    assert_no_regeneration(&candidate, counts);
}

#[test]
fn worklist_fixed_slot_layout_survives_late_retained_body_without_regeneration() {
    let (candidate, counts) = late_layout_candidate();
    assert_no_regeneration(&candidate, counts);
}

#[test]
#[ignore = "bounded measurement; run explicitly with --ignored --nocapture --test-threads=1"]
fn bounded_worklist_measurements() {
    println!(
        "shape,retained,repetition,check_us,lower_us,bytecode_us,kbc_export_us,initializations,body_generations,candidate_builds,scheduling_passes,modules,unique_bodies,mir_instructions,kbc_bytes,scanned_bodies,collection_us,candidate_us"
    );
    for shape in [Shape::Tiny]
        .into_iter()
        .chain(SIZES.map(Shape::Chain))
        .chain(SIZES.map(Shape::Fanout))
    {
        for retained in [false, true] {
            if retained && matches!(shape, Shape::Tiny) {
                continue;
            }
            let mut first_bytes = None;
            for repetition in 0..REPETITIONS {
                let measurement = measure(fixture(shape), retained, Default::default());
                assert_no_regeneration(&measurement.program, measurement.counts);
                let program = &measurement.program;
                let instructions: usize = program
                    .modules()
                    .iter()
                    .flat_map(|module| &module.functions)
                    .flat_map(|function| &function.blocks)
                    .map(|block| block.instructions.len() + usize::from(block.terminator.is_some()))
                    .sum();
                let cancel = Default::default();
                let start = Instant::now();
                let code = lower_program_to_bytecode(program, &cancel).unwrap();
                let bytecode_time = start.elapsed();
                let start = Instant::now();
                let bytes = KbcArtifact::from_verified(code, Default::default(), &cancel)
                    .unwrap()
                    .to_bytes()
                    .unwrap();
                let export_time = start.elapsed();
                if let Some(first) = &first_bytes {
                    assert_eq!(
                        &bytes, first,
                        "non-deterministic KBC for {shape:?}, retained={retained}"
                    );
                }
                println!(
                    "{shape:?},{retained},{repetition},{},{},{},{},{},{},{},{},{},{},{instructions},{},{},{},{}",
                    measurement.checking.as_micros(),
                    measurement.lowering.as_micros(),
                    bytecode_time.as_micros(),
                    export_time.as_micros(),
                    measurement.counts.initializations,
                    measurement.counts.bodies,
                    measurement.counts.candidates,
                    measurement.counts.rounds,
                    program.modules().len(),
                    unique_bodies(program),
                    bytes.len(),
                    measurement.counts.scanned_bodies,
                    measurement.counts.collection_work.as_micros(),
                    measurement.counts.candidate_work.as_micros(),
                );
                first_bytes.get_or_insert(bytes);
            }
        }
    }
}

#[test]
fn worklist_chain_and_converging_demands_do_not_regenerate_bodies() {
    for shape in [Shape::Tiny, Shape::Chain(4), Shape::Fanout(4)] {
        let measurement = measure(fixture(shape), false, Default::default());
        assert_no_regeneration(&measurement.program, measurement.counts);
    }
}

#[test]
fn worklist_retained_demands_do_not_regenerate_bodies() {
    for (shape, options) in [
        (Shape::Chain(4), MirLoweringOptions::default()),
        (
            Shape::Fanout(4),
            MirLoweringOptions {
                optimization: Default::default(),
                ..Default::default()
            },
        ),
    ] {
        let measurement = measure(fixture(shape), true, options);
        assert_no_regeneration(&measurement.program, measurement.counts);
    }
}

#[test]
fn worklist_recursive_dependency_reuses_the_admitted_body() {
    let mut sources = SourceDatabase::default();
    insert(
        &mut sources,
        "recursive",
        "pub fn repeat<T>(value: T, n: i32) -> T { if n == 0 { value } else { repeat(value, n - 1) } }",
    );
    let root = insert(
        &mut sources,
        "root",
        "use pkg::recursive; fn main() -> i32 { recursive::repeat(7, 3) }",
    );
    let measurement = measure(
        Fixture {
            sources,
            root,
            replacement: String::new(),
            expected_bodies: 2,
        },
        false,
        Default::default(),
    );
    assert_no_regeneration(&measurement.program, measurement.counts);
}
