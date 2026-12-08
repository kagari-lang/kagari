//! LSP completion projection and validation of the client-roundtripped resolve data.

use crate::{
    language::{offset, range},
    protocol::{source_name, source_uri},
};
use kagari_analyzer::{
    AnalyzerQueries,
    ide::completion::{CompletionCandidate, CompletionKind},
};
use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_sema::{db::ProjectView, declarations::DeclarationId};
use kagari_source::{
    identity::{FileId, Revision},
    source::SourceFile,
    source_database::normalize_source_name,
};
use lsp_types::{
    CompletionItem, CompletionItemKind, CompletionList, CompletionTextEdit, Documentation,
    MarkupContent, MarkupKind, Position, Range, TextEdit, Uri,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, to_value};
use std::{
    collections::BTreeMap,
    hash::{BuildHasher, RandomState},
    sync::{Arc, LazyLock},
};

// Keep the data stateless and process-local. The client echoes a stamp, not semantic
// IDs or a list index that could refer to a different item after a context change.
static RESOLVE_STAMPS: LazyLock<RandomState> = LazyLock::new(RandomState::new);

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct CompletionResolveData {
    uri: Uri,
    file: FileId,
    revision: Revision,
    offset: usize,
    stamp: String,
}

type Label = (String, CompletionKind);
type Candidates = BTreeMap<Label, Vec<CompletionCandidate>>;

struct Context<'a> {
    view: &'a ProjectView,
    stamp: u64,
}

struct AgreedCompletion<'a> {
    contexts: Vec<Context<'a>>,
    replacement: Span,
    // Each candidate retains its own context's declaration ID for documentation.
    candidates: Candidates,
}

pub(crate) fn run(
    input: &SourceFile,
    views: &[Arc<ProjectView>],
    position: Position,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    check_cancel(cancel)?;
    let Some(offset) = offset(input, position) else {
        return Ok(Value::Null);
    };
    let mut items = Vec::new();
    if let Some(completions) = agreed_completion(input, views, offset, cancel)?
        && !completions.candidates.is_empty()
    {
        let uri = source_uri(input.name()).ok_or("completion input has no document URI")?;
        let edit_range = replacement_range(input, &completions)?;
        for ((label, kind), candidates) in &completions.candidates {
            check_cancel(cancel)?;
            let mut data = CompletionResolveData {
                uri: uri.clone(),
                file: input.id(),
                revision: input.revision(),
                offset,
                stamp: String::new(),
            };
            data.stamp = completions.stamp(&data, label, *kind, candidates);
            items.push(CompletionItem {
                label: label.clone(),
                kind: Some(item_kind(*kind)),
                text_edit: Some(text_edit(edit_range, label)),
                data: Some(to_value(data).map_err(|err| err.to_string())?),
                ..CompletionItem::default()
            });
        }
    }
    check_cancel(cancel)?;
    // Syntactic recovery (e.g. `items.`) does not require a server retry: this is
    // the complete set of available candidates for the retained source and prefix.
    to_value(CompletionList {
        is_incomplete: false,
        items,
    })
    .map_err(|err| err.to_string())
}

pub(crate) fn resolve_uri(item: &CompletionItem) -> Result<Uri, String> {
    Ok(decode_data(item)?.uri)
}

pub(crate) fn resolve(
    input: &SourceFile,
    views: &[Arc<ProjectView>],
    mut item: CompletionItem,
    cancel: &CancellationToken,
) -> Result<Value, String> {
    check_cancel(cancel)?;
    let data = decode_data(&item)?;
    if data.file != input.id()
        || data.revision != input.revision()
        || source_name(&data.uri)?
            != normalize_source_name(input.name()).map_err(|err| err.to_string())?
    {
        return Err("completion item input no longer matches the current document revision".into());
    }
    let completions = agreed_completion(input, views, data.offset, cancel)?
        .ok_or("completion item location is no longer available")?;
    let edit_range = replacement_range(input, &completions)?;
    let candidates = completions
        .candidates
        .iter()
        .find_map(|((label, kind), candidates)| {
            (label == &item.label
                && item.kind == Some(item_kind(*kind))
                && item.text_edit == Some(text_edit(edit_range, label))
                && data.stamp == completions.stamp(&data, label, *kind, candidates))
            .then_some(candidates)
        })
        .ok_or("completion item identity is invalid or stale")?;
    item.documentation =
        agreed_documentation(&completions.contexts, candidates, cancel)?.map(|value| {
            Documentation::MarkupContent(MarkupContent {
                kind: MarkupKind::Markdown,
                value,
            })
        });
    check_cancel(cancel)?;
    to_value(item).map_err(|err| err.to_string())
}

fn decode_data(item: &CompletionItem) -> Result<CompletionResolveData, String> {
    let value = item
        .data
        .as_ref()
        .ok_or("missing completion item resolve data")?;
    let data = CompletionResolveData::deserialize(value)
        .map_err(|err| format!("invalid completion item resolve data: {err}"))?;
    if data.stamp.len() != 16 || !data.stamp.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("invalid completion item resolve stamp".into());
    }
    source_name(&data.uri)?;
    Ok(data)
}

fn agreed_completion<'a>(
    input: &SourceFile,
    views: &'a [Arc<ProjectView>],
    offset: usize,
    cancel: &CancellationToken,
) -> Result<Option<AgreedCompletion<'a>>, String> {
    let mut contexts = Vec::new();
    for view in views {
        check_cancel(cancel)?;
        let Some(file) = view.physical_sources().file(input.id()) else {
            continue;
        };
        if file.revision() != input.revision() || file.name() != input.name() {
            return Err("completion input does not match its semantic view".into());
        }
        contexts.push(Context {
            view,
            stamp: RESOLVE_STAMPS.hash_one((
                view.revision(),
                view.physical_sources().packages(),
                file.module_identity(),
            )),
        });
    }
    let mut agreed: Option<(Span, Candidates)> = None;
    for context in &contexts {
        let Some(list) = context
            .view
            .queries()
            .completion(input.id(), offset, cancel)
            .map_err(|err| err.to_string())?
        else {
            return Ok(None);
        };
        let mut unique = BTreeMap::new();
        for candidate in list.candidates {
            check_cancel(cancel)?;
            unique
                .entry((candidate.label.clone(), candidate.kind))
                .and_modify(|it| *it = None)
                .or_insert(Some(candidate));
        }
        if let Some((replacement, prior)) = &mut agreed {
            if *replacement != list.replacement {
                return Ok(None);
            }
            prior.retain(|label, candidates| {
                let Some(next) = unique.remove(label).flatten() else {
                    return false;
                };
                if !same_target(&candidates[0], &next) {
                    return false;
                }
                candidates.push(next);
                true
            });
        } else {
            agreed = Some((
                list.replacement,
                unique
                    .into_iter()
                    .filter_map(|(label, candidate)| Some((label, vec![candidate?])))
                    .collect(),
            ));
        }
    }
    check_cancel(cancel)?;
    Ok(agreed.map(|(replacement, candidates)| AgreedCompletion {
        contexts,
        replacement,
        candidates,
    }))
}

fn same_target(a: &CompletionCandidate, b: &CompletionCandidate) -> bool {
    match (a.origin, b.origin) {
        (Some(a), Some(b)) => a == b,
        (None, None) => a.declaration == b.declaration,
        _ => false,
    }
}

impl AgreedCompletion<'_> {
    fn stamp(
        &self,
        data: &CompletionResolveData,
        label: &str,
        kind: CompletionKind,
        candidates: &[CompletionCandidate],
    ) -> String {
        let mut targets: Vec<_> = self
            .contexts
            .iter()
            .zip(candidates)
            .map(|(context, candidate)| {
                let origin = candidate.origin.map(|origin| {
                    (
                        origin.file,
                        origin.revision,
                        origin.range.start,
                        origin.range.end,
                    )
                });
                // Local bindings are identified by their exact source site, not transient analysis slots.
                let declaration = candidate
                    .declaration
                    .as_ref()
                    .filter(|id| !matches!(id, DeclarationId::Binding(_)));
                RESOLVE_STAMPS.hash_one((context.stamp, origin, declaration))
            })
            .collect();
        targets.sort_unstable();
        let stamp = RESOLVE_STAMPS.hash_one((
            data.uri.as_str(),
            data.file,
            data.revision,
            data.offset,
            label,
            kind,
            self.replacement.start,
            self.replacement.end,
            targets,
        ));
        format!("{stamp:016x}")
    }
}

fn agreed_documentation(
    contexts: &[Context<'_>],
    candidates: &[CompletionCandidate],
    cancel: &CancellationToken,
) -> Result<Option<String>, String> {
    let mut agreed = None;
    for (context, candidate) in contexts.iter().zip(candidates) {
        check_cancel(cancel)?;
        let documentation = candidate
            .declaration
            .as_ref()
            .and_then(|id| context.view.queries().documentation(id))
            .map(|docs| docs.documentation)
            .filter(|docs| !docs.trim().is_empty());
        let Some(documentation) = documentation else {
            return Ok(None);
        };
        if agreed.as_ref().is_some_and(|prev| prev != &documentation) {
            return Ok(None);
        }
        agreed = Some(documentation);
    }
    Ok(agreed)
}

fn replacement_range(
    input: &SourceFile,
    completions: &AgreedCompletion<'_>,
) -> Result<Range, String> {
    range(input, completions.replacement).ok_or_else(|| "invalid completion edit range".into())
}

fn text_edit(range: Range, label: &str) -> CompletionTextEdit {
    CompletionTextEdit::Edit(TextEdit::new(range, label.into()))
}

fn item_kind(kind: CompletionKind) -> CompletionItemKind {
    match kind {
        CompletionKind::Binding => CompletionItemKind::VARIABLE,
        CompletionKind::Field => CompletionItemKind::FIELD,
        CompletionKind::Function => CompletionItemKind::FUNCTION,
        CompletionKind::Keyword => CompletionItemKind::KEYWORD,
        CompletionKind::Method => CompletionItemKind::METHOD,
    }
}

fn check_cancel(cancel: &CancellationToken) -> Result<(), String> {
    cancel.check().map_err(|_| "completion cancelled".into())
}

#[cfg(test)]
mod tests {
    use super::{decode_data, resolve, resolve_uri, run};
    use crate::protocol::source_name;
    use kagari_base::{
        cancellation::CancellationToken,
        identity::{ModuleIdentity, PackageId},
    };
    use kagari_core_source::include_foundation;
    use kagari_sema::db::{ProjectView, SemanticDb};
    use kagari_source::{
        package::{PackageEnvironment, PackageScope},
        source::SourceFile,
        source_database::{SourceDatabase, SourceLayer, SourceSnapshot},
    };
    use lsp_types::{
        CompletionItem, CompletionItemKind, CompletionList, CompletionTextEdit, Documentation,
        MarkupContent, MarkupKind, Position, Range, TextEdit, Uri,
    };
    use serde_json::{from_value, to_value};
    use std::sync::Arc;

    const ITEMS: &str = include_str!("../../tests/fixtures/lsp/completion-items.kgr");
    const CONTEXT: &str = include_str!("../../tests/fixtures/lsp/completion-context.kgr");
    const DEPENDENCY: &str = include_str!("../../tests/fixtures/lsp/completion-dependency.kgr");

    #[test]
    fn completion_resolve_round_trips_uri_and_hydrates_only_the_issued_item() {
        for (uri, expected) in [
            (
                "FILE://localhost/C:/work/./completion%25.kgr",
                "file:///c:/work/completion%25.kgr",
            ),
            (
                "Untitled:Folder/../Completion%2fkgr?q#Frag",
                "untitled:Folder/../Completion%2fkgr?q#Frag",
            ),
        ] {
            let cancel = CancellationToken::default();
            let uri: Uri = uri.parse().unwrap();
            let mut sources = SourceDatabase::default();
            let name = source_name(&uri).unwrap();
            let id = sources
                .set(&name, ITEMS.into(), SourceLayer::Overlay)
                .unwrap();
            let snapshot = sources.snapshot();
            let input = snapshot.file(id).unwrap();
            let view = analyze(snapshot.clone());
            let views = [view];
            let line = u32::try_from(
                ITEMS
                    .lines()
                    .position(|line| line.contains("items.length"))
                    .unwrap(),
            )
            .unwrap();
            // The CJK character is one UTF-16 unit, and the emoji is two.
            assert!(
                run(input, &views, Position::new(line, 21), &cancel)
                    .unwrap()
                    .is_null()
            );
            let list = complete(input, &views, Position::new(line, 33));
            assert!(!list.is_incomplete);
            let [item] = list.items.as_slice() else {
                panic!("{list:?}")
            };
            assert_eq!(item.label, "length");
            assert_eq!(item.kind, Some(CompletionItemKind::FIELD));
            assert_eq!(
                item.text_edit,
                Some(CompletionTextEdit::Edit(TextEdit::new(
                    Range::new(Position::new(line, 31), Position::new(line, 37)),
                    "length".into(),
                )))
            );
            assert!(item.documentation.is_none());
            let routed_uri = resolve_uri(item).unwrap();
            assert_eq!(routed_uri.as_str(), expected);
            assert_eq!(
                sources.file_id(&source_name(&routed_uri).unwrap()),
                Some(id)
            );

            let mut resolved: CompletionItem =
                from_value(resolve(input, &views, item.clone(), &cancel).unwrap()).unwrap();
            assert_eq!(
                resolved.documentation.take(),
                Some(Documentation::MarkupContent(MarkupContent {
                    kind: MarkupKind::Markdown,
                    value: "The **first** stored value.".into(),
                }))
            );
            assert_eq!(&resolved, item);

            let mut tampered = item.clone();
            tampered.label = "measure".into();
            assert!(
                resolve(input, &views, tampered, &cancel)
                    .unwrap_err()
                    .contains("identity")
            );
            let mut tampered = item.clone();
            let mut data = decode_data(item).unwrap();
            data.offset -= 1; // Same label and edit range are still offered here.
            tampered.data = Some(to_value(data).unwrap());
            assert!(
                resolve(input, &views, tampered, &cancel)
                    .unwrap_err()
                    .contains("identity")
            );
            let mut malformed = item.clone();
            malformed.data = None;
            assert!(resolve_uri(&malformed).unwrap_err().contains("missing"));

            let mut changed_text = ITEMS.to_owned();
            changed_text.push('\n');
            sources
                .set(&name, changed_text, SourceLayer::Overlay)
                .unwrap();
            let changed = sources.snapshot();
            let changed_view = analyze(changed.clone());
            assert!(
                resolve(
                    changed.file(id).unwrap(),
                    &[changed_view],
                    item.clone(),
                    &cancel
                )
                .unwrap_err()
                .contains("document revision")
            );
            cancel.cancel();
            assert!(
                resolve(input, &views, item.clone(), &cancel)
                    .unwrap_err()
                    .contains("cancelled")
            );
        }
    }

    #[test]
    fn completion_does_not_choose_a_same_named_member_from_conflicting_contexts() {
        let mut sources = SourceDatabase::default();
        for (name, package, text) in [
            ("/editor.kgr", "app", CONTEXT),
            ("/left.kgr", "left", DEPENDENCY),
            ("/right.kgr", "right", DEPENDENCY),
        ] {
            sources
                .bind_module(name, ModuleIdentity::root(package))
                .unwrap();
            sources
                .set(name, text.into(), SourceLayer::Overlay)
                .unwrap();
        }
        let file = sources.file_id("/editor.kgr").unwrap();
        let snapshot = sources.snapshot();
        let input = snapshot.file(file).unwrap();
        let left = analyze(with_alias(&snapshot, "left"));
        let right = analyze(with_alias(&snapshot, "right"));
        let cursor = Position::new(1, 10);
        let left_items = complete(input, std::slice::from_ref(&left), cursor).items;
        let right_items = complete(input, std::slice::from_ref(&right), cursor).items;
        assert_eq!(left_items.len(), 1);
        assert_eq!(right_items.len(), 1);
        assert_eq!(left_items[0].label, "length");
        assert_eq!(right_items[0].label, "length");
        assert!(
            resolve(
                input,
                std::slice::from_ref(&right),
                left_items[0].clone(),
                &Default::default()
            )
            .unwrap_err()
            .contains("identity")
        );
        assert!(complete(input, &[left, right], cursor).items.is_empty());
    }

    fn complete(
        input: &SourceFile,
        views: &[Arc<ProjectView>],
        cursor: Position,
    ) -> CompletionList {
        from_value(run(input, views, cursor, &Default::default()).unwrap()).unwrap()
    }

    fn analyze(snapshot: SourceSnapshot) -> Arc<ProjectView> {
        let cancel = CancellationToken::default();
        let snapshot = include_foundation(snapshot, &cancel).unwrap();
        Arc::new(SemanticDb::default().snapshot(snapshot, &cancel).unwrap())
    }

    fn with_alias(snapshot: &SourceSnapshot, dependency: &str) -> SourceSnapshot {
        let app = PackageScope {
            dependency_aliases: [("dep".into(), PackageId::new(dependency))].into(),
            ..PackageScope::default()
        };
        let packages = PackageEnvironment::from_projection(
            [
                (PackageId::new("app"), app),
                (PackageId::new("left"), PackageScope::default()),
                (PackageId::new("right"), PackageScope::default()),
            ]
            .into(),
        )
        .unwrap();
        snapshot.clone().with_packages(packages)
    }
}
