//! Bare patterns that could change meaning when a shadowing name goes away.

use crate::{file::FileQueries, scope::ScopeIndex};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_hir::{
    hir::{
        expr::{Condition, ExprKind},
        stmt::StmtKind,
    },
    imports::ResolvedTarget,
};
use kagari_sema::{db::ModuleView, declarations::DeclarationId};
use kagari_types::names::NameNamespace;

pub(super) fn removing_local(
    file: &FileQueries<'_>,
    name: &str,
    cancel: &CancellationToken,
    renamed: impl Fn(&DeclarationId) -> bool,
) -> Result<bool, Cancelled> {
    let facts = file.facts();
    if !facts
        .names
        .items
        .lookup(name, NameNamespace::Value)
        .and_then(|hit| hit.target())
        .as_ref()
        .is_some_and(ResolvedTarget::is_pattern_constructor)
    {
        return Ok(false);
    }
    // Query the scope before the pattern introduces its own binding. A
    // capture barrier can hide the declaration but still block lookup.
    captures(file.module, name, cancel, |offset| {
        let (visible, occupied) =
            ScopeIndex::at(facts.lowered, facts.names, offset, offset, cancel);
        occupied.contains(name)
            && visible
                .iter()
                .find(|binding| binding.name == name)
                .and_then(|binding| facts.declarations.target(binding.resolved.clone()))
                .is_none_or(|declaration| renamed(&declaration.id))
    })
}

/// Only these roots admit bare constructors. Ordinary declarations always
/// bind, including their nested shorthand fields. Alternatives share binders.
pub(super) fn captures(
    module: ModuleView<'_>,
    name: &str,
    cancel: &CancellationToken,
    mut affected: impl FnMut(usize) -> bool,
) -> Result<bool, Cancelled> {
    let nodes = &module.lowered().module.nodes;
    let mut check = |pattern| -> Result<bool, Cancelled> {
        let mut found = false;
        nodes.visit_pattern_names(pattern, &mut |_, local| {
            cancel.check()?;
            if !found && nodes.local(local).name == name {
                found = affected(nodes.local_span(local).start);
            }
            Ok(())
        })?;
        Ok(found)
    };
    for (_, expr) in nodes.expressions() {
        cancel.check()?;
        match expr.kind {
            ExprKind::Match { arms, .. } => {
                for arm in arms.iter() {
                    cancel.check()?;
                    if check(arm.pattern)? {
                        return Ok(true);
                    }
                }
            }
            ExprKind::For { pattern, .. }
            | ExprKind::If {
                condition: Condition::Binding { pattern, .. },
                ..
            }
            | ExprKind::While {
                condition: Condition::Binding { pattern, .. },
                ..
            } if check(pattern)? => return Ok(true),
            _ => {}
        }
    }
    for (_, stmt) in nodes.statements() {
        cancel.check()?;
        if let StmtKind::Binding {
            pattern,
            else_block: Some(_),
            ..
        } = stmt.kind
            && check(pattern)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}
