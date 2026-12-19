//! Live reflection and slot lookup borrow the same verified catalog as
//! patch admission. Execution-only installations retain just the lookup facts.
pub(super) mod descriptions;

use super::{LinkError, poll};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    patch::{Directory, exports::Exports},
    program::contract::View,
    verify::{VerifiedCompactProgram, VerifyError},
};
use kagari_exec::{exec_types::ConcreteFunctionIdentity, ids::FunctionRef};
use kagari_types::{ty::NominalTy, visibility::Visibility};
use std::collections::HashMap;

#[derive(Debug)]
pub(super) enum Catalog {
    Installed(Box<Directory>),
    Fixed {
        exports: Box<Exports>,
        slots: HashMap<ConcreteFunctionIdentity, FunctionRef>,
        views: HashMap<NominalTy, View>,
    },
}

impl Catalog {
    pub(super) fn fixed(
        product: &VerifiedCompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut views = HashMap::new();
        for module in &product.program().modules {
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
            exports: Box::new(Exports::new(product, cancel).map_err(|err| match err {
                VerifyError::Cancelled => LinkError::Cancelled,
                _ => LinkError::Allocation("reachable namespaces"),
            })?),
            slots: HashMap::new(),
            views,
        })
    }

    pub(super) fn exports(&self) -> &Exports {
        match self {
            Self::Installed(directory) => directory.exports(),
            Self::Fixed { exports, .. } => exports,
        }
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
