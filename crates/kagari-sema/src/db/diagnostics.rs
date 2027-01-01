//! Bind diagnostic evidence to the current lowering after semantic cache replay.

use super::ProjectView;
use crate::{declarations::DeclarationId, resolver::resolved::ResolvedName};
use kagari_source::{
    diagnostic::{Diagnostic, DiagnosticKind, Evidence, ParameterOrigin},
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
        let source = self.module(file).map(|module| module.source());
        let mut record = match source {
            Some(source) => DiagnosticRecord::from_diagnostic(diagnostic, source),
            None => DiagnosticRecord::without_source(diagnostic),
        };
        let projection = Projection {
            project: self,
            access: &access,
        };
        projection.labels(diagnostic, source, &mut record);
        projection.suggest(diagnostic, source, &mut record);
        record
    }

    // Only the chosen definition and original parameter slot survive cache
    // reuse. The declaration may have moved without a change to its signature.
    fn parameter_span(&self, origin: &ParameterOrigin) -> Option<FileSpan> {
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
        module.source().span(range)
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

struct Projection<'a> {
    project: &'a ProjectView,
    access: &'a dyn Fn(&SourceFile) -> DiagnosticSource,
}

impl Projection<'_> {
    fn document(&self, span: FileSpan) -> Option<(&str, DiagnosticSource)> {
        let source = self.project.source(span.file)?;
        if source.revision() != span.revision {
            return None;
        }
        let text = source.text().get(span.range.start..span.range.end)?;
        Some((text, (self.access)(source)))
    }

    fn authored(&self, span: FileSpan) -> Option<FileSpan> {
        let (_, access) = self.document(span)?;
        (access != DiagnosticSource::Generated).then_some(span)
    }

    fn labels(
        &self,
        diagnostic: &Diagnostic,
        source: Option<&SourceFile>,
        record: &mut DiagnosticRecord,
    ) {
        let kind = &diagnostic.kind;
        if let Some(label) = record.labels.first_mut() {
            label.message = primary_message(diagnostic);
            if let Some(title) = conflict_title(kind) {
                record.message = title;
            }
        }
        if let DiagnosticKind::ArgumentTypeMismatch {
            origin,
            function_name,
            parameter_name,
            expected,
            ..
        } = kind
        {
            let Some(origin) = origin else { return };
            if let Some(span) = self
                .project
                .parameter_span(origin)
                .and_then(|s| self.authored(s))
            {
                secondary(
                    record,
                    span,
                    format!("parameter `{parameter_name}` expects `{expected}`"),
                );
            } else {
                let target = target_name(origin, function_name);
                record.notes.push(format!(
                    "`{target}` expects `{expected}` for parameter `{parameter_name}`"
                ));
            }
            return;
        }
        let span = match diagnostic.evidence.as_deref() {
            Some(Evidence::Related(range)) => source.and_then(|file| file.span(*range)),
            Some(Evidence::Member(field)) => self
                .project
                .module_by_identity(field.module())
                .and_then(|m| {
                    m.declarations()
                        .get(&DeclarationId::Definition(field.clone()))
                })
                .and_then(|decl| decl.source_location()),
            _ => return,
        };
        let message = match kind {
            DiagnosticKind::AssignmentTypeMismatch { expected, .. } => {
                format!("`{expected}` required here")
            }
            DiagnosticKind::ReturnTypeMismatch { expected, .. } => {
                format!("return type `{expected}` established here")
            }
            DiagnosticKind::IfBranchTypeMismatch { expected, .. }
            | DiagnosticKind::MatchArmTypeMismatch { expected, .. } => {
                format!("this branch has type `{expected}`")
            }
            DiagnosticKind::GenericBoundNotSatisfied { .. }
            | DiagnosticKind::BinaryOperandTypeMismatch { .. } => {
                "the derived implementation requires this member".to_owned()
            }
            DiagnosticKind::DuplicateImport { .. } => "first bound here".to_owned(),
            _ => "first declared here".to_owned(),
        };
        if let Some(span) = span.and_then(|s| self.authored(s)) {
            secondary(record, span, message);
        } else {
            record
                .notes
                .push(format!("{message} (source location unavailable)"));
        }
    }

    fn suggest(
        &self,
        diagnostic: &Diagnostic,
        source: Option<&SourceFile>,
        record: &mut DiagnosticRecord,
    ) {
        if let DiagnosticKind::NonExhaustiveEnumMatch { .. } = diagnostic.kind {
            record
                .helps
                .push("handle the remaining cases explicitly or add a final unguarded arm".into());
            if let Some(Evidence::MatchFallback {
                insertion,
                needs_comma,
            }) = diagnostic.evidence.as_deref()
                && let Some(span) = source.and_then(|file| file.span(*insertion))
                && matches!(self.document(span), Some(("", DiagnosticSource::Editable)))
                && record.span.is_some_and(|primary| {
                    primary.file == span.file && primary.revision == span.revision
                })
            {
                let prefix = if *needs_comma { ", " } else { " " };
                offer(
                    record,
                    span,
                    format!("{prefix}_ => <value>"),
                    "complete the fallback arm".into(),
                    Applicability::HasPlaceholders,
                );
            }
            return;
        }
        let Some(span) = record.span else { return };
        let Some((text, access)) = self.document(span) else {
            return;
        };
        if let Some(Evidence::Spelling(replacement)) = diagnostic.evidence.as_deref() {
            let name = match &diagnostic.kind {
                DiagnosticKind::UnknownName { name } => Some(name.as_str()),
                DiagnosticKind::UnknownType { type_name, .. }
                | DiagnosticKind::UnknownTypeAnnotation { type_name } => Some(type_name.as_str()),
                _ => None,
            };
            if name == Some(text) {
                let message = format!("did you mean `{replacement}`?");
                if access == DiagnosticSource::Editable {
                    offer(
                        record,
                        span,
                        replacement.clone(),
                        message,
                        Applicability::MaybeIncorrect,
                    );
                } else {
                    record.helps.push(message);
                }
            }
        } else if diagnostic.kind == DiagnosticKind::UnexpectedCollectionSeparator
            && access == DiagnosticSource::Editable
            && text == "::"
        {
            offer(
                record,
                span,
                String::new(),
                "remove `::` before collection type arguments".into(),
                Applicability::MachineApplicable,
            );
        } else if let DiagnosticKind::ArgumentTypeMismatch {
            expected,
            numeric_replacement: Some(replacement),
            ..
        } = &diagnostic.kind
            && access == DiagnosticSource::Editable
            && text.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
                == Some(replacement.as_str())
        {
            offer(
                record,
                span,
                replacement.clone(),
                format!("pass an integer literal of type `{expected}`"),
                Applicability::MaybeIncorrect,
            );
        }
    }
}

// Only shorten the title when the primary label can carry the concrete types.
fn conflict_title(kind: &DiagnosticKind) -> Option<String> {
    Some(match kind {
        DiagnosticKind::ArgumentTypeMismatch {
            parameter_name,
            function_name,
            ..
        } => {
            format!("argument type mismatch for parameter `{parameter_name}` in `{function_name}`")
        }
        DiagnosticKind::ReturnTypeMismatch { function_name, .. } => {
            format!("return type mismatch in function `{function_name}`")
        }
        DiagnosticKind::AssignmentTypeMismatch { .. } => "assignment type mismatch".into(),
        DiagnosticKind::IfBranchTypeMismatch { .. } => "if branch type mismatch".into(),
        DiagnosticKind::MatchArmTypeMismatch { .. } => "match arm type mismatch".into(),
        _ => return None,
    })
}

fn primary_message(diagnostic: &Diagnostic) -> String {
    match &diagnostic.kind {
        DiagnosticKind::ArgumentTypeMismatch {
            expected, found, ..
        } if diagnostic.related().is_some() => {
            format!("expected `{expected}` for the whole argument, found `{found}`")
        }
        DiagnosticKind::ArgumentTypeMismatch {
            expected, found, ..
        }
        | DiagnosticKind::AssignmentTypeMismatch { expected, found }
        | DiagnosticKind::ReturnTypeMismatch {
            expected, found, ..
        }
        | DiagnosticKind::IfBranchTypeMismatch { expected, found }
        | DiagnosticKind::MatchArmTypeMismatch { expected, found } => {
            format!("expected `{expected}`, found `{found}`")
        }
        DiagnosticKind::DuplicateDeclaration { .. }
        | DiagnosticKind::DuplicateMethod { .. }
        | DiagnosticKind::DuplicateField { .. }
        | DiagnosticKind::DuplicateVariant { .. } => "declared again here".into(),
        DiagnosticKind::DuplicateImport { .. } => "name bound again here".into(),
        _ => String::new(),
    }
}

fn secondary(record: &mut DiagnosticRecord, span: FileSpan, message: String) {
    record.labels.push(DiagnosticLabel {
        span,
        style: LabelStyle::Secondary,
        message,
    });
}

fn offer(
    record: &mut DiagnosticRecord,
    span: FileSpan,
    replacement: String,
    message: String,
    applicability: Applicability,
) {
    let edit = TextEdit { span, replacement };
    record.suggestions.push(
        Suggestion::new(message, vec![edit], applicability)
            .expect("single edit at a validated source span"),
    );
}
