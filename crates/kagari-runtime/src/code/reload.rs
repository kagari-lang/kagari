//! Live reflection and slot lookup borrow the same verified catalog as
//! patch admission. Execution-only installations retain just the lookup facts.
pub(super) mod exports;

use self::exports::Exports;
use super::{LinkError, StagedProgram, WireSlots, poll};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    patch::Directory,
    program::{CompactProgram, contract::View},
};
use kagari_exec::{exec_types::ConcreteFunctionIdentity, ids::FunctionRef};
use kagari_types::{ty::NominalTy, visibility::Visibility};
use std::collections::HashMap;

#[derive(Debug)]
pub(super) enum Catalog {
    Installed(Box<Directory>),
    Fixed {
        slots: HashMap<ConcreteFunctionIdentity, FunctionRef>,
        views: HashMap<NominalTy, View>,
    },
}

impl Catalog {
    pub(super) fn fixed(
        program: &CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut views = HashMap::new();
        for module in &program.modules {
            poll(cancel)?;
            views
                .try_reserve(module.interfaces.len())
                .map_err(|_| LinkError::Allocation("interface views"))?;
            for view in &module.interfaces {
                poll(cancel)?;
                views.insert(view.interface.clone(), view.clone());
            }
        }
        Ok(Self::Fixed {
            slots: HashMap::new(),
            views,
        })
    }

    pub(super) fn slot(&self, identity: &ConcreteFunctionIdentity) -> Option<FunctionRef> {
        match self {
            Self::Installed(directory) => directory.slot(identity),
            Self::Fixed { slots, .. } => slots.get(identity).copied(),
        }
    }

    pub(super) fn view(&self, id: &NominalTy) -> Option<&View> {
        match self {
            Self::Installed(directory) => directory.view(id),
            Self::Fixed { views, .. } => views.get(id),
        }
    }

    pub(super) fn public_view(&self, id: &NominalTy) -> Option<&View> {
        self.view(id)
            .filter(|view| view.access == Visibility::Public)
    }
}

impl Exports {
    pub(super) fn patch(
        &self,
        program: &CompactProgram,
        base: &StagedProgram,
        slots: &WireSlots,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut next = self.clone();
        next.extend(
            program,
            &base.reload.root,
            |id| {
                let slot = slots[id.index()]?;
                let body = base.image.function(slot)?;
                Some((body.symbols.version.function.as_ref(), &body.signature))
            },
            cancel,
        )?;
        Ok(next)
    }
}
