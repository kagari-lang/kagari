use crate::language::{offset, range};
use kagari_analyzer::ide::hover::hover_at;
use kagari_base::cancellation::CancellationToken;
use kagari_sema::db::ProjectView;
use kagari_source::source::SourceFile;
use lsp_types::{Hover, HoverContents, MarkupContent, MarkupKind, Position};
use serde_json::{Value, to_value};
use std::sync::Arc;

pub(crate) fn run(
    input: &SourceFile,
    views: &[Arc<ProjectView>],
    position: Position,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    cancel.check().map_err(|_| "hover cancelled")?;
    let Some(offset) = offset(input, position) else {
        return Ok(Value::Null);
    };
    let mut agreed = None;
    for view in views {
        cancel.check().map_err(|_| "hover cancelled")?;
        let Some(source) = view.physical_sources().file(input.id()) else {
            continue;
        };
        if source.revision() != input.revision() {
            return Err("hover input revision does not match its semantic view".into());
        }
        let info = hover_at(view, input.id(), offset, cancel).map_err(|error| error.to_string())?;
        if agreed.as_ref().is_some_and(|previous| *previous != info) {
            return Ok(Value::Null);
        }
        agreed = Some(info);
    }
    cancel.check().map_err(|_| "hover cancelled")?;
    let Some(info) = agreed.flatten() else {
        return Ok(Value::Null);
    };
    let range = range(input, info.range).ok_or("invalid hover range in retained source")?;
    to_value(Hover {
        contents: HoverContents::Markup(MarkupContent {
            kind: MarkupKind::Markdown,
            value: info.markdown,
        }),
        range: Some(range),
    })
    .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::{Position, run};
    use kagari_sema::db::SemanticDb;
    use kagari_source::source_database::{SourceDatabase, SourceLayer};
    use serde_json::json;
    use std::sync::Arc;

    #[test]
    fn hover_range_counts_utf16_units_in_the_retained_line() {
        let text = include_str!("../../tests/fixtures/lsp/hover-docs.kgr");
        let mut sources = SourceDatabase::default();
        let file = sources
            .set("hover.kgr", text.into(), SourceLayer::Base)
            .unwrap();
        let cancel = Default::default();
        let view = Arc::new(
            SemanticDb::default()
                .snapshot(sources.snapshot(), &cancel)
                .unwrap(),
        );
        let source = view.physical_sources().file(file).unwrap();
        let views = [view.clone(), view.clone()];
        let hover = run(source, &views, Position::new(15, 41), &cancel).unwrap();
        assert_eq!(
            hover["range"],
            json!({
                "start": {"line": 15, "character": 39},
                "end": {"line": 15, "character": 44}
            })
        );
        assert_eq!(hover["contents"]["kind"], "markdown");
        assert!(
            run(source, &views, Position::new(15, 8), &cancel)
                .unwrap()
                .is_null()
        );
    }
}
