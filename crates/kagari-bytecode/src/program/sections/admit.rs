//! Reject a bad optional feature locally. These checks cannot admit an instruction.

use super::{CheckedSections, Demand, Item, Reload, Subject};
use crate::{
    catalog::{check, graph::Graph},
    program::{
        CompactProgram, ModuleRef,
        contract::{BodyRole, Row, Shape},
    },
    verify::VerifyError,
};
use kagari_base::cancellation::CancellationToken;
use kagari_types::ty::{Ty, TyKind, substitution::TypeTransformError};
use std::collections::HashSet;

impl CompactProgram {
    pub(crate) fn check_sections(
        &self,
        graph: &Graph<'_>,
        cancel: &CancellationToken,
    ) -> Result<CheckedSections, VerifyError> {
        let reload = match &self.reload {
            Some(section) => self.valid_reload(section, graph, cancel)?,
            None => false,
        };
        let reflection = match &self.reflection {
            Some(items) => self.valid_reflection(items, graph, cancel)?,
            None => false,
        };
        Ok(CheckedSections { reflection, reload })
    }

    fn valid_reflection(
        &self,
        items: &[Item],
        graph: &Graph<'_>,
        cancel: &CancellationToken,
    ) -> Result<bool, VerifyError> {
        let mut subjects = HashSet::new();
        let mut seen_types = HashSet::new();
        for item in items {
            check(cancel)?;
            let valid = match &item.subject {
                Subject::Type(ty) => valid_type(ty, graph, &mut seen_types, cancel)?,
                Subject::Function(id) => id.index() < self.functions.len(),
                Subject::Field(ty, i) => {
                    valid_shape(ty, cancel)?
                        && matches!(
                            graph.layout(ty).map(|layout| &layout.shape),
                            Some(Shape::Structure(item)) if (*i as usize) < item.fields.len()
                        )
                }
                Subject::Variant(ty, i) => {
                    valid_shape(ty, cancel)?
                        && matches!(
                            graph.layout(ty).map(|layout| &layout.shape),
                            Some(Shape::Enumeration { layout, .. }) if (*i as usize) < layout.variants.len()
                        )
                }
                Subject::Method(ty, i) => {
                    valid_shape(ty, cancel)?
                        && matches!(ty.kind(), TyKind::Trait(view)
                            if graph.view(view).is_some_and(|row| (*i as usize) < row.methods.len()))
                }
                Subject::Static(row) => self
                    .modules
                    .get(row.owner.index())
                    .is_some_and(|module| (row.index as usize) < module.statics.len()),
                Subject::Parameter(id, i) => self
                    .functions
                    .get(id.index())
                    .is_some_and(|body| (*i as usize) < body.signature.params.len()),
                Subject::Module(id) => id.index() < self.modules.len(),
            };
            if !valid || !subjects.insert(&item.subject) {
                return Ok(false);
            }
            let mut keys = HashSet::new();
            for (key, _) in &item.attributes {
                check(cancel)?;
                if !keys.insert(key) {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    fn valid_reload(
        &self,
        reload: &Reload,
        graph: &Graph<'_>,
        cancel: &CancellationToken,
    ) -> Result<bool, VerifyError> {
        let mut seen_types = HashSet::new();
        let mut defining = HashSet::new();
        for (owner, module) in self.modules.iter().enumerate() {
            for (index, cell) in module.statics.iter().enumerate() {
                check(cancel)?;
                let row = Row::new(ModuleRef::new(owner), index);
                if cell.contract.supplier == module.identity
                    && !graph.patch.is_some_and(|patch| patch.cells.contains(&row))
                {
                    defining.insert(row);
                }
            }
        }
        for recipe in &reload.recipes {
            check(cancel)?;
            if !defining.remove(&recipe.cell) || recipe.direct.is_empty() {
                return Ok(false);
            }
            for key in &recipe.bindings {
                check(cancel)?;
                if key.symbol.is_empty() || graph.owner(&key.owner).is_err() {
                    return Ok(false);
                }
                for ty in &key.arguments {
                    if !valid_type(ty, graph, &mut seen_types, cancel)? {
                        return Ok(false);
                    }
                }
            }
        }
        for demand in &reload.demands {
            check(cancel)?;
            let valid = match demand {
                Demand::Body(id) => self
                    .functions
                    .get(id.index())
                    .is_some_and(|b| b.role == BodyRole::Ordinary),
                Demand::Layout(ty) => valid_type(ty, graph, &mut seen_types, cancel)?,
                Demand::Dispatch(row) => self
                    .modules
                    .get(row.owner.index())
                    .is_some_and(|module| (row.index as usize) < module.vtables.len()),
                Demand::Import(row) => self
                    .modules
                    .get(row.owner.index())
                    .is_some_and(|module| (row.index as usize) < module.native_imports.len()),
                Demand::Static(row) => self
                    .modules
                    .get(row.owner.index())
                    .is_some_and(|module| (row.index as usize) < module.statics.len()),
            };
            if !valid {
                return Ok(false);
            }
        }
        Ok(defining.is_empty())
    }
}

fn valid_shape(ty: &Ty, cancel: &CancellationToken) -> Result<bool, VerifyError> {
    match ty.wire_node_count(Some(cancel)) {
        Ok(_) => Ok(true),
        Err(TypeTransformError::Cancelled) => Err(VerifyError::Cancelled),
        Err(_) => Ok(false),
    }
}

// F6: a structural type can hide a missing nominal definition. A section
// has its own visited set so that a failed feature cannot vouch for another.
fn valid_type(
    ty: &Ty,
    graph: &Graph<'_>,
    seen: &mut HashSet<Ty>,
    cancel: &CancellationToken,
) -> Result<bool, VerifyError> {
    if !valid_shape(ty, cancel)? {
        return Ok(false);
    }
    let mut pending = vec![ty.clone()];
    while let Some(item) = pending.pop() {
        check(cancel)?;
        if !seen.insert(item.clone()) {
            continue;
        }
        match item.kind() {
            // The executable catalog validates definition contents once.
            TyKind::Host(_) | TyKind::Enum(_) | TyKind::Struct(_) | TyKind::NativeObject(_) => {
                if graph.layout(&item).is_none() {
                    return Ok(false);
                }
            }
            TyKind::Trait(view) => {
                if graph.view(view).is_none() {
                    return Ok(false);
                }
            }
            _ if !item.is_concrete() => return Ok(false),
            _ => item.for_each_child(|ty| pending.push(ty.clone())),
        }
    }
    Ok(true)
}
