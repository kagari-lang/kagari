//! UTF-16 inlay hints over exact admitted source and semantic views.

use crate::{
    handlers::RequestInput,
    language::{offset, range},
    library::document_uri,
};
use kagari_analyzer::ide::inlay_hints::{self, Hint, HintKind, HintKinds};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_source::source::SourceFile;
use lsp_types::{InlayHint, InlayHintKind, InlayHintLabel, InlayHintLabelPart, Location, Range};
use serde_json::{Value, to_value};

pub(crate) fn run(
    input: &SourceFile,
    request: &RequestInput<'_>,
    selection: Range,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let start = offset(input, selection.start).ok_or("invalid inlay hint range start")?;
    let end = offset(input, selection.end)
        .filter(|end| start <= *end)
        .ok_or("invalid inlay hint range end")?;
    let config = request.inlay_hints;
    let options = HintKinds {
        parameter_names: config.parameter_names,
        binding_types: config.binding_types,
        closure_parameter_types: config.closure_parameter_types,
        chained_types: config.chained_types,
    };
    let mut agreed: Option<Vec<Hint>> = None;
    for view in request.views {
        cancel.check().map_err(|_| "inlay hints cancelled")?;
        let hints = inlay_hints::hints(view, input, Span::new(start, end), options, cancel)
            .map_err(|error| error.to_string())?;
        if let Some(prior) = &mut agreed {
            prior.retain(|hint| {
                hints
                    .binary_search_by_key(&hint.offset, |next| next.offset)
                    .is_ok_and(|index| hints[index] == *hint)
            });
        } else {
            agreed = Some(hints);
        }
    }
    let mut hints = Vec::new();
    for hint in agreed.unwrap_or_default() {
        cancel.check().map_err(|_| "inlay hints cancelled")?;
        let position = range(input, Span::new(hint.offset, hint.offset))
            .ok_or("invalid inlay hint source site")?
            .start;
        let location = hint.location.and_then(|site| {
            let source = request
                .views
                .iter()
                .find_map(|view| view.source(site.file))?;
            Some(Location::new(
                document_uri(source)?,
                range(source, source.local_range(site)?)?,
            ))
        });
        let (kind, label, padding_right) = match hint.kind {
            HintKind::Parameter => (
                InlayHintKind::PARAMETER,
                InlayHintLabel::String(format!("{}:", hint.label)),
                Some(true),
            ),
            HintKind::Type => (
                InlayHintKind::TYPE,
                InlayHintLabel::LabelParts(vec![
                    InlayHintLabelPart {
                        value: ": ".into(),
                        tooltip: None,
                        location: None,
                        command: None,
                    },
                    InlayHintLabelPart {
                        value: hint.label,
                        tooltip: None,
                        location,
                        command: None,
                    },
                ]),
                None,
            ),
        };
        hints.push(InlayHint {
            position,
            label,
            kind: Some(kind),
            text_edits: None,
            tooltip: None,
            padding_left: None,
            padding_right,
            data: None,
        });
    }
    to_value(hints).map_err(|error| error.to_string())
}
