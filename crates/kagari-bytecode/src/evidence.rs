//! Concrete requirements of an admitted product. There are no source
//! declarations or instructions from a previous compilation in this model.
pub mod code;

#[cfg(test)]
mod tests;

use crate::program::{
    CompactProgram, CompactTarget, CompactVTable,
    contract::{BodyRole, Row, Static, Table},
    sections::Demand,
};
use crate::verify::VerifiedCompactProgram;
use kagari_base::identity::{ModuleIdentity, definition::DefinitionId};
use kagari_exec::{
    exec_types::ConcreteFunctionIdentity,
    updates::limits::{Budget, MAX_APPLICATIONS, UpdateError},
};
use kagari_types::ty::{NominalTy, Ty};
use std::collections::HashSet;

/// The keys a compiler can attempt to materialize in a successor. A runtime
/// still checks the whole candidate against its own installation contracts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Demands {
    pub bodies: Vec<ConcreteFunctionIdentity>,
    pub layouts: Vec<Ty>,
    pub dispatch: Vec<(ModuleIdentity, Dispatch)>,
    pub imports: Vec<Import>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Cell {
    pub declaration: DefinitionId,
    pub arguments: Vec<Ty>,
}

impl From<&Static> for Cell {
    fn from(value: &Static) -> Self {
        Self {
            declaration: value.contract.declaration.clone(),
            arguments: value.arguments.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Dispatch {
    pub receiver: Ty,
    pub view: NominalTy,
}

impl From<&Table> for Dispatch {
    fn from(value: &Table) -> Self {
        Self {
            receiver: value.receiver.clone(),
            view: value.view.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Import {
    pub importer: ModuleIdentity,
    pub instance: ConcreteFunctionIdentity,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Target {
    Script(ConcreteFunctionIdentity),
    Native(Import),
}

impl Demands {
    /// Project concrete keys for a compiler or installation from one admitted graph.
    /// The absence of section 03 leaves the graph executable but not reloadable.
    pub fn capture(
        product: &VerifiedCompactProgram,
        budget: &mut Budget<'_>,
    ) -> Result<Option<Self>, UpdateError> {
        let program = product.program();
        let Some(section) = &program.reload else {
            return Ok(None);
        };
        let mut next = Demands::default();
        let mut types = HashSet::new();
        let mut native = HashSet::new();
        for body in &program.functions {
            budget.visit()?;
            if body.role == BodyRole::Ordinary {
                if next.bodies.len() == MAX_APPLICATIONS {
                    return Err(UpdateError::LimitExceeded);
                }
                budget.records(1 + body.identity.arguments.len())?;
                next.bodies.push(body.identity.clone());
            }
        }
        for module in &program.modules {
            for layout in &module.layouts {
                budget.visit()?;
                let ty = layout.ty();
                types.insert(ty.clone());
                next.layouts.push(ty);
            }
            for view in &module.interfaces {
                budget.visit()?;
                let ty = Ty::interface(view.interface.clone());
                types.insert(ty.clone());
                next.layouts.push(ty);
            }
            for table in module.vtables.iter().filter_map(|r| r.definition()) {
                budget.visit()?;
                budget.records(table.targets.len() + table.parents.len() + 1)?;
                let key = Dispatch::from(table);
                next.dispatch.push((module.identity.clone(), key));
            }
            for item in &module.native_imports {
                budget.visit()?;
                budget.records(item.callbacks.len() + 1)?;
                let key = Import {
                    importer: module.identity.clone(),
                    instance: item.instance.clone(),
                };
                if native.insert(key.clone()) {
                    next.imports.push(key);
                }
            }
        }
        // All indexed obligations resolve into the directories above. A layout
        // demand may additionally name a structural type without a definition row.
        for d in &section.demands {
            budget.visit()?;
            if let Demand::Layout(ty) = d
                && types.insert(ty.clone())
            {
                next.layouts.push(ty.clone());
            }
        }
        budget.records(next.layouts.len())?;

        Ok(Some(next))
    }
}

impl CompactProgram {
    /// Resolve an operand row without traversing unbounded alias chains.
    pub fn dispatch(&self, row: Row) -> Option<(&ModuleIdentity, &Table)> {
        let resolve = |row: Row| {
            let module = self.modules.get(row.owner.index())?;
            Some((&module.identity, module.vtables.get(row.index as usize)?))
        };
        match resolve(row)? {
            (owner, CompactVTable::Definition(table)) => Some((owner, table)),
            (_, CompactVTable::Alias(reference)) => {
                let (owner, item) = resolve(*reference)?;
                Some((owner, item.definition()?))
            }
        }
    }

    pub fn import(&self, row: Row) -> Option<Import> {
        let module = self.modules.get(row.owner.index())?;
        let native = module.native_imports.get(row.index as usize)?;
        Some(Import {
            importer: module.identity.clone(),
            instance: native.instance.clone(),
        })
    }

    pub fn target(&self, target: CompactTarget) -> Option<Target> {
        Some(match target {
            CompactTarget::Function(id) => {
                Target::Script(self.functions.get(id.index())?.identity.clone())
            }
            CompactTarget::Native(row) => Target::Native(self.import(row)?),
        })
    }
}
