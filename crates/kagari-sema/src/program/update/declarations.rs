//! Check written declarations and generated relationships against installed contracts.
use super::{Result, SourceChanges, check, reject};
use crate::program::ProgramCheckError;
use crate::{
    CheckedAnalysis, aggregates::AggregateCatalog, db::signatures::SignedModule,
    declarations::Declarations, resolver::resolved::ResolvedName, semantic::body_slots::BodyNode,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    observe,
};
use kagari_hir::{
    collections::{HashMap, HashSet},
    hir::{
        ids::BodyOwner,
        item::{
            Item, ModuleItems,
            function::{FunctionImplementation, FunctionKind},
        },
    },
    imports::{
        NamespaceId, ResolvedTarget,
        bindings::PerNamespace,
        catalog::NamespaceCatalog,
        scope::{NameResolution, NameTable},
    },
};
use kagari_types::{names::NameNamespace, ty::TyKind};
use std::{hash::Hash, sync::Arc};

#[derive(Default)]
pub(super) struct Lookups {
    members: PerNamespace<HashSet<String>>,
    fresh: HashSet<DefinitionId>,
    receivers: Vec<DefinitionId>,
}

fn items(headers: &ModuleItems) -> impl Iterator<Item = Item> + '_ {
    headers
        .items
        .iter()
        .copied()
        .filter(|item| !matches!(item, Item::Function(_) | Item::Static(_) | Item::Const(_)))
        .chain(headers.functions.iter().map(|f| Item::Function(f.id)))
        .chain(headers.statics.iter().map(|s| Item::Static(s.id)))
        .chain(headers.consts.iter().map(|c| Item::Const(c.id)))
}

fn key(declarations: &Declarations, item: Item) -> Result<&DefinitionId> {
    let id = match item {
        Item::Impl(id) => declarations.impl_identity(id),
        Item::Function(id) => declarations.definition(ResolvedName::Function(id)),
        Item::Static(id) => declarations.definition(ResolvedName::Static(id)),
        Item::Const(id) => declarations.definition(ResolvedName::Const(id)),
        Item::Module(id) => declarations.definition(ResolvedName::Module(id)),
        Item::Struct(id) => declarations.definition(ResolvedName::Struct(id)),
        Item::Enum(id) => declarations.definition(ResolvedName::Enum(id)),
        Item::Trait(id) => declarations.definition(ResolvedName::Trait(id)),
        Item::NativeType(id) => declarations.definition(ResolvedName::NativeType(id)),
        Item::TypeAlias(id) => declarations.definition(ResolvedName::TypeAlias(id)),
    };
    id.ok_or_else(|| reject("missing source declaration identity"))
}

impl Lookups {
    pub(super) fn compare(
        &mut self,
        old: &CheckedAnalysis,
        new: &SignedModule,
        aggregates: &AggregateCatalog,
        same_headers: bool,
        changes: &mut SourceChanges,
        cancel: &CancellationToken,
    ) -> Result<()> {
        // An unchanged lowering with its installed signatures carries both
        // written and resolved contracts. Binding deltas are checked separately.
        if Arc::ptr_eq(&old.lowered, &new.lowered)
            && (same_headers || Arc::ptr_eq(&old.signatures, &new.signatures))
        {
            return Ok(());
        }
        let before = &old.lowered.module;
        let current = &new.lowered.module;
        // The workspace digest excludes lexical declarations and initializer
        // expressions. Compare those explicitly even on a header hit.
        let needs_check = |headers: &ModuleItems, item| {
            !same_headers
                || match item {
                    Item::Const(_) => true,
                    Item::Static(id) => headers.statics[id.index()].owner.is_some(),
                    Item::Function(id) => matches!(
                        headers.functions[id.index()].kind,
                        FunctionKind::Local { .. }
                    ),
                    _ => false,
                }
        };
        let mut installed = HashMap::default();
        for item in items(&before.headers).filter(|&item| needs_check(&before.headers, item)) {
            check(cancel)?;
            installed.insert(key(&old.declarations, item)?, item);
        }
        let mut prev_refs = Vec::new();
        let mut next_refs = Vec::new();
        let a = old.signatures.facts().signature_facts();
        let b = new.signatures.facts().signature_facts();
        for item in items(&current.headers).filter(|&item| needs_check(&current.headers, item)) {
            check(cancel)?;
            let name = key(&new.declarations, item)?;
            let Some(previous) = installed.remove(name) else {
                self.addition(new, item, name)?;
                changes.changed.insert(name.clone());
                continue;
            };
            if before.item_contract(previous, &mut prev_refs)
                != current.item_contract(item, &mut next_refs)
                || prev_refs.iter().zip(&next_refs).any(|(&x, &y)| {
                    a.type_ref(x) != b.type_ref(y) || a.constraint(x) != b.constraint(y)
                })
                || old.signatures.facts().type_bounds(name)
                    != new.signatures.facts().type_bounds(name)
            {
                return Err(reject(format!(
                    "changed installed source declaration: {name:?}"
                )));
            }
            match (previous, item) {
                (Item::Const(x), Item::Const(y)) => {
                    if before.body_content_hash(BodyOwner::Const(x))
                        != current.body_content_hash(BodyOwner::Const(y))
                    {
                        changes.changed.insert(name.clone());
                    }
                }
                (Item::Function(x), Item::Function(y)) => {
                    let prev = old
                        .signatures
                        .facts()
                        .function(x)
                        .expect("checked function");
                    let next = new.signatures.facts().function(y).expect("signed function");
                    if prev.bounds != next.bounds
                        || prev.generic_params != next.generic_params
                        || prev.return_type != next.return_type
                        || prev
                            .params
                            .iter()
                            .zip(&next.params)
                            .any(|(x, y)| x.ty != y.ty)
                    {
                        return Err(reject(format!("changed installed signature: {name:?}")));
                    }
                    // Swapping two labels can rebind a use in an otherwise
                    // byte-identical body. Recheck it and refresh its metadata.
                    if prev
                        .params
                        .iter()
                        .zip(&next.params)
                        .any(|(x, y)| x.name != y.name)
                    {
                        changes.changed.insert(name.clone());
                    }
                }
                _ => {}
            }
        }
        if let Some((name, _)) = installed.into_iter().next() {
            return Err(reject(format!(
                "removed installed source declaration: {name:?}"
            )));
        }
        if !same_headers {
            self.compare_derived(
                old,
                &new.declarations,
                aggregates,
                &mut changes.changed,
                cancel,
            )?;
        }
        Ok(())
    }

    fn compare_derived(
        &mut self,
        old: &CheckedAnalysis,
        declarations: &Declarations,
        aggregates: &AggregateCatalog,
        changed: &mut HashSet<DefinitionId>,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let mut requests = declarations.derived_impls().peekable();
        if requests.peek().is_none() {
            return Ok(());
        }
        // Alignment rejected removals and reserved fresh occurrences for additions.
        // The sealed signature includes inferred bounds absent from the written owner.
        let before = old
            .aggregates
            .scope(cancel)
            .map_err(|_| ProgramCheckError::Cancelled)?;
        let after = aggregates
            .scope(cancel)
            .map_err(|_| ProgramCheckError::Cancelled)?;
        for (id, _) in requests {
            check(cancel)?;
            let next = after.implementation_signature(id).expect("checked derive");
            if let Some(previous) = before.implementation_signature(id) {
                if previous != next {
                    return Err(reject(format!(
                        "changed installed derived implementation: {id:?}"
                    )));
                }
            } else {
                self.add_receiver(Some(next.for_type.kind()))?;
                changed.insert(id.clone());
                changed.extend(next.methods.values().cloned());
            }
        }
        Ok(())
    }

    fn addition(&mut self, module: &SignedModule, item: Item, id: &DefinitionId) -> Result<()> {
        let headers = &module.lowered.module.headers;
        match item {
            Item::Module(_) | Item::Trait(_) | Item::NativeType(_) => {
                return Err(reject(format!(
                    "new declaration requires installation: {id:?}"
                )));
            }
            Item::Function(f)
                if headers.functions[f.index()].implementation
                    != FunctionImplementation::Script =>
            {
                return Err(reject("cannot add a native or required function"));
            }
            Item::Impl(index) => {
                let declaration = &headers.impls[index.index()];
                let receiver = declaration
                    .for_type
                    .and_then(|ty| module.signatures.facts().signature_facts().type_ref(ty));
                self.add_receiver(receiver.map(|r| r.ty.kind()))?;
            }
            Item::Struct(_) | Item::Enum(_) => {
                self.fresh.insert(id.clone());
            }
            _ => {}
        }
        Ok(())
    }

    fn add_receiver(&mut self, receiver: Option<&TyKind>) -> Result<()> {
        let Some(TyKind::Struct(t) | TyKind::ValueStruct(t) | TyKind::Enum(t)) = receiver else {
            return Err(reject(
                "new implementation requires a fresh outer nominal type",
            ));
        };
        self.receivers.push(t.declaration.clone());
        Ok(())
    }

    pub(super) fn validate(&self) -> Result<()> {
        if self.receivers.iter().any(|id| !self.fresh.contains(id)) {
            return Err(reject("new implementation on an installed outer type"));
        }
        Ok(())
    }

    pub(super) fn affected_bindings(
        &mut self,
        old: &CheckedAnalysis,
        new: &SignedModule,
        changed: &mut HashSet<DefinitionId>,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let names = new.names.facts();
        let before = &old.names;
        // HIR shares a scope only when all candidates, their targets and
        // trait introductions remain valid. Qualified and constant users
        // still participate in affect_users independently of this table.
        if Arc::ptr_eq(&before.items, &names.items) {
            return Ok(());
        }
        let existing = before.items.spellings().map(|name| (name, false));
        let incoming = names.items.spellings().map(|name| (name, true));
        for (name, incoming) in existing.chain(incoming) {
            check(cancel)?;
            // A spelling has a single entry containing all namespaces.
            if incoming && before.items.entry(name, NameNamespace::Value).is_some() {
                continue;
            }
            for ns in NameNamespace::ALL {
                let prev = target(&before.items, &before.catalog, name, ns);
                let next = target(&names.items, &names.catalog, name, ns);
                // A facade can withdraw access without changing the local
                // target. Only qualified readers depend on that access.
                let access = |table: &NameTable| {
                    let owner = old.lowered.source.module_identity();
                    let (candidates, _) = table.candidates(name, ns)?;
                    candidates
                        .iter()
                        .map(|item| item.visibility)
                        .reduce(|a, b| {
                            if a.allows_reexport(owner, b, owner) {
                                a
                            } else {
                                b
                            }
                        })
                };
                if prev != next || access(&before.items) != access(&names.items) {
                    self.members[ns].insert(name.to_owned());
                }
                if prev != next {
                    for &owner in before.root_users(name, ns) {
                        check(cancel)?;
                        changed.insert(owner_key(old, owner).clone());
                    }
                }
            }
        }
        if !before.has_method_calls() {
            return Ok(());
        }
        let catalog = old
            .aggregates
            .scope(cancel)
            .map_err(|_| ProgramCheckError::Cancelled)?;
        for declaration in catalog.traits() {
            check(cancel)?;
            if before.imports.includes_method_trait(&declaration.id)
                != names.imports.includes_method_trait(&declaration.id)
            {
                for method in &declaration.methods {
                    for &call in old.names.method_calls(&method.name) {
                        check(cancel)?;
                        if old.typed.type_table().depends_on_method_scope(call) {
                            changed.insert(owner_key(old, call.body().expect("call body")).clone());
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn affect_users<'a>(
        &self,
        modules: impl Iterator<Item = &'a CheckedAnalysis> + Clone,
        changed: &mut HashSet<DefinitionId>,
        cancel: &CancellationToken,
    ) -> Result<()> {
        for (ns, members) in self.members.iter().filter(|(_, names)| !names.is_empty()) {
            for old in modules.clone() {
                check(cancel)?;
                intersect(members, old.names.member_users(ns), cancel, |owners| {
                    for &owner in owners {
                        check(cancel)?;
                        changed.insert(owner_key(old, owner).clone());
                    }
                    Ok(())
                })?;
            }
        }
        // Join the installed provider groups once. A change to one
        // constant probes its key even in a module with many other uses.
        let mut pending = Vec::new();
        for id in changed.iter() {
            check(cancel)?;
            if id.kind() == Some(DefinitionKind::Const) {
                pending.push(id.clone());
            }
        }
        if pending.is_empty() {
            return Ok(());
        }
        let mut local = HashMap::default();
        let mut imported = HashMap::<_, Vec<_>>::default();
        for old in modules {
            check(cancel)?;
            observe::count("sema.constant_reader_modules", 1);
            for (provider, uses) in old.names.constant_users() {
                check(cancel)?;
                if provider == old.lowered.source.module_identity() {
                    local.insert(provider, (old, uses));
                } else {
                    for (key, owners) in uses {
                        check(cancel)?;
                        imported.entry(key).or_default().push((old, owners));
                    }
                }
            }
        }
        while let Some(key) = pending.pop() {
            check(cancel)?;
            let here = local
                .get(key.module())
                .and_then(|&(old, uses)| Some((old, uses.get(&key)?)));
            for (old, owners) in here
                .into_iter()
                .chain(imported.remove(&key).into_iter().flatten())
            {
                observe::count("sema.constant_readers", owners.len());
                for &owner in owners {
                    check(cancel)?;
                    let id = owner_key(old, owner);
                    if changed.insert(id.clone()) && matches!(owner, BodyOwner::Const(_)) {
                        pending.push(id.clone());
                    }
                }
            }
        }
        Ok(())
    }
}

// Probe the smaller set. Neither a single edit in a large module nor a
// broad rename with a small importer requires walking the larger side.
fn intersect<'a, K: Eq + Hash, V: AsRef<[BodyOwner]>>(
    keys: &HashSet<K>,
    users: &'a HashMap<K, V>,
    cancel: &CancellationToken,
    mut visit: impl FnMut(&'a [BodyOwner]) -> Result<()>,
) -> Result<()> {
    if keys.len() < users.len() {
        for key in keys {
            check(cancel)?;
            if let Some(owners) = users.get(key) {
                visit(owners.as_ref())?;
            }
        }
    } else {
        for (key, owners) in users {
            check(cancel)?;
            if keys.contains(key) {
                visit(owners.as_ref())?;
            }
        }
    }
    Ok(())
}

fn owner_key(old: &CheckedAnalysis, owner: BodyOwner) -> &DefinitionId {
    let local = match owner {
        BodyOwner::Function(id) => ResolvedName::Function(id),
        BodyOwner::Static(id) => ResolvedName::Static(id),
        BodyOwner::Const(id) => ResolvedName::Const(id),
    };
    old.declarations
        .definition(local)
        .expect("checked lookup owner")
}

#[derive(PartialEq)]
enum Target<'a> {
    Absent,
    Ambiguous,
    Module(&'a ModuleIdentity),
    Definition(&'a DefinitionId),
}

fn target<'a>(
    names: &NameTable,
    catalog: &'a NamespaceCatalog,
    name: &str,
    ns: NameNamespace,
) -> Target<'a> {
    match names.lookup(name, ns) {
        Some(NameResolution::Unique(
            ResolvedTarget::Source(source)
            | ResolvedTarget::UnitConstructor(source)
            | ResolvedTarget::Namespace(NamespaceId::Associated(source)),
        )) => catalog
            .source_definition(&source)
            .map_or(Target::Absent, Target::Definition),
        Some(NameResolution::Unique(ResolvedTarget::Namespace(namespace))) => catalog
            .module_for_namespace(&namespace)
            .map_or(Target::Absent, Target::Module),
        Some(NameResolution::Ambiguous) => Target::Ambiguous,
        Some(NameResolution::Unresolved) | None => Target::Absent,
    }
}
