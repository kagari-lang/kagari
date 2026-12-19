//! Installation history compares exact keys resolved by the Compact linker.
//! It owns no code leases, source declarations or open type predicates.
mod exports;

use self::exports::Exports;
use super::{LinkError, poll};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::program::{
    CompactProgram,
    contract::{BodyRole, Layout, View},
};
use kagari_exec::{exec_types::ConcreteFunctionIdentity, updates::limits::UpdateError};
use kagari_types::{
    ty::{NominalTy, Ty},
    visibility::Visibility,
};
use std::collections::HashMap;

#[derive(Debug)]
pub(super) struct ReloadFacts {
    published: HashMap<ConcreteFunctionIdentity, Visibility>,
    layouts: HashMap<Ty, Layout>,
    views: HashMap<NominalTy, View>,
    pub(super) exports: Exports,
}

impl ReloadFacts {
    pub(super) fn capture(
        program: &CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut published = HashMap::new();
        let mut layouts = HashMap::new();
        let mut views = HashMap::new();
        for body in &program.functions {
            poll(cancel)?;
            if body.role == BodyRole::Ordinary {
                published.insert(body.identity.clone(), body.access);
            }
        }
        for module in &program.modules {
            for layout in &module.layouts {
                poll(cancel)?;
                layouts.insert(layout.ty(), layout.clone());
            }
            for view in &module.interfaces {
                poll(cancel)?;
                views.insert(view.interface.clone(), view.clone());
            }
        }
        Ok(Self {
            published,
            layouts,
            views,
            exports: Exports::capture(program, cancel)?,
        })
    }

    pub(super) fn view(&self, id: &NominalTy) -> Option<&View> {
        self.views.get(id)
    }

    pub(super) fn public_view(&self, id: &NominalTy) -> Option<&View> {
        self.views
            .get(id)
            .filter(|view| view.access == Visibility::Public)
    }

    pub(super) fn check(&self, old: &Self, cancel: &CancellationToken) -> Result<(), LinkError> {
        for (id, access) in &old.published {
            poll(cancel)?;
            let Some(current) = self.published.get(id) else {
                return Err(LinkError::RetainedDemand(UpdateError::MissingTarget(
                    id.clone(),
                )));
            };
            if current != access {
                return Err(LinkError::IncompatibleDeclaration(id.declaration.clone()));
            }
        }
        for (ty, layout) in &old.layouts {
            poll(cancel)?;
            if self.layouts.get(ty) != Some(layout) {
                return Err(LinkError::IncompatibleAggregateLayout(
                    layout.declaration().expect("verified layout owner").clone(),
                ));
            }
        }
        for (ty, view) in &old.views {
            poll(cancel)?;
            if self.views.get(ty) != Some(view) {
                return Err(LinkError::IncompatibleDeclaration(ty.declaration.clone()));
            }
        }
        self.exports.check(&old.exports, cancel)
    }
}
