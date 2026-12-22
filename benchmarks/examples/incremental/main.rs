//! Run with `cargo run --release -p kagari-bench --example incremental -- 7`.
//! Each paired sample starts from the same original program. The in-memory
//! session sees one prior check, never an earlier copy of the edited input.
//! The query lane uses a fresh session and only the supplied generation.

#[path = "../support/changes.rs"]
mod changes;
mod host;
mod workload;

use changes::Producer;
use kagari::{
    CompileResult,
    engine::source::{
        ArtifactOptions, SourceSession,
        driver::{
            Driver,
            incremental::{PackageProduct, QueryInputs},
        },
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::CompactArtifact;
use kagari_package::{modules::VirtualSources, project::ProjectInputs, snapshot::ProgramInputs};
use kagari_runtime::compact::Engine;
use kagari_stdlib::portable;
use std::{collections::BTreeMap, env, time::Instant};
use workload::{Edit, capture, input};

#[derive(Default)]
struct Timings(BTreeMap<(&'static str, &'static str), Vec<u128>>);

impl Timings {
    fn time<T>(&mut self, lane: &'static str, phase: &'static str, run: impl FnOnce() -> T) -> T {
        let start = Instant::now();
        let result = run();
        let elapsed = start.elapsed().as_nanos();
        self.0.entry((lane, phase)).or_default().push(elapsed);
        result
    }
}

fn measure(case: &str, samples: usize, mut run: impl FnMut(&mut Timings) -> String) {
    let counts = run(&mut Timings::default());
    let mut timings = Timings::default();
    for _ in 0..samples {
        assert_eq!(run(&mut timings), counts);
    }
    println!("case={case},{counts}");
    for ((lane, phase), times) in timings.0 {
        let mut ordered = times.clone();
        ordered.sort_unstable();
        let median = ordered[(samples - 1) / 2].midpoint(ordered[samples / 2]);
        println!("case={case},lane={lane},phase={phase},median_ns={median},samples_ns={times:?}");
    }
}

fn queries(
    source: &SourceSession,
    inputs: &ProgramInputs,
    previous: &[Vec<u8>],
) -> CompileResult<PackageProduct> {
    // Records never cross the lifetime of this executable or a change of
    // compilation options. Distinguish source/provider revisions via the SDK.
    Driver::default().build_package(
        source,
        inputs,
        ArtifactOptions::default(),
        Some(QueryInputs {
            toolchain: [23; 32],
            previous: previous.into(),
            suppliers: Default::default(),
        }),
    )
}

struct Benchmark {
    source: SourceSession,
    engine: Engine,
    cancel: CancellationToken,
    baseline: ProjectInputs,
    application: Vec<u8>,
    previous: [Vec<u8>; 1],
}

impl Benchmark {
    fn new() -> Self {
        let cancel = CancellationToken::default();
        let start = Instant::now();
        let source = SourceSession::standard(Some("/"), &cancel).unwrap();
        let source_ns = start.elapsed().as_nanos();
        let start = Instant::now();
        let engine = portable::installation(Default::default(), &cancel)
            .unwrap()
            .into_engine();
        let engine_ns = start.elapsed().as_nanos();
        println!("setup,source_ns={source_ns},engine_ns={engine_ns}");
        let baseline = capture(&Edit::Unchanged.tree(&cancel), &cancel);
        let initial = queries(&source.new_session(), input(&baseline), &[]).unwrap();
        let application = initial.artifact.to_application_bytes(&cancel).unwrap();
        let previous = [initial.generation.unwrap().bytes];
        Self {
            source,
            engine,
            cancel,
            baseline,
            application,
            previous,
        }
    }

    fn sample(&self, edit: Edit, tree: &VirtualSources, times: &mut Timings) -> String {
        let cancel = &self.cancel;
        let project = times.time("input", "discover_capture", || capture(tree, cancel));
        let inputs = input(&project);
        assert_eq!(inputs.packages().len(), 4);
        // This optional preflight probe is separate from the SDK's internal capture.
        let fingerprint = times.time("input", "fingerprint", || {
            self.source.package_fingerprint(inputs, cancel).unwrap()
        });
        let mut expected = Vec::new();
        let mut counts = String::new();
        for lane in ["fresh", "session"] {
            let source = self.source.new_session();
            if lane == "session" {
                source
                    .compile_package(input(&self.baseline), cancel)
                    .unwrap();
            }
            let driver = Driver::default();
            let analysis = times.time(lane, "analyze", || {
                driver.analyze_package(&source, inputs, cancel).unwrap()
            });
            let checked = times.time(lane, "check", || driver.check(&analysis, cancel).unwrap());
            assert_eq!(checked.package_fingerprint(), Some(fingerprint.as_str()));
            let options = ArtifactOptions::default();
            let lowered = times.time(lane, "lower_verify_mir", || {
                driver.lower(&checked, &options.lowering).unwrap()
            });
            let artifact = times.time(lane, "emit_verify_compact", || {
                lowered.into_artifact(false).unwrap()
            });
            let bytes = times.time(lane, "encode_kapp", || {
                artifact.to_application_bytes(cancel).unwrap()
            });
            let loaded = times.time(lane, "verify_kapp", || {
                CompactArtifact::from_bytes(&bytes, cancel).unwrap()
            });
            let executable = loaded.into_parts().0;
            let program = times.time(lane, "link", || {
                self.engine.link(executable, cancel).unwrap()
            });
            let mut actor = program.runtime(Default::default());
            let entry = program.bind::<(), i32>("score").unwrap();
            let value = times.time(lane, "call", || {
                actor.call_with_cancel(entry, (), cancel).unwrap()
            });
            assert_eq!(value, edit.score());
            if lane == "fresh" {
                let functions = &artifact.program().program().functions;
                let instances = functions
                    .iter()
                    .filter(|f| f.identity.declaration.name() == Some("bonus"))
                    .count();
                assert_eq!(instances, if edit == Edit::Specialization { 2 } else { 1 });
                counts = format!(
                    "kapp_bytes={},functions={},bonus_instances={instances}",
                    bytes.len(),
                    functions.len()
                );
                expected = bytes;
            } else {
                assert!(
                    bytes == expected,
                    "source session diverged from fresh build"
                );
            }
        }
        if edit != Edit::Signature {
            self.reload(inputs, edit.score(), times);
        }
        for (lane, previous) in [("empty", &[][..]), ("replay", self.previous.as_slice())] {
            let source = self.source.new_session();
            let product = times.time(lane, "build_queries", || {
                queries(&source, inputs, previous).unwrap()
            });
            assert_eq!(product.fingerprint, fingerprint);
            assert!(
                product.artifact.to_application_bytes(cancel).unwrap() == expected,
                "query result diverged from fresh build"
            );
            let generation = product.generation.unwrap();
            let bodies = generation.bodies;
            let mir = generation.mir;
            counts.push_str(&format!(
                ",{lane}_mir_reused={},{lane}_mir_retained={}",
                mir.reused, mir.retained
            ));
            counts.push_str(&format!(
                ",{lane}_checked={},{lane}_reused={},{lane}_retained={},{lane}_bytes={}",
                bodies.checked,
                bodies.reused,
                bodies.retained,
                generation.bytes.len()
            ));
        }
        counts
    }

    // Leave the edited snapshot cold until check_update. Both build controls
    // have already checked the edit in independent sessions.
    fn reload(&self, inputs: &ProgramInputs, score: i32, times: &mut Timings) {
        let cancel = &self.cancel;
        let source = self.source.new_session();
        let previous = source
            .compile_package(input(&self.baseline), cancel)
            .unwrap();
        let producer = Producer::new(&previous, cancel);
        let candidate = times.time("reload", "analyze", || {
            source.analyze_package(inputs, cancel).unwrap()
        });
        let original = CompactArtifact::from_bytes(&self.application, cancel).unwrap();
        let program = self.engine.link(original.into_parts().0, cancel).unwrap();
        let mut frozen = program.runtime(Default::default());
        let entry = program.bind::<(), i32>("score").unwrap();
        let shared = program.into_shared();
        let mut current = shared.runtime(Default::default());
        assert_eq!(current.call_with_cancel(entry, (), cancel).unwrap(), 42);
        let (update, _next) = times.time("reload", "check_prepare", || {
            producer.prepare(&shared, &candidate, cancel)
        });
        times.time("reload", "publish", || shared.publish(update).unwrap());
        let updated = times.time("reload", "call", || {
            current.call_with_cancel(entry, (), cancel).unwrap()
        });
        assert_eq!(updated, score);
        assert_eq!(frozen.call_with_cancel(entry, (), cancel).unwrap(), 42);
    }
}

fn main() {
    let samples = env::args()
        .nth(1)
        .map_or(7, |n| n.parse::<usize>().expect("sample count"));
    assert!(samples > 0);
    println!("samples={samples},warmups=1,workers=1,profile=dev,source=stripped,jit=off");
    let benchmark = Benchmark::new();
    for edit in [
        Edit::Unchanged,
        Edit::Body,
        Edit::Signature,
        Edit::Specialization,
        Edit::Shift,
    ] {
        let tree = edit.tree(&benchmark.cancel);
        measure(&format!("{edit:?}"), samples, |times| {
            benchmark.sample(edit, &tree, times)
        });
    }
    host::run(&benchmark.source, &benchmark.cancel, samples);
}
