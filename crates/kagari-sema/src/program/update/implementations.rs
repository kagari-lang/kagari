//! Align anonymous impls by origin before comparing their resolved signatures.
use super::{CheckedProgram, Result, check, preparation_error, reject};
use crate::{
    db::{ModuleView, ProjectView},
    declarations::Declarations,
    resolver::resolved::ResolvedName,
};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_hir::{
    collections::HashMap,
    hir::item::{Item, Module},
};
use kagari_types::language::Protocol;
use std::ptr;

#[derive(PartialEq, Eq, Hash)]
enum Header<'a> {
    Written([u8; 32]),
    Derived(&'a DefinitionId, Protocol),
}

/// The type definition survives changes to its lowering-local slot and request sites.
/// Its fields and predicates are checked separately during update admission.
fn headers<'a>(
    module: &'a Module,
    declarations: &'a Declarations,
) -> impl Iterator<Item = Header<'a>> {
    let mut refs = Vec::new();
    let written = module
        .headers
        .impls
        .iter()
        .map(move |item| Header::Written(module.item_contract(Item::Impl(item.id), &mut refs)));
    written.chain(declarations.derived_impls().map(|(_, request)| {
        let owner = ResolvedName::from_source_item(request.owner)
            .and_then(|name| declarations.definition(name))
            .expect("declared derive owner");
        Header::Derived(owner, request.protocol)
    }))
}

fn implementation_order(
    before: &Module,
    previous: &Declarations,
    file: ModuleView<'_>,
    cancel: &CancellationToken,
) -> Result<Option<Vec<u32>>> {
    let current = &file.lowered().module;
    let unchanged = ptr::eq(before, current);
    if unchanged && !previous.reordered_impls() {
        return Ok(None);
    }
    let installed = previous.implementation_ids();
    let mut order = Vec::new();
    order
        .try_reserve_exact(file.declarations().implementation_ids().len())
        .map_err(|_| reject("implementation order allocation failed"))?;
    if unchanged {
        for id in installed {
            check(cancel)?;
            order.push(id.occurrence().expect("installed impl"));
        }
        return Ok(Some(order));
    }
    let mut prior = HashMap::default();
    for (header, id) in headers(before, previous).zip(installed) {
        check(cancel)?;
        prior
            .entry(header)
            .and_modify(|matched| *matched = None)
            .or_insert_with(|| id.occurrence());
    }
    let mut fresh = installed.len();
    let mut moved = false;
    for header in headers(current, file.declarations()) {
        check(cancel)?;
        let occurrence = if let Some(matched) = prior.get_mut(&header) {
            matched
                .take()
                .ok_or_else(|| reject("ambiguous installed implementation"))?
        } else {
            let next =
                u32::try_from(fresh).map_err(|_| reject("implementation identity overflow"))?;
            fresh = fresh
                .checked_add(1)
                .ok_or_else(|| reject("implementation identity overflow"))?;
            next
        };
        moved |= order.len() != occurrence as usize;
        order.push(occurrence);
    }
    if fresh != order.len() {
        return Err(reject("removed or changed installed implementation"));
    }
    Ok(moved.then_some(order))
}

impl ProjectView {
    pub(in crate::program) fn align_implementations(
        &self,
        baseline: &CheckedProgram,
        cancel: &CancellationToken,
    ) -> Result<Self> {
        let mut orders = HashMap::default();
        for old in baseline.modules() {
            check(cancel)?;
            if old.declarations.implementation_ids().is_empty() {
                continue;
            }
            let Some(file) = self.module_by_identity(old.lowered.source.module_identity()) else {
                continue;
            };
            if let Some(order) =
                implementation_order(&old.lowered.module, &old.declarations, file, cancel)?
            {
                orders.insert(file.source().id(), order);
            }
        }
        self.with_implementation_orders(&orders, cancel)
            .map_err(preparation_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{db::SemanticDb, tests::insert_import_test_source};
    use kagari_hir::hir::ids::ImplId;
    use kagari_source::source_database::{SourceDatabase, SourceLayer};

    #[test]
    fn derived_only_baseline_keeps_binders_and_occurrences_across_insertions() {
        let cancel = CancellationToken::default();
        let mut sources = SourceDatabase::default();
        let mut db = SemanticDb::default();
        let original = "#[derive(Hash, Debug)] struct B<T> {}";
        let id = insert_import_test_source(&mut sources, "app", original);
        let old = db.snapshot(sources.snapshot(), &cancel).unwrap();
        let before = old.module(id).unwrap();
        let old_impls = before.declarations().implementation_ids();
        assert_eq!(old_impls.len(), 2);

        let edited = format!(
            "#[derive(Hash)] struct A {{}} trait Mark {{}} impl Mark for A {{}} {}",
            original.replace("Hash, Debug", "Debug, Hash")
        );
        sources
            .set("mem://app", edited.clone(), SourceLayer::Overlay)
            .unwrap();
        let next = db.snapshot(sources.snapshot(), &cancel).unwrap();
        let fresh = next.module(id).unwrap();
        let order = implementation_order(
            &before.lowered().module,
            before.declarations(),
            fresh,
            &cancel,
        )
        .unwrap()
        .unwrap();
        // Written Mark, A::Hash, B::Debug, B::Hash.
        assert_eq!(order, [2, 3, 0, 1]);
        let orders = [(id, order)].into_iter().collect();
        let aligned = next.with_implementation_orders(&orders, &cancel).unwrap();
        let file = aligned.module(id).unwrap();
        let declarations = file.declarations();
        let written = declarations.impl_identity(ImplId::new(0)).unwrap();
        assert_eq!(written.occurrence(), Some(2));
        for id in declarations.implementation_ids() {
            assert!(declarations.owns_definition(id));
        }
        assert_eq!(declarations.impl_target(written), Some(ImplId::new(0)));
        assert!(declarations.derived_impl(written).is_none());
        assert!(declarations.impl_identity(ImplId::new(1)).is_none());
        for (owner, protocol) in old_impls.iter().zip([Protocol::Debug, Protocol::Hash]) {
            assert!(declarations.impl_target(owner).is_none());
            let request = declarations.derived_impl(owner).unwrap();
            assert_eq!(request.protocol, protocol);
            let site = file.implementation_location(owner).unwrap().range;
            assert_eq!(&edited[site.start..site.end], protocol.name());
            let params = declarations.parameters_of(owner);
            assert_eq!(params.len(), 1);
            assert_eq!(params[0].identity.owner.authored(), Some(owner));
            assert_eq!(params[0].name, "T");
        }
        assert_eq!(
            implementation_order(&file.lowered().module, declarations, fresh, &cancel).unwrap(),
            Some(vec![2, 3, 0, 1])
        );
    }
}
