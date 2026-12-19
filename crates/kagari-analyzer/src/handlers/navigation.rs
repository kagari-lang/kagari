//! LSP navigation over the checked facts of retained document views.

use crate::{
    language::{offset, range},
    protocol::source_uri,
};
use kagari_analyzer::{AnalyzerQueries, ide::highlight::OccurrenceKind};
use kagari_base::cancellation::CancellationToken;
use kagari_sema::{analysis::error::AnalysisError, db::ProjectView, declarations::DeclarationId};
use kagari_source::{identity::FileSpan, source::SourceFile};
use kagari_types::ty::TyKind;
use lsp_types::{DocumentHighlight, DocumentHighlightKind, Location, Position};
use serde_json::{Value, to_value};
use std::sync::Arc;

pub(crate) fn type_definition(
    input: &SourceFile,
    views: &[Arc<ProjectView>],
    position: Position,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let target = agreed(input, views, position, cancel, |view, cursor| {
        nominal_site(view, input, cursor, cancel)
    })?;
    let location = target.and_then(|target| {
        views.iter().find_map(|view| {
            let source = view.source(target.file)?;
            Some(Location::new(
                source_uri(source.name())?,
                range(source, source.local_range(target)?)?,
            ))
        })
    });
    check_cancel(cancel)?;
    to_value(location).map_err(|error| error.to_string())
}

pub(crate) fn highlight(
    input: &SourceFile,
    views: &[Arc<ProjectView>],
    position: Position,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    let occurrences = agreed(input, views, position, cancel, |view, cursor| {
        view.queries()
            .document_highlights(input.id(), cursor, cancel)
    })?;
    let Some(occurrences) = occurrences else {
        return Ok(Value::Null);
    };
    let highlights = occurrences
        .into_iter()
        .map(|occurrence| {
            check_cancel(cancel)?;
            let range = range(input, occurrence.span).ok_or("invalid highlight span")?;
            let kind = match occurrence.kind {
                OccurrenceKind::Text => DocumentHighlightKind::TEXT,
                OccurrenceKind::Read => DocumentHighlightKind::READ,
                OccurrenceKind::Write => DocumentHighlightKind::WRITE,
            };
            Ok(DocumentHighlight {
                range,
                kind: Some(kind),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    check_cancel(cancel)?;
    to_value(highlights).map_err(|error| error.to_string())
}

fn nominal_site(
    view: &ProjectView,
    input: &SourceFile,
    offset: usize,
    cancel: &CancellationToken,
) -> Result<Option<FileSpan>, AnalysisError> {
    let queries = view.queries();
    let Some(module) = queries.analysis_at(input.id(), offset) else {
        return Ok(None);
    };
    let Some(ty) = queries
        .module(module.source().id(), cancel)?
        .and_then(|query| query.type_at(offset))
    else {
        return Ok(None);
    };
    let definition = match ty.kind() {
        TyKind::Host(ty)
        | TyKind::Struct(ty)
        | TyKind::Enum(ty)
        | TyKind::Trait(ty)
        | TyKind::NativeObject(ty) => &ty.declaration,
        TyKind::SelfType(definition) => definition,
        _ => return Ok(None),
    };
    Ok(view
        .declaration(&DeclarationId::Definition(definition.clone()))
        .and_then(|declaration| declaration.source_location()))
}

// IDs can differ across importer contexts even when the editor result is the
// same. Compare authored spans (including the revision for jump targets).
fn agreed<T: PartialEq>(
    input: &SourceFile,
    views: &[Arc<ProjectView>],
    position: Position,
    cancel: &CancellationToken,
    mut query: impl FnMut(&ProjectView, usize) -> Result<Option<T>, AnalysisError>,
) -> Result<Option<T>, String> {
    check_cancel(cancel)?;
    let Some(cursor) = offset(input, position) else {
        return Ok(None);
    };
    let mut agreed = None;
    for view in views {
        check_cancel(cancel)?;
        let Some(file) = view.physical_sources().file(input.id()) else {
            continue;
        };
        if file.revision() != input.revision() {
            return Err("navigation input revision does not match its semantic view".into());
        }
        let result = query(view, cursor).map_err(|error| error.to_string())?;
        check_cancel(cancel)?;
        let Some(result) = result else {
            return Ok(None);
        };
        if agreed.as_ref().is_some_and(|previous| previous != &result) {
            return Ok(None);
        }
        agreed = Some(result);
    }
    Ok(agreed)
}

fn check_cancel(cancel: &CancellationToken) -> Result<(), String> {
    cancel.check().map_err(|_| "navigation cancelled".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kagari_base::identity::{ModuleIdentity, PackageId};
    use kagari_core_source::include_foundation;
    use kagari_sema::db::SemanticDb;
    use kagari_source::{
        identity::FileId,
        package::{PackageEnvironment, PackageScope},
        source_database::{SourceDatabase, SourceLayer},
    };
    use lsp_types::Range;
    use serde_json::json;
    use std::collections::BTreeMap;

    const HIGHLIGHT: &str = include_str!("../../tests/fixtures/lsp/navigation-highlight.kgr");
    const MODELS: &str = include_str!("../../tests/fixtures/lsp/navigation-type-models.kgr");
    const INPUT: &str = include_str!("../../tests/fixtures/lsp/navigation-type-input.kgr");
    const MODELS_URI: &str = "mem://navigation-models.kgr";

    fn bind(
        sources: &mut SourceDatabase,
        uri: &str,
        package: &str,
        path: &str,
        text: &str,
    ) -> FileId {
        sources
            .bind_module(uri, ModuleIdentity::new(package, [path]).unwrap())
            .unwrap();
        sources
            .set(uri, text.to_owned(), SourceLayer::Base)
            .unwrap()
    }

    fn project(sources: &SourceDatabase, models_owner: Option<&str>) -> Arc<ProjectView> {
        let cancel = CancellationToken::default();
        let mut snapshot = sources.snapshot();
        if let Some(owner) = models_owner {
            let provider = PackageId::new(owner);
            let app = PackageScope {
                dependency_aliases: BTreeMap::from([("provider".into(), provider.clone())]),
                ..Default::default()
            };
            let packages = PackageEnvironment::from_projection(BTreeMap::from([
                (PackageId::new("app"), app),
                (provider, PackageScope::default()),
            ]))
            .unwrap();
            let models = ModuleIdentity::new(owner, ["models"]).unwrap();
            snapshot = snapshot
                .project_modules(
                    |file| {
                        Some(if file.name() == MODELS_URI {
                            models.clone()
                        } else {
                            file.module_identity().clone()
                        })
                    },
                    packages,
                    &cancel,
                )
                .unwrap();
        }
        let sources = include_foundation(snapshot, &cancel).unwrap();
        Arc::new(SemanticDb::default().snapshot(sources, &cancel).unwrap())
    }

    fn model_sources() -> (SourceDatabase, FileId) {
        let mut sources = SourceDatabase::default();
        let file = bind(
            &mut sources,
            "mem://navigation-input.kgr",
            "app",
            "root",
            INPUT,
        );
        bind(&mut sources, MODELS_URI, "provider", "models", MODELS);
        (sources, file)
    }

    fn exact_range(line: u32, start: u32, end: u32) -> Range {
        Range::new(Position::new(line, start), Position::new(line, end))
    }

    fn item(line: u32, start: u32, end: u32, kind: DocumentHighlightKind) -> Value {
        json!({"range": exact_range(line, start, end), "kind": kind})
    }

    #[test]
    fn lsp_navigation_type_definition_follows_checked_nominal_identity() {
        let (sources, file) = model_sources();
        let views = [
            project(&sources, Some("provider")),
            project(&sources, Some("other-provider")),
        ];
        let input = views[0].physical_sources().file(file).unwrap();
        let cancel = CancellationToken::default();
        for (cursor, target) in [
            (Position::new(3, 4), exact_range(0, 11, 16)), // inferred generic struct through an import alias
            (Position::new(7, 4), exact_range(4, 16, 22)), // Host value
            (Position::new(11, 4), exact_range(6, 9, 13)), // enum value
            (Position::new(14, 18), exact_range(10, 10, 14)), // trait bound
        ] {
            assert_eq!(
                type_definition(input, &views, cursor, &cancel).unwrap(),
                json!({"uri": MODELS_URI, "range": target}),
                "{cursor:?}"
            );
        }
        assert_eq!(
            type_definition(input, &views, Position::new(15, 4), &cancel).unwrap(),
            Value::Null,
            "a generic parameter is not its trait bound"
        );
    }

    #[test]
    fn lsp_navigation_type_definition_requires_physical_revision_agreement() {
        let (mut sources, file) = model_sources();
        let old = project(&sources, Some("provider"));
        sources
            .set(
                MODELS_URI,
                format!("{MODELS}\n// new revision\n"),
                SourceLayer::Overlay,
            )
            .unwrap();
        let new = project(&sources, Some("provider"));
        let physical = sources.snapshot();
        let input = physical.file(file).unwrap();
        let position = Position::new(3, 4);
        let cancel = CancellationToken::default();
        let previous =
            type_definition(input, std::slice::from_ref(&old), position, &cancel).unwrap();
        assert_eq!(
            previous,
            json!({"uri": MODELS_URI, "range": exact_range(0, 11, 16)})
        );
        assert_eq!(
            previous,
            type_definition(input, std::slice::from_ref(&new), position, &cancel).unwrap()
        );
        assert_eq!(
            type_definition(input, &[old, new], position, &cancel).unwrap(),
            Value::Null
        );
    }

    #[test]
    fn lsp_navigation_highlight_distinguishes_shadowing_and_write_destinations() {
        use DocumentHighlightKind as Kind;

        let mut sources = SourceDatabase::default();
        let file = bind(
            &mut sources,
            "mem://navigation-highlight.kgr",
            "app",
            "root",
            HIGHLIGHT,
        );
        let views = [project(&sources, None), project(&sources, None)];
        let input = views[0].physical_sources().file(file).unwrap();
        let cancel = CancellationToken::default();
        let at = |line, character| {
            highlight(input, &views, Position::new(line, character), &cancel).unwrap()
        };
        assert_eq!(
            at(20, 27),
            json!([
                item(12, 8, 13, Kind::TEXT),
                item(13, 4, 9, Kind::WRITE),
                item(18, 35, 40, Kind::READ),
                item(19, 20, 25, Kind::READ),
                item(20, 27, 32, Kind::READ),
            ])
        );
        assert_eq!(
            at(7, 16),
            json!([
                item(1, 8, 13, Kind::TEXT),
                item(7, 16, 21, Kind::READ),
                item(18, 28, 33, Kind::WRITE),
                item(19, 12, 17, Kind::WRITE),
                item(21, 12, 17, Kind::READ),
            ])
        );
        assert_eq!(at(20, 23), Value::Null, "inside an emoji surrogate pair");
        assert_eq!(at(20, 24), Value::Null, "on the literal, not a symbol");
        cancel.cancel();
        assert_eq!(
            highlight(input, &views, Position::new(20, 27), &cancel).unwrap_err(),
            "navigation cancelled"
        );
        assert_eq!(
            type_definition(input, &views, Position::new(20, 27), &cancel).unwrap_err(),
            "navigation cancelled"
        );
    }

    #[test]
    fn lsp_navigation_highlight_keeps_imported_symbol_sites_in_the_active_document() {
        use DocumentHighlightKind as Kind;

        let (sources, file) = model_sources();
        let views = [project(&sources, Some("provider"))];
        let input = views[0].physical_sources().file(file).unwrap();
        let cancel = CancellationToken::default();
        let expected = json!([
            item(0, 23, 28, Kind::TEXT),
            item(0, 32, 36, Kind::TEXT),
            item(2, 20, 24, Kind::TEXT),
            item(2, 34, 38, Kind::TEXT),
        ]);
        for position in [Position::new(0, 32), Position::new(2, 20)] {
            assert_eq!(
                highlight(input, &views, position, &cancel).unwrap(),
                expected
            );
        }
    }
}
