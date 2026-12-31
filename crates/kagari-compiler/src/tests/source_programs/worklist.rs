//! Bounded scheduling measurements and post-migration no-regeneration contracts.
//!
//! Run measurements with `--ignored --nocapture --test-threads=1`. Each sample
//! builds fresh deterministic sources and checked inputs; no compiler-output cache
//! is reused. Source checking and lowering have separate clocks.
//! Bytecode emission, KBC export, and Rust build time are excluded from the MIR
//! lowering clock. Counts include test-only hook overhead, not speed gates.
//! Encoded KBC bytes measure output size, not peak memory. Process peak RSS from
//! an external runner also includes checking, encoding and allocator
//! retention; it cannot be attributed to lowering or an individual sample here.

use super::{artifact_bytes, checked, compact, insert, stripped};
use crate::bytecode::compact_emit::emit_with_jobs;
use crate::source::{
    admission::CheckedCompilation,
    lower::instances::MirLoweringOptions,
    program::{lower_program, prepare_program},
    reuse::{self, Previous, Record},
    work_metrics::{self, Snapshot},
};
use crate::tests::common::{bare_compilation, body_session, compilation};
use kagari_bytecode::{
    artifact::{ArtifactKind, CompactArtifact},
    program::Origin,
    verify::VerifiedCompactProgram,
};
use kagari_exec::{
    exec_types::{GeneratedEntry, PublicItem},
    updates::BodyClassification,
};
use kagari_mir::{
    passes::OptLevel,
    program::{ProgramError, ProgramErrorKind, VerifiedMirProgram},
};
use kagari_sema::db::SemanticDb;
use kagari_source::{identity::FileId, source_database::SourceDatabase};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::{
    collections::HashSet,
    fmt::Write,
    num::NonZeroUsize,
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
        expected_bodies,
    }
}

struct Measurement {
    program: VerifiedMirProgram,
    counts: Snapshot,
    checking: Duration,
    lowering: Duration,
}

fn measure(fixture: Fixture, options: MirLoweringOptions) -> Measurement {
    // The synthetic scalar fixtures have no foundation or native dependencies.
    let check = |sources: &SourceDatabase| {
        SemanticDb::default()
            .snapshot(sources.snapshot(), &options.cancel)
            .unwrap()
            .check_program(fixture.root, &options.cancel)
            .unwrap()
    };
    let start = Instant::now();
    let source = check(&fixture.sources);
    let checking = start.elapsed();
    work_metrics::reset();
    let start = Instant::now();
    let program = lower_program(&bare_compilation(&source), &options).unwrap();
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
    let shared = "use std::hash::Hash; use pkg::provider; pub fn also() -> Hash { (8, false) }";
    insert(
        &mut sources,
        "provider",
        &format!("use std::hash::Hash; {provider} pub fn early() -> Hash {{ (7, true) }}"),
    );
    let root = insert(
        &mut sources,
        "root",
        &format!("{shared} fn main() -> i32 {{ 0 }}"),
    );
    let source = checked(&sources, root);
    let early = lower_program(&compilation(&source), &Default::default()).unwrap();
    let wrappers = wrapper_count(&early, "provider");
    assert!(
        wrappers > 0,
        "ordinary roots must emit an interface wrapper"
    );
    assert!(!has_late_body(&early));

    // The foreign call reaches the provider after its ordinary root emits a wrapper.
    insert(
        &mut sources,
        "root",
        &format!("{shared} fn main() -> i32 {{ provider::late(7) }}"),
    );
    let source = checked(&sources, root);
    let input = compilation(&source);
    let options = MirLoweringOptions::default();
    let cancel = &options.cancel;
    let serial = lower_program(&input, &options).unwrap();
    let jobs = NonZeroUsize::new(4).unwrap();
    // All initial workers finished but no candidate may escape if a host
    // cancels at the optimization boundary. Retry with the same checked input.
    let stop = MirLoweringOptions::default();
    assert!(matches!(
        prepare_program(&input, &stop, jobs)
            .unwrap()
            .verify(Some(&|| stop.cancel.cancel())),
        Err(ProgramError {
            kind: ProgramErrorKind::Cancelled,
            ..
        })
    ));
    work_metrics::reset();
    let candidate = prepare_program(&input, &options, jobs)
        .unwrap()
        .verify(None)
        .unwrap();
    let counts = work_metrics::snapshot();
    let emitted = emit_with_jobs(&candidate, OptLevel::None, jobs, cancel).unwrap();
    assert_eq!(wrapper_count(&candidate, "root"), wrappers);
    assert_eq!(body_count(&candidate) - emitted.functions.len(), wrappers);
    let verified = VerifiedCompactProgram::new(emitted, cancel).unwrap();
    let bytes = CompactArtifact::from_verified(verified, cancel)
        .unwrap()
        .to_bytes(cancel)
        .unwrap();
    assert_eq!(bytes, artifact_bytes(&serial, cancel));
    assert!(has_late_body(&candidate));
    assert_eq!(wrapper_count(&candidate, "provider"), wrappers);
    assert_eq!(body_count(&candidate), body_count(&early) + 1);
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
        include_str!("../../../tests/fixtures/updates/fixed-slot-layout-candidate.kgr"),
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
    let early = lower_program(&input, &Default::default()).unwrap();
    assert_fixed_slot_box_layout(&early);
    assert!(!has_late_body(&early));
    stripped(&early, &Default::default());
    insert(
        &mut sources,
        "root",
        include_str!("../../../tests/fixtures/updates/fixed-slot-layout-live.kgr"),
    );
    let source = check(&sources);
    let input = CheckedCompilation::from_core_image_source(&source, &[], &cancel).unwrap();
    work_metrics::reset();
    let candidate = lower_program(&input, &Default::default()).unwrap();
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
    assert_eq!(body_count(&candidate), body_count(&early) + 1);
    stripped(&candidate, &Default::default());
    (candidate, counts)
}

#[test]
fn closed_edits_rebuild_pools_and_leave_demand_changes_to_the_scheduler() {
    let mut sources = SourceDatabase::default();
    let root = insert(
        &mut sources,
        "root",
        "use pkg::rules; fn main() -> i64 { rules::adjust(1i64) + rules::RATE }",
    );
    let options = MirLoweringOptions::default();
    let cancel = &options.cancel;
    let (mut inputs, mut bytes) = (vec![], vec![]);
    // Split and merge pool slots, shift later origins, then introduce and
    // remove an erased demand. A hit must do real work on only the two leaves.
    for (literal, formula, hit) in [
        ("7i64", "n", false),
        ("111i64", "n + 9i64", true),
        ("9i64", "n + 7i64", true),
        ("if false { id(5i64) } else { 9i64 }", "n + 7i64", false),
        ("9i64", "n + 7i64", false),
        // This intrinsic still introduces Ordering and Option layouts.
        ("if false < true { 1i64 } else { 9i64 }", "n + 7i64", false),
    ] {
        insert(
            &mut sources,
            "rules",
            &format!(
                "pub const RATE: i64 = 12; fn get() -> i64 {{ {literal} }}
             pub fn adjust(n: i64) -> i64 {{ {formula} }}
             fn id<T>(x: T) -> T {{ x }} fn keep() -> i64 {{ get() + 7i64 }}"
            ),
        );
        let checked = checked(&sources, root);
        let mut program = compilation(&checked);
        let mir = lower_program(&program, &options).unwrap();
        let verified = VerifiedCompactProgram::new(compact(&mir, cancel), cancel).unwrap();
        let artifact = CompactArtifact::from_verified(verified, cancel).unwrap();
        let fresh = artifact.to_bytes(cancel).unwrap();
        let previous = Previous::new(&inputs, &bytes, &[], None, cancel);
        let session = body_session(&program, cancel);
        if hit && literal == "111i64" {
            for (data, image) in [
                (&inputs[..], fresh.as_slice()),
                (&inputs[..inputs.len() - 1], bytes.as_slice()),
                (&inputs[..], &bytes[..bytes.len() - 1]),
            ] {
                let invalid = Previous::new(data, image, &[], None, cancel);
                assert!(
                    reuse::rebuild(&mut program, &options, &session, invalid, || {}, || {})
                        .unwrap()
                        .1
                        .is_none()
                );
            }
        }
        work_metrics::reset();
        let (next, result) =
            reuse::rebuild(&mut program, &options, &session, previous, || {}, || {}).unwrap();
        assert_eq!(result.is_some(), hit, "{literal}, {formula}");
        if let Some(output) = result {
            assert_eq!(work_metrics::snapshot().bodies, 2);
            let replay = CompactArtifact::from_verified(output, cancel)
                .unwrap()
                .to_bytes(cancel)
                .unwrap();
            assert!(
                replay == fresh,
                "pool values, exports and debug positions must all match"
            );
        }
        let mut pending = Some(next);
        if inputs.is_empty() {
            let mut graph = artifact.program().program().clone();
            let point = graph
                .functions
                .iter_mut()
                .flat_map(|body| &mut body.debug.origins)
                .next()
                .unwrap();
            point.origin = Origin::Synthetic;
            let verified = VerifiedCompactProgram::new(graph, cancel).unwrap();
            assert!(verified.diagnostics_preserved());
            let normalized = CompactArtifact::from_verified(verified, cancel).unwrap();
            let (_, record) = Record::encode_delivery(
                &mut pending,
                &normalized,
                ArtifactKind::Package,
                false,
                cancel,
            )
            .unwrap();
            assert!(record.is_none());
            assert!(pending.is_some());
        }
        let (mut files, bound) = Record::encode_delivery(
            &mut pending,
            &artifact,
            ArtifactKind::Package,
            false,
            cancel,
        )
        .unwrap();
        bytes = files.remove(0).bytes;
        assert_eq!(bytes, fresh);
        inputs = bound.unwrap();
    }
}

#[test]
fn worklist_interface_wrapper_survives_late_foreign_body_without_regeneration() {
    let (candidate, counts) = late_bridge_candidate();
    assert_no_regeneration(&candidate, counts);
}

#[test]
fn worklist_fixed_slot_layout_survives_late_foreign_body_without_regeneration() {
    let (candidate, counts) = late_layout_candidate();
    assert_no_regeneration(&candidate, counts);
}

#[test]
#[ignore = "bounded measurement; run explicitly with --ignored --nocapture --test-threads=1"]
fn bounded_worklist_measurements() {
    println!(
        "shape,repetition,check_us,lower_us,bytecode_us,kbc_export_us,initializations,body_generations,candidate_builds,scheduling_passes,modules,unique_bodies,mir_instructions,kbc_bytes,scanned_bodies,collection_us,candidate_us"
    );
    for shape in [Shape::Tiny]
        .into_iter()
        .chain(SIZES.map(Shape::Chain))
        .chain(SIZES.map(Shape::Fanout))
    {
        let mut first_bytes = None;
        for repetition in 0..REPETITIONS {
            let measurement = measure(fixture(shape), Default::default());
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
            let code = VerifiedCompactProgram::new(compact(program, &cancel), &cancel).unwrap();
            let bytecode_time = start.elapsed();
            let start = Instant::now();
            let bytes = CompactArtifact::from_verified(code, &cancel)
                .unwrap()
                .to_bytes(&cancel)
                .unwrap();
            let export_time = start.elapsed();
            if let Some(first) = &first_bytes {
                assert_eq!(&bytes, first, "non-deterministic KBC for {shape:?}");
            }
            println!(
                "{shape:?},{repetition},{},{},{},{},{},{},{},{},{},{},{instructions},{},{},{},{}",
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

#[test]
fn worklist_chain_and_converging_demands_do_not_regenerate_bodies() {
    for shape in [Shape::Tiny, Shape::Chain(4), Shape::Fanout(4)] {
        let measurement = measure(fixture(shape), Default::default());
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
            expected_bodies: 2,
        },
        Default::default(),
    );
    assert_no_regeneration(&measurement.program, measurement.counts);
}
