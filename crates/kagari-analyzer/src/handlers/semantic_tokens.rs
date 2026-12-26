//! Negotiated semantic-token requests over one immutable document and its views.

mod legend;

use self::legend::Legend;
use crate::{handlers::decode, language, library};
use kagari_analyzer::ide::semantic_tokens::{Token, classify};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_sema::db::ProjectView;
use kagari_source::{identity::FileId, source::SourceFile};
use lsp_types::{
    InitializeParams, Position, Range, SemanticToken, SemanticTokens, SemanticTokensDelta,
    SemanticTokensDeltaParams, SemanticTokensEdit, SemanticTokensParams, SemanticTokensRangeParams,
    SemanticTokensServerCapabilities, Uri,
    request::{
        Request, SemanticTokensFullDeltaRequest, SemanticTokensFullRequest,
        SemanticTokensRangeRequest,
    },
};
use serde_json::{Value, to_value};
use std::{collections::BTreeMap, sync::Arc};

pub(crate) struct TokenRequest {
    uri: Uri,
    mode: Mode,
}

enum Mode {
    Full,
    Delta(String),
    Range(Range),
}

impl TokenRequest {
    pub(crate) fn parse(method: &str, params: Value) -> Option<Result<Self, String>> {
        Some(match method {
            SemanticTokensFullRequest::METHOD => {
                decode::<SemanticTokensParams>(params).map(|p| Self {
                    uri: p.text_document.uri,
                    mode: Mode::Full,
                })
            }
            SemanticTokensFullDeltaRequest::METHOD => decode::<SemanticTokensDeltaParams>(params)
                .map(|p| Self {
                    uri: p.text_document.uri,
                    mode: Mode::Delta(p.previous_result_id),
                }),
            SemanticTokensRangeRequest::METHOD => {
                decode::<SemanticTokensRangeParams>(params).map(|p| Self {
                    uri: p.text_document.uri,
                    mode: Mode::Range(p.range),
                })
            }
            _ => return None,
        })
    }

    pub(crate) fn uri(&self) -> &Uri {
        &self.uri
    }
}

#[derive(Default)]
pub(crate) struct TokenHistory {
    legend: Option<Arc<Legend>>,
    latest: BTreeMap<FileId, Arc<TokenEntry>>,
}

pub(crate) struct TokenEntry {
    serial: u64,
    tokens: Vec<SemanticToken>,
}

pub(crate) struct TokenWork {
    request: TokenRequest,
    legend: Arc<Legend>,
    previous: Option<Arc<TokenEntry>>,
    result_id: Option<u64>,
}

pub(crate) struct TokenResult {
    pub(crate) response: Value,
    pub(crate) entry: Option<TokenEntry>,
}

impl TokenHistory {
    pub(crate) fn negotiate(&mut self, params: &InitializeParams) {
        self.legend = Legend::negotiate(params).map(Arc::new);
    }

    pub(crate) fn capability(&self) -> Option<SemanticTokensServerCapabilities> {
        self.legend.as_ref().map(|legend| legend.options().into())
    }

    pub(crate) fn close(&mut self, file: FileId) {
        self.latest.remove(&file);
    }

    pub(crate) fn commit(&mut self, file: FileId, entry: TokenEntry) {
        if self
            .latest
            .get(&file)
            .is_none_or(|previous| previous.serial < entry.serial)
        {
            self.latest.insert(file, Arc::new(entry));
        }
    }

    pub(crate) fn work(
        &self,
        request: TokenRequest,
        file: FileId,
        open: bool,
        serial: u64,
    ) -> Option<TokenWork> {
        let legend = self.legend.as_ref()?;
        if !legend.accepts(&request.mode) {
            return None;
        }
        let previous = match &request.mode {
            Mode::Delta(id) if open => self
                .latest
                .get(&file)
                .filter(|previous| previous.serial.to_string() == *id)
                .cloned(),
            _ => None,
        };
        let result_id =
            (open && legend.delta() && !matches!(request.mode, Mode::Range(_))).then_some(serial);
        Some(TokenWork {
            request,
            legend: legend.clone(),
            previous,
            result_id,
        })
    }
}

impl TokenWork {
    pub(crate) fn run(
        self,
        input: &SourceFile,
        views: &[Arc<ProjectView>],
        cancel: &CancellationToken,
    ) -> Result<TokenResult, String> {
        let viewport = match &self.request.mode {
            Mode::Range(range) => viewport(input, *range)?,
            Mode::Full | Mode::Delta(_) => Span::new(0, input.text().len()),
        };
        let classified = classify(input, views, viewport, library::bundled, cancel)
            .map_err(|error| error.to_string())?;
        let encoded = encode(input, &classified, &self.legend, cancel)?;
        let result_id = self.result_id.map(|id| id.to_string());
        if let Some(previous) = self.previous.as_deref()
            && let Some(edits) = delta(&previous.tokens, &encoded, cancel)?
        {
            let response = to_value(SemanticTokensDelta { result_id, edits })
                .map_err(|error| error.to_string())?;
            check(cancel)?;
            return Ok(TokenResult {
                response,
                entry: self.result_id.map(|serial| TokenEntry {
                    serial,
                    tokens: encoded,
                }),
            });
        }
        let tokens = SemanticTokens {
            result_id,
            data: encoded,
        };
        let response = to_value(&tokens).map_err(|error| error.to_string())?;
        check(cancel)?;
        Ok(TokenResult {
            response,
            entry: self.result_id.map(|serial| TokenEntry {
                serial,
                tokens: tokens.data,
            }),
        })
    }
}

fn viewport(input: &SourceFile, range: Range) -> Result<Span, String> {
    let start = language::offset(input, range.start).ok_or("invalid semantic token range start")?;
    let end = language::offset(input, range.end).ok_or("invalid semantic token range end")?;
    if start > end {
        return Err("semantic token range is reversed".into());
    }
    Ok(Span::new(start, end))
}

fn encode(
    input: &SourceFile,
    tokens: &[Token],
    legend: &Legend,
    cancel: &CancellationToken,
) -> Result<Vec<SemanticToken>, String> {
    let mut result = Vec::new();
    let mut last = Position::default();
    for token in tokens {
        check(cancel)?;
        let Some((token_type, token_modifiers_bitset)) = legend.encode(token.style) else {
            continue;
        };
        let mut offset = token.span.start;
        // Single-line tokens work for all clients. Exclude CRLF from a
        // multiline string/comment's lengths just as LineIndex does.
        for line in input.text()[token.span.start..token.span.end].split_inclusive('\n') {
            check(cancel)?;
            let text = line.strip_suffix('\n').map_or(line, |trimmed| {
                trimmed.strip_suffix('\r').unwrap_or(trimmed)
            });
            let start = offset;
            offset += line.len();
            if text.is_empty() {
                continue;
            }
            let coords = language::range(input, Span::new(start, start + text.len()))
                .ok_or("semantic token coordinates are outside the document")?;
            result.push(SemanticToken {
                delta_line: coords.start.line - last.line,
                delta_start: if coords.start.line == last.line {
                    coords.start.character - last.character
                } else {
                    coords.start.character
                },
                length: coords.end.character - coords.start.character,
                token_type,
                token_modifiers_bitset,
            });
            last = coords.start;
        }
    }
    Ok(result)
}

fn delta(
    previous: &[SemanticToken],
    current: &[SemanticToken],
    cancel: &CancellationToken,
) -> Result<Option<Vec<SemanticTokensEdit>>, String> {
    let mut prefix = 0;
    for (left, right) in previous.iter().zip(current) {
        check(cancel)?;
        if left != right {
            break;
        }
        prefix += 1;
    }
    let previous = &previous[prefix..];
    let current = &current[prefix..];
    if previous.is_empty() && current.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let mut suffix = 0;
    for (left, right) in previous.iter().rev().zip(current.iter().rev()) {
        check(cancel)?;
        if left != right {
            break;
        }
        suffix += 1;
    }

    let indices = wire_index(prefix).zip(wire_index(previous.len() - suffix));
    Ok(indices.map(|(start, delete_count)| {
        let replacement = &current[..current.len() - suffix];
        vec![SemanticTokensEdit {
            start,
            delete_count,
            data: (!replacement.is_empty()).then(|| replacement.to_vec()),
        }]
    }))
}

fn wire_index(tokens: usize) -> Option<u32> {
    u32::try_from(tokens.checked_mul(5)?).ok()
}

fn check(cancel: &CancellationToken) -> Result<(), String> {
    cancel
        .check()
        .map_err(|_| "semantic tokens cancelled".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delta_uses_flat_indices_for_middle_insertions_removals_and_replacements() {
        let tokens = [0, 1, 2, 3, 4].map(|delta_start| SemanticToken {
            delta_start,
            ..Default::default()
        });
        let cancel = CancellationToken::default();
        for (old, new, deletion, inserted) in [
            (
                vec![tokens[0], tokens[4]],
                vec![tokens[0], tokens[1], tokens[4]],
                0,
                Some(vec![tokens[1]]),
            ),
            (
                vec![tokens[0], tokens[1], tokens[4]],
                vec![tokens[0], tokens[4]],
                5,
                None,
            ),
            (
                vec![tokens[0], tokens[1], tokens[4]],
                vec![tokens[0], tokens[2], tokens[3], tokens[4]],
                5,
                Some(vec![tokens[2], tokens[3]]),
            ),
        ] {
            assert_eq!(
                delta(&old, &new, &cancel).unwrap(),
                Some(vec![SemanticTokensEdit {
                    start: 5,
                    delete_count: deletion,
                    data: inserted
                }]),
            );
        }
        assert!(
            delta(&tokens, &tokens, &cancel)
                .unwrap()
                .unwrap()
                .is_empty()
        );
    }
}
