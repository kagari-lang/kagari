//! Single-site rewrites. Only the original revision contributes physical evidence.

mod branches;
mod generate;

use super::{EditPlan, EditTarget, RewriteEvidence, local::Origin, recheck};
use crate::{AnalyzerQueries, ide::imports::SourceEdit};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
};
use kagari_source::source::SourceFile;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Operation {
    Generate,
    Invert,
    Match,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Evidence {
    Generate(generate::Header),
    Invert(branches::Checked, branches::Inversion),
    Match(branches::Checked),
}

struct Request<'a> {
    view: &'a ProjectView,
    module: ModuleView<'a>,
    source: &'a SourceFile,
    selection: Span,
    cancel: &'a CancellationToken,
}

pub(super) fn plan(
    view: &ProjectView,
    source: &SourceFile,
    selection: Span,
    operation: Operation,
    cancel: &CancellationToken,
) -> Result<Option<EditPlan>, AnalysisError> {
    cancel.check()?;
    let Some(input) = view.physical_sources().file(source.id()) else {
        return Ok(None);
    };
    if input.revision() != source.revision()
        || input.text().len() > recheck::DOCUMENT_BYTES
        || input.text().get(selection.start..selection.end).is_none()
    {
        return Ok(None);
    }
    let Some(module) = view.queries().analysis_at(input.id(), selection.start) else {
        return Ok(None);
    };
    let request = Request {
        view,
        module,
        source: input,
        selection,
        cancel,
    };
    let plan = match operation {
        Operation::Generate => generate::plan(&request),
        Operation::Invert | Operation::Match => branches::plan(&request, operation),
    };

    cancel.check()?;
    Ok(plan)
}

impl Request<'_> {
    fn valid(&self) -> bool {
        self.module
            .syntax()
            .physical_parse()
            .diagnostics()
            .is_empty()
            && self
                .module
                .declarations_eligible(self.cancel)
                .is_ok_and(|valid| valid)
    }

    fn text(&self, span: Span) -> Option<&str> {
        self.source.text().get(span.start..span.end)
    }

    fn layout(&self, at: usize) -> (&str, &str) {
        let text = self.source.text();
        let line = text[..at].rsplit('\n').next().unwrap_or_default();
        let indent = &line[..line.len() - line.trim_start_matches([' ', '\t']).len()];
        (if text.contains("\r\n") { "\r\n" } else { "\n" }, indent)
    }

    fn finish(&self, site: Span, edit: SourceEdit, operation: Evidence) -> Option<EditPlan> {
        let title = match operation {
            Evidence::Generate(_) => "Generate impl",
            Evidence::Invert(..) => "Invert if",
            Evidence::Match(_) => "Convert if val to match",
        };
        Some(EditPlan {
            title: title.into(),
            edits: vec![edit],
            target: Some(EditTarget::Rewrite(Box::new(RewriteEvidence {
                selection: Origin(self.source.span(self.selection)?),
                site: site.start..site.end,
                operation,
            }))),
        })
    }
}
