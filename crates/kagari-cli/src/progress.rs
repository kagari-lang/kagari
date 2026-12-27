//! The CLI owns request state. Source drivers see only a single unit's observer.
use crate::{
    CliError,
    args::{OutputOptions, ScriptBuild},
    report::terminal::shell::TerminalShell,
};
use kagari::engine::source::{
    driver::Driver,
    observer::{CompileObserver, CompileStage},
};
use kagari_base::cancellation::CancellationToken;
use std::{
    io,
    sync::{Mutex, PoisonError},
    time::Instant,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct UnitKey(usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UnitOutcome {
    Built,
    Fresh,
    Failed,
    Skipped,
    Cancelled,
}

enum Event<'a> {
    Started,
    Selecting,
    Resolving,
    Planned(usize),
    UnitStarted(UnitKey, &'a str),
    CacheBypassed(UnitKey),
    Reused(UnitKey),
    Stage(UnitKey, CompileStage),
    Completed(UnitKey, UnitOutcome),
    Finished,
}

trait BuildObserver: Sync {
    fn observe(&self, event: Event<'_>);
}

#[derive(Clone, Copy)]
pub(crate) enum Operation {
    Diagnostics,
    Build(ScriptBuild),
    Compile(ScriptBuild),
    Check,
    Test,
    Lint,
    Format,
    CheckFormat,
}

impl Operation {
    fn label(self) -> &'static str {
        match self {
            Self::Diagnostics => "",
            Self::Build(_) => "Building",
            Self::Compile(_) => "Compiling",
            Self::Check => "Checking",
            Self::Test => "Testing",
            Self::Lint => "Linting",
            Self::Format => "Formatting",
            Self::CheckFormat => "Checking format",
        }
    }
}

pub(crate) struct Request {
    pub options: OutputOptions,
    pub shell: TerminalShell,
    pub cancel: CancellationToken,
    operation: Operation,
    started: Instant,
    display: Mutex<Display>,
}

impl Request {
    pub fn new(operation: Operation, options: OutputOptions) -> Self {
        let request = Self {
            options,
            shell: TerminalShell::new(options),
            cancel: CancellationToken::default(),
            operation,
            started: Instant::now(),
            display: Mutex::default(),
        };
        if !matches!(operation, Operation::Diagnostics) {
            request.notify(Event::Started);
        }
        request
    }

    pub fn completed(&self, count: usize) -> io::Result<()> {
        let elapsed = self.started.elapsed().as_secs_f64();
        let (verb, unit) = match self.operation {
            Operation::Diagnostics | Operation::Test => return Ok(()),
            Operation::Build(script) | Operation::Compile(script) => {
                return self.shell.action(
                    "Finished",
                    format_args!("{} profile in {elapsed:.2}s", script.profile_name()),
                );
            }
            Operation::Format => ("Formatted", "file"),
            Operation::CheckFormat => ("Checked", "file"),
            Operation::Lint => ("Linted", "target"),
            Operation::Check => ("Checked", "target"),
        };
        let plural = if count == 1 { "" } else { "s" };
        self.shell.action(
            verb,
            format_args!("{count} {unit}{plural} in {elapsed:.2}s"),
        )
    }

    fn notify(&self, event: Event<'_>) {
        if self.shell.enabled() {
            self.observe(event);
        }
    }

    pub fn selecting(&self) {
        self.notify(Event::Selecting);
    }

    pub fn resolving(&self) {
        self.notify(Event::Resolving);
    }

    pub fn plan(&self, count: usize) {
        self.notify(Event::Planned(count));
    }

    /// Indices follow selection order, including roots with identical labels.
    pub fn unit(&self, index: usize, name: &str) -> Unit<'_> {
        let key = UnitKey(index);
        self.notify(Event::UnitStarted(key, name));
        Unit {
            observer: self.shell.enabled().then_some(self),
            key,
        }
    }

    pub fn output_failed(&self, error: io::Error) {
        self.display
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .error
            .get_or_insert(error);
        self.cancel.cancel();
    }

    pub fn finish(&self) -> Result<(), CliError> {
        self.notify(Event::Finished);
        let cleared = self.shell.clear();
        let error = self
            .display
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .error
            .take();
        error.map_or(cleared, Err).map_err(write_error)
    }
}

pub(crate) fn write_error(error: io::Error) -> CliError {
    CliError::message(1, format!("failed to write diagnostics: {error}"))
}

pub(crate) struct Unit<'a> {
    observer: Option<&'a Request>,
    key: UnitKey,
}

impl Unit<'_> {
    pub fn driver(&self) -> Driver<'_> {
        if let Some(request) = self.observer {
            request.observe(Event::CacheBypassed(self.key));
        }
        self.capture_driver()
    }

    pub fn capture_driver(&self) -> Driver<'_> {
        Driver::new(self.observer.map(|_| self as &dyn CompileObserver))
    }

    pub fn fresh(self) {
        if let Some(request) = self.observer {
            request.observe(Event::Reused(self.key));
            request.observe(Event::Completed(self.key, UnitOutcome::Fresh));
        }
    }

    pub fn skipped(self) {
        if let Some(request) = self.observer {
            request.observe(Event::Completed(self.key, UnitOutcome::Skipped));
        }
    }

    pub fn finish(self, success: bool) {
        if let Some(request) = self.observer {
            let outcome = if request.cancel.check().is_err() {
                UnitOutcome::Cancelled
            } else if success {
                UnitOutcome::Built
            } else {
                UnitOutcome::Failed
            };
            request.observe(Event::Completed(self.key, outcome));
        }
    }
}

impl CompileObserver for Unit<'_> {
    fn observe(&self, stage: CompileStage) {
        if let Some(request) = self.observer {
            request.observe(Event::Stage(self.key, stage));
        }
    }
}

impl BuildObserver for Request {
    fn observe(&self, event: Event<'_>) {
        let mut display = self.display.lock().unwrap_or_else(PoisonError::into_inner);
        if display.error.is_some() {
            return;
        }
        if let Some(status) = display.update(self.operation.label(), event)
            && let Err(error) = self.shell.status(&status)
        {
            drop(display);
            self.output_failed(error);
        }
    }
}

#[derive(Default)]
struct Display {
    error: Option<io::Error>,
    units: Vec<State>,
    finished: usize,
}

#[derive(Clone, Default)]
enum State {
    #[default]
    Planned,
    Active(String, Option<CompileStage>),
    Done(UnitOutcome),
}

impl Display {
    fn update(&mut self, operation: &str, event: Event<'_>) -> Option<String> {
        match event {
            Event::Started => return Some(operation.into()),
            Event::Selecting => return Some("Selecting packages".into()),
            Event::Resolving => return Some("Resolving dependencies".into()),
            Event::Planned(total) => {
                self.units = vec![State::Planned; total];
                return None;
            }
            Event::UnitStarted(key, name) => self.units[key.0] = State::Active(name.into(), None),
            Event::CacheBypassed(key) | Event::Reused(key) => {
                debug_assert!(matches!(self.units[key.0], State::Active(..)));
                return None;
            }
            Event::Stage(key, stage) => {
                let State::Active(_, current) = &mut self.units[key.0] else {
                    return None;
                };
                *current = Some(stage);
            }
            Event::Completed(key, outcome) => {
                let state = &mut self.units[key.0];
                if !matches!(state, State::Active(..)) {
                    return None;
                }
                *state = State::Done(outcome);
                self.finished += 1;
            }
            Event::Finished => {
                for state in &mut self.units {
                    if !matches!(state, State::Done(_)) {
                        *state = State::Done(UnitOutcome::Cancelled);
                        self.finished += 1;
                    }
                }
                return None;
            }
        }
        let mut status = format!("{operation} {}/{}", self.finished, self.units.len());
        let mut failed = 0;
        let mut skipped = 0;
        for unit in &self.units {
            if matches!(unit, State::Done(UnitOutcome::Skipped)) {
                skipped += 1;
            }
            if matches!(unit, State::Done(UnitOutcome::Failed)) {
                failed += 1;
            }
            if let State::Active(name, stage) = unit {
                status.push_str("  ");
                status.push_str(name);
                if let Some(stage) = stage {
                    status.push_str(match stage {
                        CompileStage::Parsing => " (parsing)",
                        CompileStage::HirLowering => " (HIR lowering)",
                        CompileStage::TypeChecking => " (type checking)",
                        CompileStage::MirOptimization => " (MIR optimization)",
                        CompileStage::BytecodeEmission => " (bytecode emission)",
                        CompileStage::Linking => " (linking)",
                    });
                }
            }
        }
        if failed > 0 {
            status.push_str(&format!("  ({failed} failed)"));
        }
        if skipped > 0 {
            status.push_str(&format!("  ({skipped} blocked)"));
        }
        Some(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_is_keyed_by_plan_order_across_out_of_order_completion() {
        for [first, second] in [[UnitKey(0), UnitKey(1)], [UnitKey(1), UnitKey(0)]] {
            let mut display = Display::default();
            let mut notify = |event| display.update("Building", event);
            notify(Event::Planned(4));
            for key in [first, second] {
                notify(Event::UnitStarted(key, "same"));
                notify(Event::CacheBypassed(key));
            }
            notify(Event::Stage(second, CompileStage::TypeChecking));
            assert_eq!(
                notify(Event::Completed(first, UnitOutcome::Failed)).unwrap(),
                "Building 1/4  same (type checking)  (1 failed)"
            );
            assert!(notify(Event::Stage(first, CompileStage::Linking)).is_none());
            assert!(notify(Event::Completed(first, UnitOutcome::Built)).is_none());
            assert_eq!(
                notify(Event::Completed(second, UnitOutcome::Built)).unwrap(),
                "Building 2/4  (1 failed)"
            );
            notify(Event::UnitStarted(UnitKey(3), "app"));
            assert_eq!(
                notify(Event::Completed(UnitKey(3), UnitOutcome::Skipped)).unwrap(),
                "Building 3/4  (1 failed)  (1 blocked)"
            );
            notify(Event::Finished);
            assert_eq!(display.finished, 4);
            assert!(matches!(
                display.units[2],
                State::Done(UnitOutcome::Cancelled)
            ));
        }
    }
}
