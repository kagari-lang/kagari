//! Intersect source routes before projecting signatures or limiting the menu.

use super::{
    CallParameters, CompletionCandidate, CompletionKind, CompletionList, CompletionOptions,
    ImportRank, Insertion, InsertionStyle, ModuleSlot,
    choice::Decision,
    names,
    qualifiers::{Continuation, Continuations},
};
use crate::{
    AnalyzerQueries,
    ide::imports::{ImportSuggestion, shared::SharedRoutes},
    lexical_index::LexicalIndex,
};
use kagari_base::{
    cancellation::CancellationToken, identity::definition::DefinitionId, span::Span,
};
use kagari_sema::{analysis::error::AnalysisError, db::ProjectView, declarations::DeclarationId};
use kagari_source::identity::FileId;
use std::collections::{BTreeMap, HashSet};

pub const DISPLAYED_DISCOVERIES: usize = 64;

type Label = (String, CompletionKind, Option<(DefinitionId, String)>);
type Group = Vec<CompletionCandidate>;

pub struct AgreedCompletion {
    pub replacement: Span,
    pub candidates: Vec<Group>,
    pub module_slot: Option<ModuleSlot>,
    pub imports: Vec<(ImportSuggestion, Group)>,
    pub deferred_matches: bool,
}

/// Each group retains its own logical documentation identities in view order.
pub fn complete(
    views: &[&ProjectView],
    file: FileId,
    offset: usize,
    lexical: Option<&LexicalIndex>,
    style: InsertionStyle,
    postfix: bool,
    cancel: &CancellationToken,
) -> Result<Option<AgreedCompletion>, AnalysisError> {
    let mut candidates = BTreeMap::<Label, Group>::new();
    let mut owners = Vec::new();
    let mut module_slot: Option<ModuleSlot> = None;
    let mut span = None;
    let mut deferred = false;
    let mut routes = SharedRoutes::new(views.iter().copied());
    for (index, view) in views.iter().enumerate() {
        let Some(CompletionList {
            replacement,
            candidates: items,
            module_slot: slot,
            imports,
            continuations,
            decision,
            deferred_matches,
        }) = view.queries().completion(
            file,
            offset,
            lexical,
            CompletionOptions {
                style,
                postfix,
                shared: routes.owner(index),
            },
            cancel,
        )?
        else {
            return Ok(None);
        };
        if span
            .replace(replacement)
            .is_some_and(|prior| prior != replacement)
        {
            return Ok(None);
        }
        if index == 0 {
            module_slot = slot
        } else {
            let same = match (&mut module_slot, slot) {
                (Some(a), Some(b)) => a.agree(b),
                (None, None) => true,
                _ => false,
            };
            if !same {
                return Ok(None);
            }
        }
        deferred |= deferred_matches;
        owners.push(Owner {
            view,
            decision,
            imports,
            continuations,
        });
        let mut unique = BTreeMap::new();
        for item in items {
            cancel.check()?;
            let route = item
                .trait_import
                .as_ref()
                .map(|(import, _)| (import.target.clone(), import.path.clone()));
            unique
                .entry((item.label.clone(), item.kind, route))
                .and_modify(|it| *it = None)
                .or_insert(Some(item));
        }
        if index == 0 {
            candidates = unique
                .into_iter()
                .filter_map(|(label, item)| Some((label, vec![item?])))
                .collect();
        } else {
            candidates.retain(|key, group| {
                unique
                    .remove(key)
                    .flatten()
                    .is_some_and(|item| agree(group, item))
            });
        }
    }
    let Some(replacement) = span else {
        return Ok(None);
    };
    let mut visible = Vec::new();
    let mut methods = BTreeMap::new();
    for ((label, _, route), group) in candidates {
        cancel.check()?;
        if let Some((target, path)) = route {
            let key = (path.len(), path);
            let entry = methods
                .entry((label, target))
                .or_insert_with(|| (key.clone(), Vec::new()));
            if entry.1.is_empty() || key < entry.0 {
                *entry = (key, group)
            }
        } else {
            visible.push(group)
        }
    }
    visible.extend(methods.into_values().map(|(_, group)| group));
    let mut imports = project(&owners, cancel)?;
    deferred |= imports.len() > DISPLAYED_DISCOVERIES;
    imports.truncate(DISPLAYED_DISCOVERIES);
    if !style.calls() {
        // Check intent and arity before degrading to a plain prefix. Disabling
        // callable snippets alone does not disable type applications.
        for group in visible
            .iter_mut()
            .chain(imports.iter_mut().map(|(_, group)| group))
        {
            for item in group {
                cancel.check()?;
                if matches!(item.choice, Insertion::Invoke(_))
                    || style == InsertionStyle::Plain && matches!(item.choice, Insertion::Apply(_))
                {
                    item.choice = Insertion::Plain;
                }
            }
        }
    }
    cancel.check()?;
    Ok(Some(AgreedCompletion {
        replacement,
        candidates: visible,
        module_slot,
        imports,
        deferred_matches: deferred,
    }))
}

struct Owner<'a> {
    view: &'a ProjectView,
    decision: Decision,
    imports: Vec<ImportSuggestion>,
    continuations: Continuations,
}

fn key(item: &ImportSuggestion) -> (ImportRank, &str, &str) {
    (item.rank, &item.label, &item.path)
}

fn project(
    owners: &[Owner<'_>],
    cancel: &CancellationToken,
) -> Result<Vec<(ImportSuggestion, Group)>, AnalysisError> {
    let mut result = Vec::new();
    let Some((first, rest)) = owners.split_first() else {
        return Ok(result);
    };

    let mut projected = HashSet::new();
    let mut routes = Vec::with_capacity(owners.len());
    'route: for alternatives in first.imports.chunk_by(|a, b| key(a) == key(b)) {
        let [route] = alternatives else { continue };
        cancel.check()?;
        routes.clear();
        routes.push(route);

        for owner in rest {
            cancel.check()?;
            let start = owner.imports.partition_point(|item| key(item) < key(route));
            let Some(other) = owner.imports.get(start) else {
                continue 'route;
            };
            if key(other) != key(route)
                || owner
                    .imports
                    .get(start + 1)
                    .is_some_and(|next| key(next) == key(route))
                || other.origin != route.origin
                || other.target.kind() != route.target.kind()
                || other.bindings != route.bindings
                || other.replacement != route.replacement
                || other.import != route.import
            {
                continue 'route;
            }
            routes.push(other);
        }
        // Once structural agreement is established, aliases of this same tuple
        // cannot change a view's signature or its destination.
        if !rest.is_empty()
            && !projected.insert((
                &route.label,
                routes.iter().map(|r| &r.target).collect::<Vec<_>>(),
            ))
        {
            continue;
        }
        let mut group = Vec::with_capacity(owners.len());
        let mut written = Vec::new();
        for (owner, route) in owners.iter().zip(&routes) {
            cancel.check()?;
            let mut item = match owner.continuations.get(&route.target) {
                Some(Continuation::Edited(choices)) => {
                    let Some((_, member)) = choices.get(&route.label) else {
                        continue 'route;
                    };
                    member.clone()
                }
                Some(Continuation::Missing) => continue 'route,
                continuation => {
                    if let Some(Continuation::Written(member)) = continuation
                        && !agree(&mut written, member.as_ref().clone())
                    {
                        continue 'route;
                    }
                    let Some(kind) = route.target.kind().and_then(names::kind) else {
                        continue 'route;
                    };
                    let mut item = CompletionCandidate::plain(&route.label, kind);
                    item.declaration = Some(DeclarationId::Definition(route.target.clone()));
                    item.origin = Some(route.origin);
                    item.unit_constructor = route.unit_constructor;
                    item
                }
            };
            item.insertion = Some(route.replacement.clone());

            owner
                .decision
                .choose(owner.view, &mut item, false, cancel)?;
            if !agree(&mut group, item) {
                continue 'route;
            }
        }
        if !written.is_empty() && written.len() != owners.len() {
            continue;
        }
        result.push((route.clone(), group));
        if result.len() > DISPLAYED_DISCOVERIES {
            break;
        }
    }

    Ok(result)
}

fn agree(group: &mut Group, item: CompletionCandidate) -> bool {
    if let Some(first) = group.first_mut() {
        if first.kind != item.kind
            || first.unit_constructor != item.unit_constructor
            || first.insertion != item.insertion
            || first.bindings != item.bindings
            || first.trait_import != item.trait_import
            || first.origin != item.origin
            || ((first.origin.is_none() || first.trait_import.is_some())
                && first.declaration != item.declaration)
        {
            return false;
        }
        match (&mut first.choice, &item.choice) {
            (Insertion::Invoke(a), Insertion::Invoke(b)) if a.arity() == b.arity() => {
                if let CallParameters::Named(names) = a {
                    for (index, name) in names.iter_mut().enumerate() {
                        if !matches!(b, CallParameters::Named(other) if other[index] == *name) {
                            name.clear()
                        }
                    }
                }
            }
            (a, b) if a == b => {}
            _ => return false,
        }
    }
    group.push(item);
    true
}

#[cfg(test)]
mod tests {
    use super::{
        CallParameters, CompletionCandidate, CompletionKind, Insertion, InsertionStyle, agree,
        complete,
    };
    use crate::ide::type_origins::tests::{APP, owners};

    #[test]
    fn postfix_agrees_only_on_the_physical_type_providers_it_uses() {
        let (head, _) = APP.split_once("    val token").unwrap();
        for (operand, agree) in [
            ("input", false),
            ("keep::<dep::Count>(n)", false),
            ("keep(42)", true),
        ] {
            let app = format!("{head}    {operand}.v;\n}}\n");
            let (file, [left, same, right]) = owners(&app);
            let offered = |views: &[_]| {
                complete(
                    views,
                    file,
                    app.find(".v;").unwrap() + 2,
                    None,
                    InsertionStyle::Templates,
                    true,
                    &Default::default(),
                )
                .unwrap()
                .unwrap()
                .candidates
                .iter()
                .any(|group| {
                    group[0].label == "val" && matches!(group[0].choice, Insertion::Postfix(_))
                })
            };
            assert!(offered(&[&left, &same]), "{operand}");
            assert!(offered(&[&right]), "{operand}");
            assert_eq!(offered(&[&left, &right]), agree, "{operand}");
        }
    }

    #[test]
    fn compatible_calls_keep_only_unanimous_parameter_names() {
        let call = |names: &[&str]| {
            let mut item = CompletionCandidate::plain("pair", CompletionKind::Function);
            item.choice = Insertion::Invoke(CallParameters::Named(
                names.iter().map(|name| (*name).into()).collect(),
            ));
            item
        };
        let mut group = vec![call(&["key", "value"])];
        assert!(agree(&mut group, call(&["key", "entry"])));
        assert!(agree(&mut group, call(&["key", "value"])));
        assert_eq!(group[0].choice, call(&["key", ""]).choice);
        assert!(!agree(&mut group, call(&["key"])));
    }
}
