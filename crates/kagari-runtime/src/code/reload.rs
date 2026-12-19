//! Installation history compares exact keys resolved by the Compact linker.
//! It owns no code leases, source declarations or open type predicates.
mod exports;

use self::exports::Exports;
use super::{LinkError, aggregate::AggregateContracts, poll};
#[cfg(any(test, feature = "patch-tests"))]
use super::{StagedProgram, WireSlots};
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
use rpds::HashTrieMapSync;
use std::{collections::HashMap, sync::Arc};

#[derive(Debug, Clone)]
pub(super) struct ReloadFacts {
    complete: Arc<CompleteContracts>,
    views: HashTrieMapSync<NominalTy, View>,
    pub(super) exports: Exports,
}

/// Only the complete successor route compares these rows. Patch admission
/// already checks the installed contracts in the Compact directory.
#[derive(Debug)]
struct CompleteContracts {
    published: HashMap<ConcreteFunctionIdentity, Visibility>,
    declarations: HashMap<Ty, (Visibility, Declaration)>,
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
        let mut views = HashTrieMapSync::default();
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
                views.insert_mut(view.interface.clone(), view.clone());
            }
        }
        Ok(Self {
            complete: Arc::new(CompleteContracts {
                published,
                declarations,
            }),
            views,
            exports: Exports::capture(program, cancel)?,
        })
    }

    #[cfg(any(test, feature = "patch-tests"))]
    pub(super) fn patch(
        &self,
        program: &CompactProgram,
        base: &StagedProgram,
        slots: &WireSlots,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut next = self.clone();
        for module in &program.modules {
            poll(cancel)?;
            for view in &module.interfaces {
                poll(cancel)?;
                // Referenced installed views are included for verification.
                if !next.views.contains_key(&view.interface) {
                    next.views.insert_mut(view.interface.clone(), view.clone());
                }
            }
        }
        next.exports.extend(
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
        for (id, access) in &old.complete.published {
            poll(cancel)?;
            let Some(current) = self.complete.published.get(id) else {
                return Err(LinkError::RetainedDemand(UpdateError::MissingTarget(
                    id.clone(),
                )));
            };
            if current != access {
                return Err(LinkError::IncompatibleDeclaration(id.declaration.clone()));
            }
        }
        for (ty, declaration) in &old.complete.declarations {
            poll(cancel)?;
            let nominal = match ty.kind() {
                TyKind::Struct(n) | TyKind::Enum(n) | TyKind::Host(n) | TyKind::NativeObject(n) => {
                    n
                }
                _ => unreachable!("verified layout owner"),
            };
            let preserved = self.complete.declarations.get(ty) == Some(declaration)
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
