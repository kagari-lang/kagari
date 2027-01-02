//! Wire boundary for versioned, single-file syntax edits.

use super::decode;
use crate::language::{offset, range};
use kagari_analyzer::ide::syntax_edit::{Direction, join_lines, move_item};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_source::{
    line_index::{LineIndex, PositionEncoding},
    source::SourceFile,
};
use lsp_types::{Position, Range, TextEdit, VersionedTextDocumentIdentifier};
use serde::Deserialize;
use serde_json::{Value, json};

pub(super) const JOIN_LINES: &str = "kagari/joinLines";
pub(super) const MOVE_ITEM: &str = "kagari/moveItem";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Params {
    text_document: VersionedTextDocumentIdentifier,
    range: Range,
    direction: Option<Direction>,
}

pub(crate) struct SyntaxEdit {
    pub(crate) document: VersionedTextDocumentIdentifier,
    range: Range,
    operation: Operation,
}

enum Operation {
    Join,
    Move(Direction),
}

impl SyntaxEdit {
    pub(super) fn parse(method: &str, params: Value) -> Result<Self, String> {
        let params: Params = decode(params)?;
        let operation = match method {
            JOIN_LINES => Operation::Join,
            MOVE_ITEM => Operation::Move(params.direction.ok_or("moveItem requires direction")?),
            _ => unreachable!("syntax edit method"),
        };
        Ok(Self {
            document: params.text_document,
            range: params.range,
            operation,
        })
    }

    pub(super) fn run(
        self,
        input: &SourceFile,
        cancel: &CancellationToken,
    ) -> Result<Value, String> {
        let (Some(start), Some(end)) = (
            offset(input, self.range.start),
            offset(input, self.range.end),
        ) else {
            return Ok(Value::Null);
        };
        let selection = Span::new(start, end);
        let plan = match self.operation {
            Operation::Join => join_lines(input, selection, cancel),
            Operation::Move(direction) => move_item(input, selection, direction, cancel),
        }
        .map_err(|_| "syntax edit cancelled")?;
        let Some(edit) = plan else {
            return Ok(Value::Null);
        };
        let original = range(input, edit.range).ok_or("invalid syntax edit range")?;
        let selection = edited_range(original.start, &edit.replacement, edit.selection)
            .ok_or("invalid syntax edit selection")?;
        Ok(json!({
            "textDocument": self.document,
            "edits": [TextEdit::new(original, edit.replacement)],
            "selection": selection,
        }))
    }
}

fn edited_range(base: Position, replacement: &str, selection: Span) -> Option<Range> {
    let lines = LineIndex::new(replacement);
    let position = |offset| {
        let local = lines.position(replacement, offset, PositionEncoding::Utf16)?;
        let column = if local.line == 0 { base.character } else { 0 };
        Some(Position::new(
            base.line.checked_add(local.line.try_into().ok()?)?,
            column.checked_add(local.character.try_into().ok()?)?,
        ))
    };
    Some(Range::new(
        position(selection.start)?,
        position(selection.end)?,
    ))
}
