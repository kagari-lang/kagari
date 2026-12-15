use std::{fs, path::Path, sync::Arc};

use crate::{
    AnalysisResult, AnalyzedModule,
    db::{ModuleView, ProjectView, SemanticDb},
    tests::{
        ui_diagnostics::{project_records, read_expectations},
        with_standard_sources,
    },
};
use kagari_source::{
    diagnostic::{Diagnostic, Severity},
    identity::FileId,
    presentation::{DiagnosticRecord, DiagnosticSource},
    source::SourceFile,
    source_database::SourceSnapshot,
};

#[derive(Clone, Copy)]
pub(super) enum Environment {
    Bare,
    Standard,
}

impl Environment {
    pub(super) fn capture(self, text: &str, logical_name: &str) -> (SourceSnapshot, FileId) {
        let source = Arc::new(SourceFile::new(logical_name, text));
        let root = source.id();
        let captured = SourceSnapshot::single_file(source);
        let captured = match self {
            Self::Bare => captured,
            Self::Standard => with_standard_sources(captured),
        };
        (captured, root)
    }
}

pub(super) struct Fixture {
    captured: SourceSnapshot,
    snapshot: ProjectView,
    root: FileId,
}

impl Fixture {
    pub(super) fn new(text: &str, logical_name: &str, environment: Environment) -> Self {
        let (captured, root) = environment.capture(text, logical_name);
        let snapshot = SemanticDb::default()
            .snapshot(captured.clone(), &Default::default())
            .expect("UI analysis preparation must succeed, not become a source diagnostic");
        let fixture = Self {
            captured,
            snapshot,
            root,
        };
        assert_eq!(fixture.file().source().id(), root);
        fixture
    }

    pub(super) fn file(&self) -> ModuleView<'_> {
        self.snapshot.module(self.root).expect("captured UI file")
    }

    pub(super) fn result(&self) -> &AnalysisResult<AnalyzedModule> {
        self.file().analyze(&Default::default()).unwrap()
    }

    pub(super) fn records(&self) -> Result<Vec<DiagnosticRecord>, String> {
        bind_records(
            self.result().diagnostics(),
            self.file().source(),
            &self.captured,
            &self.snapshot,
        )
    }

    pub(super) fn compare(&self, path: &Path) {
        let expected_path = path.with_extension("diagnostics.json");
        let text = fs::read_to_string(&expected_path)
            .unwrap_or_else(|error| panic!("{}: {error}", expected_path.display()));
        let sources = self.captured.files().map(Arc::as_ref).collect::<Vec<_>>();
        let expected = read_expectations(&text, &sources)
            .unwrap_or_else(|error| panic!("{}: {error}", expected_path.display()));
        let records = self.records().expect("source-bound final HIR diagnostics");
        let received = project_records(&records, &sources).expect("captured UI source revision");
        assert_eq!(received, expected, "{}", path.display());
        assert!(
            self.result()
                .diagnostics()
                .iter()
                .any(|diagnostic| diagnostic.severity == Severity::Error),
            "rejection fixture produced no error: {}",
            path.display()
        );
    }
}

pub(super) fn bind_records(
    diagnostics: &[Diagnostic],
    source: &SourceFile,
    captured: &SourceSnapshot,
    snapshot: &ProjectView,
) -> Result<Vec<DiagnosticRecord>, String> {
    let owner = captured
        .file(source.id())
        .ok_or("uncaptured HIR source identity")?;
    if owner.revision() != source.revision() {
        return Err("stale HIR source revision".into());
    }
    diagnostics
        .iter()
        .map(|diagnostic| {
            // The production adapter intentionally drops invalid raw ranges. Bind and
            // validate against the retained owner first, never an anonymous fallback.
            let bound = diagnostic
                .span
                .map(|range| {
                    let span = source
                        .span(range)
                        .ok_or_else(|| format!("invalid raw HIR span: {range:?}"))?;
                    if !captured.contains(span) || source.local_range(span) != Some(range) {
                        return Err(format!("uncaptured raw HIR span: {span:?}"));
                    }
                    Ok(span)
                })
                .transpose()?;
            let record = snapshot.diagnostic_record(source.id(), diagnostic, |file| {
                if file.id() == source.id() {
                    DiagnosticSource::Editable
                } else {
                    DiagnosticSource::ReadOnly
                }
            });
            if record.span != bound {
                return Err("HIR diagnostic lost its source-bound location".into());
            }
            Ok(record)
        })
        .collect()
}
