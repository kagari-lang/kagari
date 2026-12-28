//! Expression imports edit either the head or a member, never both.

use super::{
    CompletionCandidate, CompletionKind, CompletionSite, Insertion, NameRole, SiteKind, ValueUse,
    expected, names, units,
};
use crate::{
    ide::{
        cursor::first_at_or_after,
        imports::{CallArity, ImportMatcher, ImportRank, ImportSuggestion},
    },
    sites::generics::{starts_generic_scope, type_parameters},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_hir::imports::catalog::LookupResult;
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
    declarations::DeclarationId,
    resolver::resolved::ResolvedName,
};
use kagari_syntax::{
    ast::{
        borrow::{Ast, AstNode},
        expr::CallExpr,
        visit::NodeRef,
    },
    token::TokenKind,
};
use kagari_types::{names::NameNamespace, surface::builtin_types};
use std::{
    collections::{BTreeMap, HashSet, btree_map::Entry},
    mem,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Suffix<'a> {
    None,
    GenericCall,
    Member(&'a str),
}

pub(super) fn suffix<'a>(
    site: &CompletionSite<'a>,
    cancel: &CancellationToken,
) -> Result<Suffix<'a>, Cancelled> {
    if site.following != Some(TokenKind::ColonColon)
        || !matches!(site.kind, SiteKind::Names(role) | SiteKind::Path { role, .. } if role.is_value())
    {
        return Ok(Suffix::None);
    }
    let Some(&body) = site.enclosing.first() else {
        return Ok(Suffix::None);
    };
    let mut tokens = body
        .tokens()
        .skip(first_at_or_after(body, site.replacement.end));
    for token in &mut tokens {
        cancel.check()?;
        match token.lexical_kind() {
            TokenKind::ColonColon => break,
            kind if kind.is_trivia() => continue,
            _ => return Ok(Suffix::None),
        }
    }
    for token in tokens {
        cancel.check()?;
        match token.lexical_kind() {
            TokenKind::Lt => return Ok(Suffix::GenericCall),
            TokenKind::Ident => return Ok(Suffix::Member(token.text())),
            kind if kind.is_trivia() => continue,
            _ => break,
        }
    }
    Ok(Suffix::None)
}

pub(super) fn accepts(usage: ValueUse, kind: CompletionKind) -> bool {
    let qualifier = matches!(
        kind,
        CompletionKind::Module
            | CompletionKind::Struct
            | CompletionKind::Enum
            | CompletionKind::Trait
            | CompletionKind::TypeAlias
            | CompletionKind::TypeParameter
            | CompletionKind::Primitive
    );
    match usage {
        ValueUse::Callee => !qualifier,
        ValueUse::Qualifier => qualifier,
        _ => true,
    }
}

pub(super) fn shadowed<'a>(
    site: &CompletionSite<'a>,
    names: &mut HashSet<&'a str>,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    for &node in site.enclosing.iter().rev() {
        for parameter in type_parameters(node)
            .into_iter()
            .flat_map(|list| list.params())
        {
            cancel.check()?;
            if let Some(name) = parameter.name() {
                names.insert(name.source_text());
            }
        }
        if starts_generic_scope(node) {
            break;
        }
    }
    names.extend(
        builtin_types()
            .iter()
            .map(|spec| spec.name)
            .filter(|&name| name != "String"),
    );
    Ok(())
}

pub(super) fn missing_head<'a>(
    module: ModuleView<'_>,
    site: &CompletionSite<'a>,
    cancel: &CancellationToken,
) -> Result<Option<&'a str>, Cancelled> {
    let SiteKind::Path {
        segments,
        role: NameRole::Expression,
        owner: None,
    } = &site.kind
    else {
        return Ok(None);
    };
    let &[head] = segments.as_slice() else {
        return Ok(None);
    };
    let names = module.names();
    if head == "Self"
        || !matches!(
            names
                .catalog
                .lookup_name(&names.items, head, NameNamespace::Type, cancel)?,
            LookupResult::Missing
        )
    {
        return Ok(None);
    }
    let mut occupied = HashSet::new();
    shadowed(site, &mut occupied, cancel)?;
    Ok((!occupied.contains(head)).then_some(head))
}

// Only a call on this path constrains its arity. In `outer(To::make)`
// the surrounding argument list belongs to a different callee.
fn path_call<'a>(site: &CompletionSite<'a>) -> Option<Ast<'a, CallExpr>> {
    let mut nodes = site.enclosing.iter().rev().copied();
    let path @ NodeRef::PathExpr(_) = nodes.find(|node| node.expression().is_some())? else {
        return None;
    };
    let mut span = path.body_span();
    for parent in nodes {
        match parent {
            NodeRef::ParenExpr(_) => span = parent.body_span(),
            NodeRef::CallExpr(call) if call.callee()?.body_span() == span => {
                return Some(call);
            }
            _ => break,
        }
    }
    None
}

pub(super) fn generic_calls(
    view: &ProjectView,
    site: &CompletionSite<'_>,
    candidates: &mut Vec<CompletionCandidate>,
    imports: &mut Vec<ImportSuggestion>,
) {
    let call = path_call(site);
    // `Tag::<T>` owns its list on the path; `Tag::<T>()` owns it on the call.
    // Count closed syntax slots even if an argument has no checked type yet.
    let types = expected::path_arguments(site)
        .or_else(|| call.and_then(|call| call.generic_args()))
        .filter(|args| args.data().close.as_ref().is_some())
        .map(|args| args.data().arguments.entries.len());
    let arity = call.map(CallArity::of);
    let accepts = |id: &DefinitionId, constructor: bool| {
        if constructor {
            return units::accepts_arguments(view, id, types);
        }
        let Some(arity) = arity else { return true };
        if id.kind() != Some(DefinitionKind::Function) {
            return true;
        }
        let Some(owner) = view.module_by_identity(id.module()) else {
            return false;
        };
        let Some(ResolvedName::Function(slot)) = owner.declarations().definition_target(id) else {
            return false;
        };
        let function = &owner.items().functions[slot.index()];
        arity.accepts(function.params.len(), function.generic_params.len())
    };
    candidates.retain(|item| match &item.declaration {
        Some(DeclarationId::Definition(id)) => accepts(id, item.unit_constructor),
        _ => true,
    });
    imports.retain(|route| accepts(&route.target, route.unit_constructor));
}

fn accepts_member(
    owner: &DefinitionId,
    member: &CompletionCandidate,
    call: Option<CallArity>,
    cancel: &CancellationToken,
) -> Result<bool, Cancelled> {
    let Some(call) = call else {
        return Ok(true);
    };
    let Insertion::Invoke(params) = &member.choice else {
        // Associated constants only carry scalar values, never a callable.
        return Ok(member.kind != CompletionKind::Const);
    };
    let Some(application) = &member.application else {
        return Ok(call.accepts(params.arity(), 0));
    };
    let alias = (owner.kind() == Some(DefinitionKind::TypeAlias)).then_some(&application.receiver);
    call.accepts_method(params.arity(), &application.parameters, alias, cancel)
}

// All routes have already passed the importer's access, binding and package
// checks. Only member lookup (including misses) is shared by canonical owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Continuation {
    Missing,
    Written(Box<CompletionCandidate>),
    Edited(BTreeMap<String, (ImportRank, CompletionCandidate)>),
}

pub(super) type Continuations = BTreeMap<DefinitionId, Continuation>;

fn select(
    owner: &DefinitionId,
    members: Vec<CompletionCandidate>,
    editing: Option<(&ImportMatcher<'_>, ValueUse)>,
    call: Option<CallArity>,
    cancel: &CancellationToken,
) -> Result<Continuation, Cancelled> {
    let Some((matcher, usage)) = editing else {
        let mut members = members.into_iter();
        return Ok(match (members.next(), members.next()) {
            (Some(member), None) if accepts_member(owner, &member, call, cancel)? => {
                Continuation::Written(Box::new(member))
            }
            _ => Continuation::Missing,
        });
    };
    // Arity cannot disambiguate two applicable declarations with the same name.
    let mut seen = HashSet::new();
    let mut choices = BTreeMap::new();
    for member in members {
        cancel.check()?;
        if !seen.insert(member.label.clone()) {
            choices.remove(&member.label);
        } else if accepts(usage, member.kind)
            && accepts_member(owner, &member, call, cancel)?
            && let Some(rank) = matcher.rank(&member.label)
        {
            choices.insert(member.label.clone(), (rank, member));
        }
    }
    Ok(Continuation::Edited(choices))
}

pub(super) fn check(
    view: &ProjectView,
    module: ModuleView<'_>,
    site: CompletionSite<'_>,
    suffix: Suffix<'_>,
    usage: ValueUse,
    imports: &mut Vec<ImportSuggestion>,
    cancel: &CancellationToken,
) -> Result<Continuations, AnalysisError> {
    let mut checked = Continuations::new();
    let editing = matches!(site.kind, SiteKind::Path { .. });
    if imports.is_empty() {
        return Ok(checked);
    }
    let matcher = match suffix {
        _ if editing => ImportMatcher::completion(site.prefix),
        Suffix::Member(name) => ImportMatcher::exact(name),
        _ => return Ok(checked),
    };
    // An apparent callee after `Map::` may belong to the next statement.
    let call = if editing && usage != ValueUse::Callee {
        None
    } else {
        path_call(&site).map(CallArity::of)
    };
    let routes = mem::take(imports);
    let mut lookup = site;
    for route in &routes {
        cancel.check()?;
        let evidence = match checked.entry(route.target.clone()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                lookup.kind = SiteKind::Path {
                    segments: route.path.split("::").collect(),
                    role: NameRole::Expression,
                    owner: None,
                };
                let members =
                    names::in_path(view, module, &lookup, None, Some((route, &matcher)), cancel)?;
                entry.insert(select(
                    &route.target,
                    members,
                    editing.then_some((&matcher, usage)),
                    call,
                    cancel,
                )?)
            }
        };
        match evidence {
            Continuation::Written(_) => imports.push(route.clone()),
            Continuation::Edited(choices) => {
                for (label, (rank, _)) in choices.iter() {
                    cancel.check()?;
                    let mut item = route.clone();
                    item.label.clone_from(label);
                    item.replacement.clone_from(label);
                    item.rank = *rank;
                    imports.push(item);
                }
            }
            Continuation::Missing => {}
        }
    }
    if editing {
        ImportSuggestion::sort(imports);
    }
    Ok(checked)
}
