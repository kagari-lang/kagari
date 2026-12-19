//! Installation history compares exact keys resolved by the Compact linker.
//! It owns no code leases, source declarations or open type predicates.
mod exports;

use self::exports::Exports;
use super::{LinkError, aggregate::AggregateContracts, poll};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    program::{
        CompactProgram,
        contract::{BodyRole, Key, ServiceRole, Shape, View},
    },
    verify::VerifiedCompactProgram,
};
use kagari_exec::{exec_types::ConcreteFunctionIdentity, updates::UpdateError};
use kagari_types::{
    ty::{NominalTy, Ty, TyKind},
    visibility::Visibility,
};
use std::collections::HashMap;

#[derive(Debug)]
pub(super) struct ReloadFacts {
    published: HashMap<ConcreteFunctionIdentity, Visibility>,
    declarations: HashMap<Ty, (Visibility, Declaration)>,
    views: HashMap<NominalTy, View>,
    pub(super) exports: Exports,
}

#[derive(Debug, PartialEq, Eq)]
enum Declaration {
    Structure,
    Enumeration(Vec<bool>),
    Service(Key, ServiceRole),
}

impl ReloadFacts {
    pub(super) fn capture(
        program: &CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut published = HashMap::new();
        let mut declarations = HashMap::new();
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
                let declaration = match &layout.shape {
                    Shape::Structure(_) => Declaration::Structure,
                    Shape::Enumeration { units, .. } => Declaration::Enumeration(units.clone()),
                    Shape::Service { binding, role, .. } => {
                        Declaration::Service(binding.clone(), *role)
                    }
                };
                declarations.insert(layout.ty(), (layout.access, declaration));
            }
            for view in &module.interfaces {
                poll(cancel)?;
                views.insert(view.interface.clone(), view.clone());
            }
        }
        Ok(Self {
            published,
            declarations,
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

    pub(super) fn check(
        &self,
        old: &Self,
        members: &AggregateContracts,
        candidate: &VerifiedCompactProgram,
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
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
        for (ty, declaration) in &old.declarations {
            poll(cancel)?;
            let nominal = match ty.kind() {
                TyKind::Struct(n) | TyKind::Enum(n) | TyKind::Host(n) | TyKind::NativeObject(n) => {
                    n
                }
                _ => unreachable!("verified layout owner"),
            };
            let preserved = self.declarations.get(ty) == Some(declaration)
                && candidate
                    .layout_definition(ty)
                    .is_some_and(|layout| match &layout.shape {
                        Shape::Structure(next) => {
                            members.struct_fields(nominal) == Some(next.fields.as_slice())
                        }
                        Shape::Enumeration { layout, .. } => {
                            members.variants(ty).ok() == Some(layout.variants.as_slice())
                        }
                        Shape::Service { .. } => true,
                    });
            if !preserved {
                return Err(LinkError::IncompatibleAggregateLayout(
                    nominal.declaration.clone(),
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
