//! Stable identities for resolved Compact operands and provider matching.
pub mod code;

#[cfg(test)]
mod tests;

use crate::program::{
    CompactProgram, CompactTarget, CompactVTable,
    contract::{Row, Static, Table},
};
use kagari_base::identity::{ModuleIdentity, definition::DefinitionId};
use kagari_exec::exec_types::ConcreteFunctionIdentity;
use kagari_types::ty::{NominalTy, Ty};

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
