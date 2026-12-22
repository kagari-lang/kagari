//! Deliver new concrete requests once to their owning module.

use crate::source::{
    admission::CheckedCompilation,
    lower::{LoweringRequests, MirLoweringError, recursion::ForeignCallOrigin},
};
use indexmap::IndexSet;
use kagari_base::identity::{ModuleIdentity, references::DefinitionReferenceError};
use kagari_exec::exec_types::{ConcreteFunctionIdentity, InterfaceTableApplication};
use kagari_types::ty::{Ty, TyKind};
use std::{
    collections::{BTreeSet, HashMap},
    mem,
};

pub(super) struct RequestQueue<'a> {
    compilation: &'a CheckedCompilation<'a>,
    modules: HashMap<usize, ModuleRequests>,
    pending: BTreeSet<usize>,
}

#[derive(Default)]
struct ModuleRequests {
    functions: IndexSet<ConcreteFunctionIdentity>,
    function_origins: HashMap<usize, ForeignCallOrigin>,
    constructions: IndexSet<InterfaceTableApplication>,
    layouts: IndexSet<Ty>,
    boxes: IndexSet<InterfaceTableApplication>,
    delivered: RequestCursor,
}

#[derive(Default)]
struct RequestCursor {
    functions: usize,
    constructions: usize,
    layouts: usize,
    boxes: usize,
}

impl RequestCursor {
    fn at(requests: &ModuleRequests) -> Self {
        Self {
            functions: requests.functions.len(),
            constructions: requests.constructions.len(),
            layouts: requests.layouts.len(),
            boxes: requests.boxes.len(),
        }
    }
}

impl<'a> RequestQueue<'a> {
    pub fn new(compilation: &'a CheckedCompilation<'a>) -> Self {
        Self {
            compilation,
            modules: HashMap::new(),
            pending: BTreeSet::new(),
        }
    }

    fn index(&self, owner: &ModuleIdentity) -> Result<usize, MirLoweringError> {
        self.compilation
            .module_index(owner)
            .ok_or(MirLoweringError::MissingBinding("requested output module"))
    }

    pub fn take_batch(&mut self) -> BTreeSet<usize> {
        mem::take(&mut self.pending)
    }

    /// Deliver only newly appended requests; retain the inventory for deduplication.
    pub fn take_pending(
        &mut self,
        owner: &ModuleIdentity,
    ) -> Result<LoweringRequests, MirLoweringError> {
        let index = self.index(owner)?;
        self.pending.remove(&index);
        let Some(module) = self.modules.get_mut(&index) else {
            return Ok(LoweringRequests::default());
        };
        let cursor = &module.delivered;
        let delta = LoweringRequests {
            functions: module.functions.as_slice()[cursor.functions..]
                .iter()
                .cloned()
                .collect(),
            constructions: module.constructions.as_slice()[cursor.constructions..]
                .iter()
                .cloned()
                .collect(),
            layouts: module.layouts.as_slice()[cursor.layouts..]
                .iter()
                .cloned()
                .collect(),
            boxes: module.boxes.as_slice()[cursor.boxes..]
                .iter()
                .cloned()
                .collect(),
            function_origins: mem::take(&mut module.function_origins),
        };
        module.delivered = RequestCursor::at(module);
        Ok(delta)
    }

    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn function(
        &mut self,
        instance: ConcreteFunctionIdentity,
    ) -> Result<bool, MirLoweringError> {
        self.function_from(instance, None)
    }

    pub fn function_from(
        &mut self,
        instance: ConcreteFunctionIdentity,
        origin: Option<ForeignCallOrigin>,
    ) -> Result<bool, MirLoweringError> {
        let owner = self.index(instance.module())?;
        let module = self.modules.entry(owner).or_default();
        let (index, inserted) = module.functions.insert_full(instance);
        if inserted {
            self.pending.insert(owner);
        }
        if inserted && let Some(origin) = origin {
            module
                .function_origins
                .try_reserve(1)
                .map_err(|_| DefinitionReferenceError::LimitExceeded)?;
            module
                .function_origins
                .insert(index - module.delivered.functions, origin);
        }
        Ok(inserted)
    }

    pub fn construction(
        &mut self,
        instance: InterfaceTableApplication,
    ) -> Result<bool, MirLoweringError> {
        let owner = self.index(instance.key.module())?;
        let inserted = self
            .modules
            .entry(owner)
            .or_default()
            .constructions
            .insert(instance);
        if inserted {
            self.pending.insert(owner);
        }
        Ok(inserted)
    }

    pub fn boxing(
        &mut self,
        instance: InterfaceTableApplication,
    ) -> Result<bool, MirLoweringError> {
        let owner = self.index(instance.key.module())?;
        let inserted = self
            .modules
            .entry(owner)
            .or_default()
            .boxes
            .insert(instance);
        if inserted {
            self.pending.insert(owner);
        }
        Ok(inserted)
    }

    pub fn layout(&mut self, ty: Ty) -> Result<bool, MirLoweringError> {
        let (TyKind::Struct(nominal) | TyKind::ValueStruct(nominal) | TyKind::Enum(nominal)) =
            ty.kind()
        else {
            return Err(MirLoweringError::MissingBinding(
                "requested aggregate layout",
            ));
        };
        let owner = self.index(nominal.declaration.module())?;
        let inserted = self.modules.entry(owner).or_default().layouts.insert(ty);
        if inserted {
            self.pending.insert(owner);
        }
        Ok(inserted)
    }
}

#[cfg(test)]
mod tests;
