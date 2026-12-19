//! Deliver new concrete requests once to their owning module.

use crate::source::{
    admission::CheckedCompilation,
    lower::{LoweringRequests, MirLoweringError, recursion::ForeignCallOrigin},
};
use indexmap::IndexSet;
use kagari_base::identity::{ModuleIdentity, references::DefinitionReferenceError};
use kagari_exec::exec_types::{ConcreteFunctionIdentity, InterfaceTableApplication};
use kagari_types::ty::{Ty, TyKind};
use std::{collections::HashMap, mem};

pub(super) struct RequestQueue {
    modules: HashMap<ModuleIdentity, ModuleRequests>,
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

    fn has_pending(&self, requests: &ModuleRequests) -> bool {
        self.functions < requests.functions.len()
            || self.constructions < requests.constructions.len()
            || self.layouts < requests.layouts.len()
            || self.boxes < requests.boxes.len()
    }
}

impl RequestQueue {
    pub fn new(compilation: &CheckedCompilation<'_>) -> Self {
        Self {
            modules: compilation
                .modules()
                .iter()
                .map(|module| {
                    (
                        module.source().module_identity().clone(),
                        ModuleRequests::default(),
                    )
                })
                .collect(),
        }
    }

    /// Deliver only newly appended requests; retain the inventory for deduplication.
    pub fn take_pending(
        &mut self,
        owner: &ModuleIdentity,
    ) -> Result<LoweringRequests, MirLoweringError> {
        let module = self.module_mut(owner)?;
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
        self.modules
            .values()
            .any(|module| module.delivered.has_pending(module))
    }

    fn module_mut(
        &mut self,
        owner: &ModuleIdentity,
    ) -> Result<&mut ModuleRequests, MirLoweringError> {
        self.modules
            .get_mut(owner)
            .ok_or(MirLoweringError::MissingBinding("requested output module"))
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
        let module = self.module_mut(instance.module())?;
        let (index, inserted) = module.functions.insert_full(instance);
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
        Ok(self
            .module_mut(instance.key.module())?
            .constructions
            .insert(instance))
    }

    pub fn boxing(
        &mut self,
        instance: InterfaceTableApplication,
    ) -> Result<bool, MirLoweringError> {
        Ok(self
            .module_mut(instance.key.module())?
            .boxes
            .insert(instance))
    }

    pub fn layout(&mut self, ty: Ty) -> Result<bool, MirLoweringError> {
        let (TyKind::Struct(nominal) | TyKind::Enum(nominal)) = ty.kind() else {
            return Err(MirLoweringError::MissingBinding(
                "requested aggregate layout",
            ));
        };
        Ok(self
            .module_mut(nominal.declaration.module())?
            .layouts
            .insert(ty))
    }
}

#[cfg(test)]
mod tests;
