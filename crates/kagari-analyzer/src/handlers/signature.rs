use crate::language::offset;
use kagari_analyzer::ide::signature::{SignatureInfo, signature_help_at};
use kagari_base::cancellation::CancellationToken;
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
            continue;
        };
        if source.revision() != input.revision() {
            return Err("signature help input revision does not match its semantic view".into());
        }
        let signature = signature_help_at(view, input.id(), offset, cancel)
            .map_err(|error| error.to_string())?;
        if agreed
            .as_ref()
            .is_some_and(|previous| *previous != signature)
        {
            return Ok(Value::Null);
        }
        agreed = Some(signature);
    }
    cancel.check().map_err(|_| "signature help cancelled")?;
    let Some(info) = agreed.flatten() else {
        return Ok(Value::Null);
    };
    to_value(project(info)?).map_err(|error| error.to_string())
}

fn project(info: SignatureInfo) -> Result<SignatureHelp, String> {
    let mut offset = 0u32;
    let mut last_end = 0;
    let mut parameters = Vec::with_capacity(info.parameters.len());
    for parameter in info.parameters {
        let units = |start, end| {
            let text: &str = info
                .label
                .get(start..end)
                .ok_or("invalid parameter label range")?;
            u32::try_from(text.encode_utf16().count()).map_err(|_| "parameter label is too long")
        };
        let start = offset
            .checked_add(units(last_end, parameter.label.start)?)
            .ok_or("parameter label is too long")?;
        let end = start
            .checked_add(units(parameter.label.start, parameter.label.end)?)
            .ok_or("parameter label is too long")?;
        parameters.push(ParameterInformation {
            label: ParameterLabel::LabelOffsets([start, end]),
            documentation: None,
        });
        offset = end;
        last_end = parameter.label.end;
    }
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

#[cfg(test)]
mod tests {
    use super::{Position, run};
    use kagari_sema::db::SemanticDb;
    use kagari_source::source_database::{SourceDatabase, SourceLayer};
    use serde_json::json;
    use std::{slice, sync::Arc};

    #[test]
    fn signature_help_projects_parameter_spans_and_selection_separately() {
        let text = include_str!("../../tests/fixtures/lsp/signature-calls.kgr");
        let mut sources = SourceDatabase::default();
        let file = sources
            .set("signature.kgr", text.into(), SourceLayer::Base)
            .unwrap();
        let cancel = Default::default();
        let view = Arc::new(
            SemanticDb::default()
                .snapshot(sources.snapshot(), &cancel)
                .unwrap(),
        );
        let source = view.physical_sources().file(file).unwrap();
        let help = run(
            source,
            slice::from_ref(&view),
            Position::new(14, 23),
            &cancel,
        )
        .unwrap();
        assert_eq!(help["activeParameter"], 1);
        assert_eq!(help["activeSignature"], 0);
        assert_eq!(
            help["signatures"][0]["parameters"],
            json!([
                {"label": [9, 26]}, {"label": [28, 38]}
            ])
        );
    }
}
