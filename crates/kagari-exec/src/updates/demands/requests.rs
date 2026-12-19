//! The admission walker either reports a missing product or batches it for the planner.
use crate::{
    exec_types::{ConcreteFunctionIdentity, InterfaceTableApplication},
    updates::{
        CallRequirement, DemandRequests, NativeWitness,
        accounting::{account_call, account_construction_request},
        limits::{Budget, UpdateError},
    },
};
use kagari_types::ty::Ty;
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Request {
    Function(ConcreteFunctionIdentity),
    NativeApplication(ConcreteFunctionIdentity),
    NativeWitness(Box<NativeWitness>),
    Construction(InterfaceTableApplication),
    Layout(Ty),
}

impl Request {
    fn account(&self, budget: &mut Budget<'_>) -> Result<(), UpdateError> {
        let call = match self {
            Self::Construction(application) => {
                return account_construction_request(application, budget);
            }
            Self::Function(id) | Self::NativeApplication(id) => CallRequirement::Direct(id.clone()),
            Self::NativeWitness(witness) => CallRequirement::Native(witness.clone()),
            Self::Layout(ty) => CallRequirement::Layout(ty.clone()),
        };
        account_call(&call, budget)
    }
}

pub(super) struct Requests {
    collect: bool,
    seen: HashSet<Request>,
    result: DemandRequests,
}

impl Requests {
    pub(super) fn new(collect: bool) -> Self {
        Self {
            collect,
            seen: HashSet::new(),
            result: DemandRequests::default(),
        }
    }

    pub(super) fn is_collecting(&self) -> bool {
        self.collect
    }

    pub(super) fn missing(
        &mut self,
        request: Request,
        budget: &mut Budget<'_>,
    ) -> Result<(), UpdateError> {
        budget.visit()?;
        if !self.collect {
            return Err(match request {
                Request::Function(id) => UpdateError::MissingTarget(id),
                Request::NativeApplication(id) => UpdateError::MissingNative(id),
                Request::NativeWitness(witness) => {
                    UpdateError::MissingNative(witness.import.instance)
                }
                _ => UpdateError::MissingCoverage,
            });
        }
        if self.seen.contains(&request) {
            return Ok(());
        }
        request.account(budget)?;
        match &request {
            Request::Function(id) | Request::NativeApplication(id) => budget.application(id)?,
            Request::NativeWitness(witness) => budget.application(&witness.import.instance)?,
            _ => {}
        }
        self.seen.insert(request.clone());
        match request {
            Request::Function(value) | Request::NativeApplication(value) => {
                self.result.functions.push(value)
            }
            Request::NativeWitness(witness) => self.result.native_witnesses.push(*witness),
            Request::Construction(value) => self.result.constructions.push(value),
            Request::Layout(value) => self.result.layouts.push(value),
        }
        Ok(())
    }

    pub(super) fn finish(self) -> DemandRequests {
        self.result
    }
}
