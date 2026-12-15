//! Bind diagnostic evidence to the current lowering after semantic cache replay.

use super::ProjectView;
use crate::resolver::resolved::ResolvedName;
use kagari_source::{
    diagnostic::{Diagnostic, DiagnosticKind, ParameterOrigin},
    identity::{FileId, FileSpan},
    presentation::{
        Applicability, DiagnosticLabel, DiagnosticRecord, DiagnosticSource, LabelStyle, Suggestion,
        TextEdit,
    },
    source::SourceFile,
};

impl ProjectView {
    /// Project offsets from a logical module and rebind related declarations in this
    /// snapshot. The consumer supplies the provenance of each physical document.
    /// Missing locations preserve the typed cause without an executable edit.
    pub fn diagnostic_record(
        &self,
        file: FileId,
        diagnostic: &Diagnostic,
        access: impl Fn(&SourceFile) -> DiagnosticSource,
    ) -> DiagnosticRecord {
        let mut record = match self.module(file) {
            Some(module) => DiagnosticRecord::from_diagnostic(diagnostic, module.source()),
            None => DiagnosticRecord::without_source(diagnostic),
        };
        if let DiagnosticKind::ArgumentTypeMismatch {
            origin,
            function_name,
            parameter_name,
            expected,
            found,
            numeric_replacement,
        } = &diagnostic.kind
        {
            if let Some(label) = record.labels.first_mut() {
                label.message = format!("expected `{expected}`, found `{found}`");
            }
            if let Some(origin) = origin {
                if let Some(span) = self.parameter_span(origin, &access) {
                    record.labels.push(DiagnosticLabel {
                        span,
                        style: LabelStyle::Secondary,
                        message: format!("parameter `{parameter_name}` expects `{expected}`"),
                    });
                } else {
                    let target = target_name(origin, function_name);
                    record.notes.push(format!(
                        "`{target}` expects `{expected}` for parameter `{parameter_name}`"
                    ));
                }
            }
            if let Some(replacement) = numeric_replacement
                && let Some(span) = record.span
                && let Some(source) = self.source(span.file)
                && access(source) == DiagnosticSource::Editable
                && source.revision() == span.revision
                && let Some(original) = source.text().get(span.range.start..span.range.end)
                && original.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
                    == Some(replacement.as_str())
            {
                let edit = TextEdit {
                    span,
                    replacement: replacement.clone(),
                };
                record.suggestions.push(
                    Suggestion::new(
                        format!("pass an integer literal of type `{expected}`"),
                        vec![edit],
                        Applicability::MaybeIncorrect,
                    )
                    .expect("single edit at a validated argument span"),
                );
            }
        }
        record
    }

    // Only the chosen definition and original parameter slot survive cache
    // reuse. The declaration may have moved without a change to its signature.
    fn parameter_span(
        &self,
        origin: &ParameterOrigin,
        access: impl Fn(&SourceFile) -> DiagnosticSource,
    ) -> Option<FileSpan> {
        let module = self.module_by_identity(origin.definition.module())?;
        let ResolvedName::Function(id) = module
            .declarations()
            .definition_target(&origin.definition)?
        else {
            return None;
        };
        let param = module
            .items()
            .functions
            .get(id.index())?
            .params
            .get(origin.ordinal)?;
        let range = module.lowered().module.parameter_site(param.id).full;
        let span = module.source().span(range)?;
        let source = self.source(span.file)?;
        (source.revision() == span.revision && access(source) != DiagnosticSource::Generated)
            .then_some(span)
    }
}

fn target_name(origin: &ParameterOrigin, function_name: &str) -> String {
    let module = origin.definition.module();
    let mut path = vec![module.package().as_str()];
    path.extend(module.segments());
    path.extend(origin.receiver.as_deref());
    path.push(origin.definition.name().unwrap_or(function_name));
    path.join("::")
}
