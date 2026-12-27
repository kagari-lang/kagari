//! Project test selection, checking and serial invocation.

mod capture;

use self::capture::Capture;
use crate::{
    CliError,
    args::{OutputOptions, ProjectArgs},
    checking::semantic_error,
    progress::{Operation, Request},
    project::{Acquisition, CaptureMode, incomplete, project_jobs},
    report::{
        Report,
        cases::{Case, Counts},
    },
};
use kagari::engine::source::testing::{self, CheckedTests, TestSuite};
use std::{collections::HashMap, path::Path, time::Instant};

pub(crate) fn run(
    args: &ProjectArgs,
    cwd: &Path,
    filter: Option<&str>,
    list: bool,
    options: OutputOptions,
) -> Result<(), CliError> {
    let request = Request::new(Operation::Test, options);
    let mut report = Report::new("test");
    let mut runner = Runner {
        request: &request,
        filter,
        list,
        capture: Capture::default(),
        counts: Counts::default(),
    };
    if let Err(error) = runner.project(args, cwd, &mut report) {
        report.request_error(error);
    } else if let Some(filter) = filter
        && report.summary.failed == 0
        && report.summary.incomplete == 0
        && runner.counts.selected() == 0
    {
        report.operational(
            "",
            "KG_TEST_NO_MATCH",
            format!("no test matches {filter:?}"),
        );
        report.summary.exit_code = 1;
    }
    report.summary.cases = Some(runner.counts);
    report.complete(&request)
}

struct Runner<'a> {
    request: &'a Request,
    filter: Option<&'a str>,
    list: bool,
    capture: Capture,
    counts: Counts,
}

impl Runner<'_> {
    fn project(
        &mut self,
        args: &ProjectArgs,
        cwd: &Path,
        report: &mut Report,
    ) -> Result<(), CliError> {
        let request = self.request;
        let cancel = &request.cancel;
        let acquired = Acquisition::load(args, cwd, request, CaptureMode::Tests)?;
        let engine = self
            .capture
            .install(cancel)
            .map_err(|error| CliError::message(1, error.to_string()))?;
        acquired.publish_lock(request)?;
        let jobs = project_jobs(args.jobs);
        let parses: HashMap<_, _> = acquired
            .take_parses()
            .into_iter()
            .map(|parse| (parse.source().name().to_owned(), parse))
            .collect();
        let project = &acquired.project;
        let total = project.roots.len();
        request.plan(total);
        for (index, (directory, root)) in project.roots.iter().enumerate() {
            if cancel.check().is_err() {
                report.summary.incomplete += total - index;
                break;
            }
            let context = project.graph.members()[directory].family.name();
            let unit = request.unit(index, context);
            let before = report.summary.succeeded;
            if let Some(inputs) = &root.program {
                let syntax = inputs
                    .packages()
                    .values()
                    .flat_map(|package| package.tree().files.values())
                    .filter_map(|file| parses.get(&file.origin).cloned())
                    .collect();
                match testing::check(&engine, inputs, jobs, syntax, cancel) {
                    Ok(checked) => self.root(context, checked, report),
                    Err(error) => {
                        semantic_error(report, context, &error);
                        if cancel.check().is_err() {
                            report.summary.incomplete += 1;
                        } else {
                            report.summary.failed += 1;
                        }
                    }
                }
            } else {
                report.summary.incomplete += 1;
                incomplete(
                    report,
                    context,
                    root,
                    "module discovery is incomplete; this root was not tested",
                );
            }
            unit.finish(report.summary.succeeded > before);
            report.flush_root(request, index + 1 < total && cancel.check().is_ok());
        }
        Ok(())
    }

    fn matches(&self, name: &str) -> bool {
        self.filter.is_none_or(|filter| name.contains(filter))
    }

    fn root(&mut self, context: &str, checked: CheckedTests, report: &mut Report) {
        let cancel = &self.request.cancel;
        let selected = checked
            .cases()
            .iter()
            .filter(|case| self.matches(case.name()))
            .count();
        self.counts.filtered_out += checked.cases().len() - selected;
        // A terminal can share the same cursor for stderr progress and stdout.
        if selected != 0
            && let Err(error) = self.request.shell.clear()
        {
            self.request.output_failed(error);
        }
        let mut failed = false;
        if !self.list && selected != 0 && cancel.check().is_ok() {
            match checked.prepare(cancel) {
                Ok(suite) => {
                    drop(checked);
                    let before = self.counts.failed;
                    self.execute(context, &suite);
                    failed = self.counts.failed != before;
                }
                Err(error) => {
                    failed = true;
                    if let Some(diagnostics) = error.diagnostics() {
                        report.extend(context, diagnostics);
                    } else {
                        report.operational(context, "KG_TEST_PREPARE", error.to_string());
                    }
                    self.enumerate(context, &checked);
                }
            }
        } else if selected != 0 {
            self.enumerate(context, &checked);
        }
        if cancel.check().is_err() {
            report.summary.incomplete += 1;
        } else if failed {
            report.summary.failed += 1;
        } else {
            report.summary.succeeded += 1;
        }
    }

    fn enumerate(&mut self, context: &str, checked: &CheckedTests) {
        for case in checked.cases() {
            if self.matches(case.name()) {
                let span = case.span();
                let mut result = Case::new(
                    context,
                    case.name(),
                    case.source_name(),
                    span.start..span.end,
                );
                if self.list && self.request.cancel.check().is_ok() {
                    result.listed();
                }
                result.publish(&mut self.counts, self.request);
            }
        }
    }

    fn execute(&mut self, context: &str, suite: &TestSuite) {
        let request = self.request;
        for case in suite.cases() {
            if !self.matches(case.name()) {
                continue;
            }
            let mut result = Case::new(context, case.name(), case.source_name(), case.byte_range());
            if request.cancel.check().is_ok() {
                let start = Instant::now();
                let outcome = case.run_with_cancel(&request.cancel);
                let elapsed = start.elapsed();
                let output = self.capture.take();
                if outcome.as_ref().is_err_and(|error| error.is_cancelled()) {
                    request.cancel.cancel();
                }
                result.attempted(elapsed, outcome, output.text, output.truncated);
            }
            result.publish(&mut self.counts, request);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kagari::Engine;

    #[test]
    fn cancelled_request_skips_the_checked_remainder() {
        let request = Request::new(Operation::Test, OutputOptions::default());
        let mut runner = Runner {
            request: &request,
            filter: None,
            list: false,
            capture: Capture::default(),
            counts: Counts::default(),
        };
        let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/test/cancel");
        let token = request.cancel.clone();
        let engine = Engine::builder()
            .module("control", |module| {
                module.func("stop", move || token.cancel())
            })
            .unwrap()
            .build()
            .unwrap();
        let suite = engine.compile_tests(project).unwrap();
        runner.execute("cancel", &suite);
        assert_eq!(runner.counts.selected(), 2);
        assert_eq!(runner.counts.not_run, 1);
        assert_eq!(runner.counts.failed, 0);
        assert!(request.cancel.check().is_err());
        #[cfg(feature = "cancellation")]
        assert_eq!(runner.counts.cancelled, 1);
        #[cfg(not(feature = "cancellation"))]
        assert_eq!(runner.counts.cancelled + runner.counts.passed, 1);
    }
}
