//! Bounded same-artifact installation and actor scaling.

use super::engine;
use kagari::engine::source::{SourceSession, export};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::artifact::CompactArtifact;
use kagari_runtime::{
    compact::{Engine, Program, Runtime, RuntimeLimits, TypedFunc},
    error::RuntimeErrorKind,
};
use kagari_source::source::SourceFile;
use std::{fmt::Write, time::Instant};

#[cfg(feature = "diagnostics")]
use kagari_runtime::diagnostics::allocations::{self, Counts};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Installation {
    Shared,
    Fresh,
}

struct Options {
    runtimes: usize,
    extra_functions: usize,
    installation: Installation,
}

impl Options {
    fn parse(args: &[String]) -> Result<Self, &'static str> {
        let [runtimes, extra, installation, input] = args else {
            return Err("expected --sharing RUNTIMES FUNCTIONS shared|fresh bytecode");
        };
        let runtimes = runtimes
            .parse()
            .map_err(|_| "expected an integer runtime count")?;
        if !(1..=128).contains(&runtimes) {
            return Err("runtime count must be between 1 and 128");
        }
        let extra_functions = extra
            .parse()
            .map_err(|_| "expected an integer function count")?;
        if ![0, 32, 128].contains(&extra_functions) {
            return Err("additional function count must be 0, 32 or 128");
        }
        let installation = match installation.as_str() {
            "shared" => Installation::Shared,
            "fresh" => Installation::Fresh,
            _ => return Err("expected shared or fresh installation"),
        };
        if input == "mir" {
            return Err("MIR retention was a legacy Runtime probe; use bytecode for Compact");
        }
        if input != "bytecode" {
            return Err("expected bytecode input");
        }
        Ok(Self {
            runtimes,
            extra_functions,
            installation,
        })
    }

    fn source(&self) -> String {
        if self.extra_functions == 0 {
            return include_str!("sharing_control.kgr").into();
        }
        let mut source = include_str!("sharing.kgr").to_owned();
        // Generated scale witnesses are intentionally separate public functions.
        for index in 0..self.extra_functions {
            writeln!(
                source,
                "pub fn extra_{index}(value: i32) -> i32 {{ value + {index} }}"
            )
            .unwrap();
        }
        source
    }
}

#[cfg(feature = "diagnostics")]
type Snapshot = Counts;
#[cfg(not(feature = "diagnostics"))]
type Snapshot = u128;

fn snapshot(start: Option<Instant>) -> Snapshot {
    #[cfg(feature = "diagnostics")]
    {
        if start.is_some() {
            return allocations::current().expect("allocation measurement");
        }
        Counts::default()
    }
    #[cfg(not(feature = "diagnostics"))]
    start.map_or(0, |start| start.elapsed().as_nanos())
}

fn link(engine: &Engine, bytes: &[u8], cancel: &CancellationToken) -> Program {
    let (verified, source) = CompactArtifact::from_bytes(bytes, cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    engine.link(verified, cancel).unwrap()
}

struct Recipient {
    actor: Runtime,
    main: TypedFunc<(), i32>,
    calls: Option<TypedFunc<(), i32>>,
}

impl Recipient {
    fn new(program: &Program, options: &Options) -> Self {
        Self {
            actor: program.runtime(RuntimeLimits::default()),
            main: program.bind("main").unwrap(),
            calls: (options.extra_functions != 0).then(|| program.bind("calls").unwrap()),
        }
    }

    fn initialize(&mut self, cancel: &CancellationToken) {
        assert_eq!(
            self.actor.call_with_cancel(self.main, (), cancel).unwrap(),
            42
        );
        if let Some(calls) = self.calls {
            assert_eq!(self.actor.call_with_cancel(calls, (), cancel).unwrap(), 1);
        }
    }
}

enum Recipients<'a> {
    Shared(&'a Program),
    Fresh(&'a [u8]),
}

fn lifecycle(
    recipients: &Recipients<'_>,
    options: &Options,
    cancel: &CancellationToken,
    check: bool,
) -> [Snapshot; 5] {
    let mut programs = Vec::with_capacity(options.runtimes);
    let mut actors = Vec::with_capacity(options.runtimes);
    let start = (!check).then(Instant::now);
    let initial = snapshot(start);
    if let Recipients::Fresh(bytes) = recipients {
        for _ in 0..options.runtimes {
            programs.push(link(&engine(cancel), bytes, cancel));
        }
    }
    let installed = snapshot(start);

    match recipients {
        Recipients::Shared(program) => {
            for _ in 0..options.runtimes {
                actors.push(Recipient::new(program, options));
            }
        }
        Recipients::Fresh(_) => {
            for program in &programs {
                actors.push(Recipient::new(program, options));
            }
        }
    }
    let attached = snapshot(start);

    if check && let Some((first, others)) = actors.split_first_mut() {
        for recipient in others {
            match options.installation {
                Installation::Shared => recipient.main = first.main,
                Installation::Fresh => {
                    let error = recipient
                        .actor
                        .call_with_cancel(first.main, (), cancel)
                        .unwrap_err();
                    assert_eq!(error.kind(), RuntimeErrorKind::EngineFault);
                    assert_eq!(error.to_string(), "invalid compact entry or arguments");
                }
            }
        }
    }

    for recipient in &mut actors {
        recipient.initialize(cancel);
    }
    let initialized = snapshot(start);

    drop(actors);
    drop(programs);
    let released = snapshot(start);
    [initial, installed, attached, initialized, released]
}

fn print_sample(index: usize, phases: &[Snapshot; 5], installation: Installation) {
    for (phase, pair) in ["install", "attach", "initialize", "release"]
        .into_iter()
        .zip(phases.windows(2))
    {
        if phase == "install" && installation == Installation::Shared {
            continue;
        }
        #[cfg(feature = "diagnostics")]
        println!(
            "sharing,sample={index},phase={phase},requests={},requested_bytes={},net_bytes={}",
            pair[1].requests - pair[0].requests,
            pair[1].requested_bytes - pair[0].requested_bytes,
            pair[1].net_bytes - pair[0].net_bytes
        );
        #[cfg(not(feature = "diagnostics"))]
        println!(
            "sharing,sample={index},phase={phase},ns={}",
            pair[1] - pair[0]
        );
    }
}

pub(super) fn run(args: &[String], check: bool) -> Result<(), &'static str> {
    let options = Options::parse(args)?;
    let cancel = CancellationToken::default();
    let preparation = Instant::now();
    let source = SourceSession::standard(None, &cancel).unwrap();
    let checked = source
        .compile_source(SourceFile::new("sharing.kgr", options.source()))
        .unwrap();
    let source_check_ns = preparation.elapsed().as_nanos();
    let preparation = Instant::now();
    let artifact = export(&checked, Default::default()).unwrap();
    let fingerprint = artifact.executable_fingerprint(&cancel).unwrap();
    let bytes = artifact.to_bytes(&cancel).unwrap();
    let artifact_prepare_ns = preparation.elapsed().as_nanos();
    let preparation = Instant::now();
    let shared = (options.installation == Installation::Shared)
        .then(|| link(&engine(&cancel), &bytes, &cancel));
    let shared_install_ns = shared.as_ref().map(|_| preparation.elapsed().as_nanos());

    // The executable bytes and, in shared mode, its installed image and
    // provider authority are retained outside every recipient sample.
    drop(artifact);
    drop(checked);
    drop(source);
    let recipients = shared
        .as_ref()
        .map_or(Recipients::Fresh(&bytes), Recipients::Shared);
    if check {
        lifecycle(&recipients, &options, &cancel, true);
        println!(
            "verified,sharing,runtimes={},extra_functions={},fresh_installation={},executable_fingerprint={fingerprint:016x}",
            options.runtimes,
            options.extra_functions,
            options.installation == Installation::Fresh,
        );
        return Ok(());
    }
    println!(
        "sharing_preparation,source_check_ns={source_check_ns},artifact_prepare_ns={artifact_prepare_ns}"
    );
    if let Some(ns) = shared_install_ns {
        println!("sharing_preparation,shared_install_ns={ns}");
    }
    println!(
        "sharing_setup,runtimes={},extra_functions={},fresh_installation={},artifact_bytes={},executable_fingerprint={fingerprint:016x}",
        options.runtimes,
        options.extra_functions,
        options.installation == Installation::Fresh,
        bytes.len(),
    );
    let mut samples = Vec::with_capacity(11);
    for index in 0..14 {
        #[cfg(feature = "diagnostics")]
        let (sample, total) =
            allocations::measure(|| lifecycle(&recipients, &options, &cancel, false));
        #[cfg(not(feature = "diagnostics"))]
        let sample = lifecycle(&recipients, &options, &cancel, false);
        if index >= 3 {
            #[cfg(feature = "diagnostics")]
            assert_eq!(total.net_bytes, 0, "warm recipient lifecycles must balance");
            samples.push(sample);
        }
    }
    for (index, sample) in samples.iter().enumerate() {
        print_sample(index, sample, options.installation);
    }
    Ok(())
}
