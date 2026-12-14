//! Options for the matched benchmark worker.
use std::{env, path::PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Suite {
    Original,
    SourceForms,
    MicroOps,
    NumericMatrix,
    CostBreakdown,
    ExecutionControls,
}

pub(crate) enum MicroKbc {
    Emit(PathBuf),
    Load(PathBuf),
}

/// These checks are independent of --check (a short checksum run).
pub(crate) fn arguments() -> (bool, Vec<String>) {
    let mut checks = None;
    let mut args = Vec::new();
    for arg in env::args().skip(1) {
        if let Some(value) = arg.strip_prefix("--overflow-checks=") {
            assert!(checks.is_none(), "specify --overflow-checks only once");
            checks = Some(match value {
                "on" => true,
                "off" => false,
                _ => panic!("--overflow-checks expects on or off"),
            });
        } else {
            args.push(arg);
        }
    }
    (checks.unwrap_or(true), args)
}

pub(crate) struct Options {
    pub(crate) overflow_checks: bool,
    pub(crate) suite: Suite,
    pub(crate) samples: usize,
    pub(crate) warmups: usize,
    pub(crate) reverse: bool,
    pub(crate) interpreter_only: bool,
    pub(crate) aot: bool,
    pub(crate) profile: Option<String>,
    pub(crate) workload: Option<String>,
    pub(crate) micro_counts: Option<PathBuf>,
    pub(crate) only: Option<String>,
    pub(crate) kagari_only: bool,
    pub(crate) kbc: Option<MicroKbc>,
    pub(crate) fixture_evidence: bool,
    pub(crate) diagnostics: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            overflow_checks: true,
            suite: Suite::Original,
            samples: 11,
            warmups: 3,
            reverse: false,
            interpreter_only: false,
            aot: false,
            profile: None,
            workload: None,
            micro_counts: None,
            only: None,
            kagari_only: false,
            kbc: None,
            fixture_evidence: false,
            diagnostics: false,
        }
    }
}

impl Options {
    pub(crate) fn parse(overflow_checks: bool, args: Vec<String>) -> Self {
        let mut options = Self {
            overflow_checks,
            ..Self::default()
        };
        for argument in args {
            match argument.as_str() {
                "--check" => {
                    options.samples = 1;
                    options.warmups = 0;
                }
                "--reverse" => options.reverse = true,
                "--interpreter-only" => options.interpreter_only = true,
                "--aot" => options.aot = true,
                "--numeric-matrix" => options.select_suite(Suite::NumericMatrix),
                "--source-forms" => options.select_suite(Suite::SourceForms),
                "--micro-ops" => options.select_suite(Suite::MicroOps),
                "--cost-breakdown" => options.select_suite(Suite::CostBreakdown),
                "--execution-controls" => options.select_suite(Suite::ExecutionControls),
                "--kagari-only" => options.kagari_only = true,
                "--fixture-evidence" => options.fixture_evidence = true,
                "--diagnostics" => {
                    #[cfg(not(feature = "diagnostics"))]
                    panic!("build with --features diagnostics");
                    #[cfg(feature = "diagnostics")]
                    {
                        options.diagnostics = true;
                    }
                }
                _ if argument.starts_with("--only=") => {
                    assert!(options.only.is_none(), "specify --only once");
                    options.only = Some(argument["--only=".len()..].to_owned());
                }
                _ if argument.starts_with("--emit-kbc=") || argument.starts_with("--load-kbc=") => {
                    assert!(
                        options.kbc.is_none(),
                        "specify --emit-kbc or --load-kbc only once, not both"
                    );
                    let (flag, directory) = argument.split_once('=').unwrap();
                    assert!(!directory.is_empty(), "{flag} requires a directory");
                    options.kbc = Some(if flag == "--emit-kbc" {
                        MicroKbc::Emit(directory.into())
                    } else {
                        MicroKbc::Load(directory.into())
                    });
                }
                _ if argument.starts_with("--micro-counts=") => {
                    options.micro_counts = Some(argument["--micro-counts=".len()..].into());
                }
                _ if argument.starts_with("--profile=") => {
                    options.profile = Some(argument["--profile=".len()..].to_owned());
                }
                _ if argument.starts_with("--workload=") => {
                    options.workload = Some(argument["--workload=".len()..].to_owned());
                }
                _ => panic!(
                    "unknown argument: {argument}; supported: --overflow-checks=on|off, --check, --reverse, --interpreter-only, --aot, --numeric-matrix, --source-forms, --cost-breakdown, --micro-ops, --only=CASE[,CASE...], --kagari-only, --emit-kbc=DIR, --load-kbc=DIR, --micro-counts=DIR, --fixture-evidence, --execution-controls, --diagnostics, --profile=WORKLOAD, --workload=WORKLOAD"
                ),
            }
        }
        options.validate();
        options
    }

    fn select_suite(&mut self, suite: Suite) {
        assert!(
            self.suite == Suite::Original || self.suite == suite,
            "cannot combine {:?} and {suite:?} in one run",
            self.suite
        );
        self.suite = suite;
    }

    fn validate(&self) {
        assert!(
            !cfg!(feature = "diagnostics") || self.diagnostics,
            "diagnostic builds cannot measure throughput; use --diagnostics"
        );
        assert!(
            !self.diagnostics
                || matches!(
                    self.suite,
                    Suite::Original | Suite::SourceForms | Suite::ExecutionControls
                ),
            "diagnostics require the original suite, source forms or execution controls"
        );
        assert!(
            self.suite != Suite::ExecutionControls || self.profile.is_none(),
            "execution controls require a separate run"
        );
        assert!(
            self.workload.is_none() || (self.suite == Suite::Original && self.profile.is_none()),
            "--workload selects the original suite and cannot be combined with a matrix or profile"
        );
        if self.only.is_some() || self.kagari_only || self.kbc.is_some() {
            assert!(
                self.suite == Suite::MicroOps
                    && !self.aot
                    && self.profile.is_none()
                    && self.micro_counts.is_none(),
                "--only, --kagari-only, --emit-kbc and --load-kbc require --micro-ops without --aot, --profile or --micro-counts"
            );
            assert!(
                self.interpreter_only
                    || !(self.kagari_only || matches!(self.kbc, Some(MicroKbc::Emit(_)))),
                "--kagari-only and --emit-kbc require --interpreter-only"
            );
        }
        assert!(
            self.suite == Suite::MicroOps || self.micro_counts.is_none(),
            "--micro-counts requires --micro-ops"
        );
        assert!(
            self.micro_counts.is_none() || self.profile.is_none(),
            "--micro-counts cannot be combined with --profile"
        );
        assert!(
            !self.fixture_evidence
                || matches!(
                    self.suite,
                    Suite::SourceForms | Suite::CostBreakdown | Suite::MicroOps
                ),
            "fixture evidence is available for source forms, cost breakdown and micro ops"
        );
        assert!(
            !self.aot || self.compare_native(),
            "--aot requires an ordinary original, source forms, or micro ops run without --interpreter-only"
        );
    }

    pub(crate) fn compare_native(&self) -> bool {
        matches!(
            self.suite,
            Suite::Original | Suite::SourceForms | Suite::MicroOps
        ) && !self.interpreter_only
            && !self.diagnostics
            && self.profile.is_none()
            && self.micro_counts.is_none()
    }
}
