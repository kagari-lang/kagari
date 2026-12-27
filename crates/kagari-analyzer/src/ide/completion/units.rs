//! Distinguish a struct used as a path head from its independent Value binding.

use super::{
    CompletionCandidate, CompletionKind, CompletionSite, NameRole, SiteKind, Suffix, ValueUse,
    qualifiers,
};
use crate::ide::constructors::as_struct;
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::definition::DefinitionId,
};
use kagari_hir::hir::item::adt::Struct;
use kagari_sema::{db::ProjectView, declarations::DeclarationId, resolver::resolved::ResolvedName};
use kagari_syntax::token::TokenKind;
use kagari_types::ty::{NominalTy, Ty};
use std::mem;

fn header<'a>(view: &'a ProjectView, id: &DefinitionId) -> Option<&'a Struct> {
    let owner = view.module_by_identity(id.module())?;
    let ResolvedName::Struct(slot) = owner.declarations().definition_target(id)? else {
        return None;
    };
    Some(&owner.items().structs[slot.index()])
}

pub(super) fn accepts_arguments(
    view: &ProjectView,
    id: &DefinitionId,
    written: Option<usize>,
) -> bool {
    header(view, id).is_some_and(|item| {
        let arity = item.generic_params.len();
        arity != 0 && written.is_none_or(|count| count == arity)
    })
}

pub(super) fn select(
    view: &ProjectView,
    site: &CompletionSite<'_>,
    usage: ValueUse,
    suffix: Suffix<'_>,
    items: &mut Vec<CompletionCandidate>,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    // Generic suffixes are filtered together with auto-imports after Type
    // qualifiers have been removed.
    if suffix == Suffix::GenericCall {
        return Ok(());
    }
    let pattern = matches!(
        site.kind,
        SiteKind::Names(NameRole::Pattern)
            | SiteKind::Path {
                role: NameRole::Pattern,
                ..
            }
    );
    if usage == ValueUse::Qualifier || pattern && site.following == Some(TokenKind::LBrace) {
        items.retain(|item| !item.unit_constructor);
        return Ok(());
    }
    // Scope and member lookup emit each spelling's Type before its Value.
    // Any stronger Type winner is only a qualifier, not this operand.
    items.dedup_by(|value, ty| {
        if value.unit_constructor
            && ty.label == value.label
            && qualifiers::accepts(ValueUse::Qualifier, ty.kind)
        {
            mem::swap(value, ty);
            true
        } else {
            false
        }
    });
    items.retain(|item| {
        if item.kind != CompletionKind::Struct {
            return true;
        }
        let Some(DeclarationId::Definition(id)) = &item.declaration else {
            return true;
        };
        if item.unit_constructor {
            // Existing call syntax can invoke the constructed value via Fn.
            return usage == ValueUse::Operand || !pattern && usage == ValueUse::Callee;
        }
        // A local, an ambiguity or an inaccessible Value can leave only
        // the Type visible. It cannot stand in for the constructor.
        !header(view, id).is_some_and(|s| s.is_unit)
    });
    cancel.check()
}

pub(super) fn value_type(
    view: &ProjectView,
    item: &CompletionCandidate,
    expected: Option<&Ty>,
    explicit: Option<&[Ty]>,
) -> Option<Ty> {
    let DeclarationId::Definition(id) = item.declaration.as_ref()? else {
        return None;
    };
    let header = header(view, id)?;
    let arity = header.generic_params.len();
    let args = explicit.unwrap_or_default();
    if args.len() == arity && !args.iter().any(Ty::is_unresolved) {
        Some(Ty::script_struct(
            NominalTy {
                declaration: id.clone(),
                arguments: args.to_vec(),
                associated_types: Default::default(),
            },
            header.is_value,
        ))
    } else {
        expected
            .filter(|ty| {
                explicit.is_none()
                    && !ty.is_unresolved()
                    && as_struct(ty).is_some_and(|ty| &ty.declaration == id)
            })
            .cloned()
    }
}
