//! Interface dispatch uses the exact closed slot and explicit parent rows.
//! All upcasts use the same unique preorder rooted at the current view.

use super::{
    check, check_modules,
    graph::{Graph, valid_access},
    target,
};
use crate::{
    program::{
        CompactVTable, ModuleRef,
        contract::{Call, Method, Row, View},
    },
    verify::{Rule, VerifiedVTableAbi, VerifyError},
};
use indexmap::IndexSet;
use kagari_base::cancellation::CancellationToken;
use kagari_types::ty::{NominalTy, Ty};
use std::collections::{HashMap, HashSet};

pub(crate) fn visible_view<'a>(
    graph: &Graph<'a>,
    owner: usize,
    interface: &NominalTy,
) -> Result<&'a View, VerifyError> {
    let view = graph
        .views
        .get(interface)
        .ok_or(Rule::Link.invalid("missing interface view"))?;
    Rule::Link.require(
        graph.access(owner, interface.declaration.module(), view.access),
        "interface view access",
    )?;
    Ok(view)
}

pub(crate) fn method<'a>(
    graph: &Graph<'a>,
    owner: usize,
    call: &Call,
) -> Result<&'a Method, VerifyError> {
    visible_view(graph, owner, &call.interface)?
        .methods
        .get(call.method_slot as usize)
        .ok_or(Rule::Link.invalid("compact interface method index"))
}

fn views(graph: &mut Graph<'_>, cancel: &CancellationToken) -> Result<(), VerifyError> {
    check_modules(graph.program, cancel, |owner, module| {
        for view in &module.interfaces {
            let root = &view.interface;
            let mut methods = HashSet::new();
            for method in &view.methods {
                check(cancel)?;
                Rule::Link.require(
                    !method.symbol.is_empty() && methods.insert(&method.symbol),
                    "duplicate or empty interface method symbol",
                )?;
            }
            let mut parents = HashSet::new();
            for parent in &view.parents {
                check(cancel)?;
                Rule::Link.require(
                    parents.insert(parent)
                        && graph.views.get(parent).is_some_and(|item| {
                            graph.access(owner, parent.declaration.module(), item.access)
                        }),
                    "unknown, invisible or duplicate parent view",
                )?;
            }
            let mut visiting = HashSet::new();
            let mut order = IndexSet::new();
            let mut pending = vec![(root, false)];
            while let Some((current, exit)) = pending.pop() {
                check(cancel)?;
                if exit {
                    visiting.remove(current);
                    continue;
                }
                Rule::Link.require(!visiting.contains(current), "cyclic interface inheritance")?;
                if !order.insert(current) {
                    continue;
                }
                if order.len() > u16::MAX as usize + 1 {
                    return Err(VerifyError::Limit("interface ancestry"));
                }
                visiting.insert(current);
                pending.push((current, true));
                let current = graph
                    .views
                    .get(current)
                    .ok_or(Rule::Link.invalid("missing parent view"))?;
                check(cancel)?;
                pending.extend(current.parents.iter().rev().map(|parent| (parent, false)));
            }
            graph.ancestry.insert(root, order);
        }
        Ok(())
    })
}

pub(super) fn resolve<'a>(
    graph: &mut Graph<'a>,
    cancel: &CancellationToken,
) -> Result<Vec<Vec<VerifiedVTableAbi>>, VerifyError> {
    views(graph, cancel)?;
    let mut definitions = HashMap::new();
    check_modules(graph.program, cancel, |owner, module| {
        for (index, row) in module.vtables.iter().enumerate() {
            check(cancel)?;
            let Some(table) = row.definition() else {
                continue;
            };
            let view = graph
                .views
                .get(&table.view)
                .ok_or(Rule::Link.invalid("unknown table view"))?;
            let key = (&table.receiver, &table.view);
            Rule::Link.require(
                definitions
                    .insert(key, (ModuleRef::new(owner), index))
                    .is_none(),
                "duplicate receiver and interface definition",
            )?;
            let physical = Row::new(ModuleRef::new(owner), index);
            if graph
                .patch
                .is_some_and(|patch| patch.tables.contains(&physical))
            {
                continue;
            }
            Rule::Link.require(
                valid_access(table.access)
                    && graph.access(owner, table.view.declaration.module(), view.access)
                    && table.targets.len() == view.methods.len()
                    && table.parents.len() == view.parents.len(),
                "dispatch table visibility or arity",
            )?;
            for (&binding, method) in table.targets.iter().zip(&view.methods) {
                check(cancel)?;
                let signature = target(graph, owner, binding)?;
                Rule::Link.require(
                    signature.params.iter().eq([&table.receiver]
                        .into_iter()
                        .chain(&method.signature.params))
                        && signature.result == method.signature.result,
                    "interface implementation signature",
                )?;
            }
            for (&binding, parent) in table.parents.iter().zip(&view.parents) {
                check(cancel)?;
                let ancestor = graph.table(owner, binding)?;
                Rule::Link.require(
                    ancestor.receiver == table.receiver && &ancestor.view == parent,
                    "interface parent row mismatch",
                )?;
            }
        }
        Ok(())
    })?;

    let mut result = Vec::with_capacity(graph.program.modules.len());
    check_modules(graph.program, cancel, |owner, module| {
        let mut abis = Vec::with_capacity(module.vtables.len());
        for row in &module.vtables {
            check(cancel)?;
            let (table, supplier) = match row {
                CompactVTable::Alias(row) => (
                    graph.table(owner, *row)?,
                    Some((row.owner, row.index as usize)),
                ),
                CompactVTable::Definition(table) => (table, None),
            };
            // Every immediate parent is checked above, and a receiver/view has
            // only one definition. A diamond therefore has one destination.
            let ancestry = graph.ancestry(&table.view)?;
            check(cancel)?;
            let ancestors = ancestry
                .iter()
                .skip(1)
                .map(|&view| {
                    definitions
                        .get(&(&table.receiver, view))
                        .copied()
                        .ok_or(Rule::Link.invalid("missing interface ancestor row"))
                })
                .collect::<Result<Box<[_]>, _>>()?;
            abis.push(VerifiedVTableAbi {
                supplier,
                ancestors,
                receiver: table.receiver.clone(),
                interface: Ty::interface(table.view.clone()),
            });
        }
        result.push(abis);
        Ok(())
    })?;
    Ok(result)
}
