//! Checked control flow and any remaining selected calls for one postfix `?`.
use crate::{
    semantic::body_slots::BodyNode,
    typeck::table::{ResolvedCall, TypeTable},
};
use kagari_base::identity::definition::DefinitionId;
use kagari_hir::hir::ids::ExprId;
use kagari_types::ty::Ty;
use std::slice;

/// A Core carrier branches on its own variants. Custom protocols branch on
/// `ControlFlow` returned by the first call and convert `Break` with the second.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Propagation<C = ResolvedCall> {
    ReturnInput,
    MakeNone,
    MakeErr { conversion: Option<Box<C>> },
    Protocol(Box<[C; 2]>),
}

/// `read()?` selects the tested enum's success and failure members, the
/// enclosing return type and the calls that actually execute at this site.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPropagation<C = ResolvedCall> {
    pub route: Propagation<C>,
    pub return_type: Ty,
    pub success_variant: DefinitionId,
    pub failure_variant: DefinitionId,
}

impl<C> ResolvedPropagation<C> {
    /// Selected calls in evaluation order; conversion runs only on failure.
    pub fn calls(&self) -> &[C] {
        match &self.route {
            Propagation::Protocol(calls) => calls.as_slice(),
            Propagation::MakeErr {
                conversion: Some(call),
            } => slice::from_ref(call),
            _ => &[],
        }
    }
}

impl TypeTable {
    pub(crate) fn insert_propagation(&mut self, id: ExprId, fact: ResolvedPropagation) {
        let store = |call| self.store_call(id, call);
        let route = match fact.route {
            Propagation::Protocol(calls) => Propagation::Protocol(Box::new(calls.map(store))),
            Propagation::MakeErr { conversion } => Propagation::MakeErr {
                conversion: conversion.map(|call| Box::new(store(*call))),
            },
            Propagation::ReturnInput => Propagation::ReturnInput,
            Propagation::MakeNone => Propagation::MakeNone,
        };
        let fact = ResolvedPropagation {
            route,
            return_type: fact.return_type,
            success_variant: fact.success_variant,
            failure_variant: fact.failure_variant,
        };
        self.bodies
            .get_mut(id)
            .propagations
            .insert(id.relative(), fact);
    }

    /// Projects the recorded propagation contract into the active lowering.
    pub fn propagation(&self, id: ExprId) -> Option<ResolvedPropagation> {
        let fact = self.bodies.get(id)?.propagations.get(&id.relative())?;
        let route = match &fact.route {
            Propagation::Protocol(calls) => Propagation::Protocol(Box::new(
                calls.each_ref().map(|call| self.project_call(id, call)),
            )),
            Propagation::MakeErr { conversion } => Propagation::MakeErr {
                conversion: conversion
                    .as_ref()
                    .map(|call| Box::new(self.project_call(id, call))),
            },
            Propagation::ReturnInput => Propagation::ReturnInput,
            Propagation::MakeNone => Propagation::MakeNone,
        };
        Some(ResolvedPropagation {
            route,
            return_type: fact.return_type.clone(),
            success_variant: fact.success_variant.clone(),
            failure_variant: fact.failure_variant.clone(),
        })
    }
}
