//! UTF-16 inlay hints over exact admitted source and semantic views.

use crate::{
    handlers::{RESOLVE_STAMPS, RequestInput},
    language::{offset, range},
    library::document_uri,
    protocol::{source_name, source_uri},
};
use kagari_analyzer::ide::inlay_hints::{self, Hint, HintKind, HintKinds, TypeLink};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_source::source::SourceFile;
use lsp_types::{
    InlayHint, InlayHintKind, InlayHintLabel, InlayHintLabelPart, Location, Range, TextEdit, Uri,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, to_value};
use std::hash::{BuildHasher, Hash, Hasher};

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
        annotation_edits: request.hint_stamp.is_some(),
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
            prior.retain_mut(|hint| {
                let Ok(index) = hints.binary_search_by_key(&hint.offset, |next| next.offset) else {
                    return false;
                };
                let next = &hints[index];
                // Identical information can remain useful even if one owner
                // cannot safely spell the annotation in that scope.
                if hint.annotation != next.annotation {
                    hint.annotation = None;
                }
                hint.kind == next.kind && hint.label == next.label && hint.links == next.links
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
        let (kind, label, padding_right) = match hint.kind {
            HintKind::Parameter => (
                InlayHintKind::PARAMETER,
                InlayHintLabel::String(format!("{}:", hint.label)),
                Some(true),
            ),
            HintKind::Type(_) => (
                InlayHintKind::TYPE,
                type_label(hint.label, hint.links, request),
                None,
            ),
        };
        let mut item = InlayHint {
            position,
            label,
            kind: Some(kind),
            text_edits: None,
            tooltip: None,
            padding_left: None,
            padding_right,
            data: None,
        };
        if let Some(annotation) = hint.annotation
            && let Some(owner) = request.hint_stamp
            && let Some(uri) = source_uri(input.name())
        {
            debug_assert_eq!(annotation.span, Span::new(hint.offset, hint.offset));
            let mut edit = Annotation {
                uri,
                text: annotation.text,
                stamp: String::new(),
            };
            edit.stamp = edit.signature(owner, &item)?;
            item.data = Some(to_value(edit).map_err(|err| err.to_string())?);
        }
        hints.push(item);
    }
    to_value(hints).map_err(|error| error.to_string())
}

fn type_label(label: String, links: Vec<TypeLink>, request: &RequestInput<'_>) -> InlayHintLabel {
    let part = |value: &str, location| InlayHintLabelPart {
        value: value.into(),
        tooltip: None,
        location,
        command: None,
    };
    let mut parts = Vec::new();
    let mut start = 0;
    for TypeLink {
        range: span,
        location: site,
    } in links
    {
        let Some(location) = request.views.iter().find_map(|view| {
            let source = view.source(site.file)?;
            Some(Location::new(
                document_uri(source)?,
                range(source, source.local_range(site)?)?,
            ))
        }) else {
            continue;
        };
        if parts.is_empty() {
            parts.push(part(": ", None));
        }
        if start < span.start {
            parts.push(part(&label[start..span.start], None));
        }
        parts.push(part(&label[span.start..span.end], Some(location)));
        start = span.end;
    }
    if parts.is_empty() {
        return InlayHintLabel::String(format!(": {label}"));
    }
    if start < label.len() {
        parts.push(part(&label[start..], None));
    }
    InlayHintLabel::LabelParts(parts)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Annotation {
    uri: Uri,
    text: String,
    stamp: String,
}

pub(crate) fn stamp(document: &impl Hash) -> u64 {
    RESOLVE_STAMPS.hash_one(document)
}

impl Annotation {
    // Editors may round-trip equivalent escapes and drive letters in links.
    fn signature(&self, owner: u64, hint: &InlayHint) -> Result<String, String> {
        let mut hash = RESOLVE_STAMPS.build_hasher();
        (
            "annotation",
            owner,
            self.uri.as_str(),
            &self.text,
            hint.position,
        )
            .hash(&mut hash);
        match &hint.label {
            InlayHintLabel::String(text) => (0u8, text).hash(&mut hash),
            InlayHintLabel::LabelParts(parts) => {
                (1u8, parts.len()).hash(&mut hash);
                for part in parts {
                    part.value.hash(&mut hash);
                    let link = part
                        .location
                        .as_ref()
                        .map(|location| {
                            source_name(&location.uri).map(|name| (name, location.range))
                        })
                        .transpose()?;
                    link.hash(&mut hash);
                }
            }
        }
        Ok(format!("{:016x}", hash.finish()))
    }
}

/// Resolve an already checked insertion. Reuse the current input identity
/// instead of preparing the same body once for each visible hint.
pub(crate) fn resolve(
    mut hint: InlayHint,
    current: impl FnOnce(&Uri) -> Option<u64>,
) -> Result<InlayHint, String> {
    if hint.text_edits.is_some()
        || hint.tooltip.is_some()
        || matches!(&hint.label, InlayHintLabel::LabelParts(parts) if parts.iter().any(|part| part.command.is_some() || part.tooltip.is_some()))
    {
        return Err("unexpected inlay hint edits or metadata".into());
    }
    let Some(data) = hint.data.as_ref() else {
        // Some clients request resolution even for a plain label.
        return Ok(hint);
    };
    let edit =
        Annotation::deserialize(data).map_err(|err| format!("invalid inlay hint data: {err}"))?;
    let owner = current(&edit.uri).ok_or("inlay hint document is no longer editable")?;
    if hint.kind != Some(InlayHintKind::TYPE)
        || hint.padding_left.unwrap_or_default()
        || hint.padding_right.unwrap_or_default()
        || edit.stamp != edit.signature(owner, &hint)?
    {
        return Err("inlay hint was changed or is stale".into());
    }
    hint.text_edits = Some(vec![TextEdit::new(
        Range::new(hint.position, hint.position),
        edit.text,
    )]);
    Ok(hint)
}
