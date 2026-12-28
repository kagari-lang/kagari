use crate::language::offset;
use kagari_analyzer::ide::signature::{SignatureInfo, signature_help_at};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_sema::db::ProjectView;
use kagari_source::source::SourceFile;
use lsp_types::{
    Documentation, MarkupContent, MarkupKind, ParameterInformation, ParameterLabel, Position,
    SignatureHelp, SignatureInformation,
};
use serde_json::{Value, to_value};
use std::sync::Arc;

pub(crate) fn run(
    input: &SourceFile,
    views: &[Arc<ProjectView>],
    position: Position,
    label_offsets: bool,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    cancel.check().map_err(|_| "signature help cancelled")?;
    let Some(offset) = offset(input, position) else {
        return Ok(Value::Null);
    };
    let mut agreed = None;
    for view in views {
        cancel.check().map_err(|_| "signature help cancelled")?;
        let Some(source) = view.physical_sources().file(input.id()) else {
            return Ok(Value::Null);
        };
        if source.revision() != input.revision() {
            return Err("signature help input revision does not match its semantic view".into());
        }
        let Some(signature) = signature_help_at(view, input.id(), offset, cancel)
            .map_err(|error| error.to_string())?
        else {
            return Ok(Value::Null);
        };
        // Projection drops the declaration and applied target needed for agreement.
        if agreed
            .as_ref()
            .is_some_and(|previous| *previous != signature)
        {
            return Ok(Value::Null);
        }
        agreed = Some(signature);
    }
    cancel.check().map_err(|_| "signature help cancelled")?;
    let Some(info) = agreed else {
        return Ok(Value::Null);
    };
    to_value(project(info, label_offsets)?).map_err(|error| error.to_string())
}

fn project_parameters(
    label: &str,
    spans: impl ExactSizeIterator<Item = Span>,
    label_offsets: bool,
) -> Result<Vec<ParameterInformation>, &'static str> {
    let mut offset = 0u32;
    let mut last_end = 0;
    let mut parameters = Vec::with_capacity(spans.len());
    for span in spans {
        let text = label
            .get(span.start..span.end)
            .ok_or("invalid parameter label range")?;
        let label = if label_offsets {
            let gap = label
                .get(last_end..span.start)
                .ok_or("invalid parameter label range")?;
            let start = advance(offset, gap)?;
            offset = advance(start, text)?;
            last_end = span.end;
            ParameterLabel::LabelOffsets([start, offset])
        } else {
            ParameterLabel::Simple(text.to_owned())
        };
        parameters.push(ParameterInformation {
            label,
            documentation: None,
        });
    }
    Ok(parameters)
}

fn project(info: SignatureInfo, label_offsets: bool) -> Result<SignatureHelp, String> {
    let parameters = project_parameters(
        &info.label,
        info.parameters.into_iter().map(|parameter| parameter.label),
        label_offsets,
    )?;
    // An extra argument remains an exact syntactic slot in the library, but
    // there is no corresponding LSP parameter index in this signature.
    let active_parameter = (info.active_parameter < parameters.len())
        .then(|| u32::try_from(info.active_parameter).ok())
        .flatten();
    Ok(SignatureHelp {
        signatures: vec![SignatureInformation {
            label: info.label,
            documentation: info.documentation.map(|value| {
                Documentation::MarkupContent(MarkupContent {
                    kind: MarkupKind::Markdown,
                    value,
                })
            }),
            parameters: Some(parameters),
            active_parameter: None,
        }],
        active_signature: Some(0),
        active_parameter,
    })
}

fn advance(offset: u32, text: &str) -> Result<u32, &'static str> {
    u32::try_from(text.encode_utf16().count())
        .ok()
        .and_then(|units| offset.checked_add(units))
        .ok_or("parameter label is too long")
}

#[cfg(test)]
mod tests {
    use super::{Span, project_parameters};
    use serde_json::json;

    #[test]
    fn signature_help_projects_byte_spans_as_utf16_or_exact_substrings() {
        // Synthetic display text: source identifiers are ASCII. Both the gap
        // and the first parameter contain a surrogate pair.
        let label = "fn 𝑓(𝑥: (i32, i32), flag: bool)";
        let spans = [Span::new(8, 24), Span::new(26, 36)];
        let project = |offsets| project_parameters(label, spans.into_iter(), offsets).unwrap();
        assert_eq!(
            json!(project(true)),
            json!([{"label": [6, 20]}, {"label": [22, 32]}])
        );
        assert_eq!(
            json!(project(false)),
            json!([{"label": "𝑥: (i32, i32)"}, {"label": "flag: bool"}])
        );
    }
}
