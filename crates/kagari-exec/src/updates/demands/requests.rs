//! The admission walker either reports a missing product or batches it for the planner.
use crate::exec_types::identity::wire_error;
use crate::{
    call_contracts::interface::InterfaceCallContract,
    exec_types::{ConcreteFunctionIdentity, InterfaceTableApplication},
    updates::{
        BodyApplication, CallRequirement, DemandRequests, InterfaceRequest,
        limits::{Budget, UpdateError, check_application_arguments},
        wire::{account_construction_request, call_key},
    },
};
use kagari_base::identity::{
    references::{DefinitionReferenceError, DefinitionReferences},
    wire::{DefinitionEncoding, PortableDefinitionTable},
};
use kagari_types::ty::Ty;
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Request {
    Function(ConcreteFunctionIdentity),
    Native(ConcreteFunctionIdentity),
    Shared(BodyApplication),
    Interface(InterfaceRequest),
    Construction(InterfaceTableApplication),
    Layout(Ty),
}

impl Request {
    fn account(&self, budget: &mut Budget<'_>) -> Result<(), UpdateError> {
        // Accounting uses bounded semantic codecs without authenticating the request.
        let call = match self {
            Self::Construction(application) => {
                let encoding = request_encoding(application, budget)?;
                return account_construction_request(application, &encoding, budget);
            }
            Self::Function(id) | Self::Native(id) => CallRequirement::Direct(id.clone()),
            Self::Shared(application) => CallRequirement::RetainedBody(application.clone()),
            Self::Layout(ty) => CallRequirement::Layout(ty.clone()),
            Self::Interface(call) => CallRequirement::Interface(Box::new(InterfaceCallContract {
                interface: call.interface.clone(),
                receiver: call.receiver.clone(),
                method_slot: call.method_slot,
                arguments: call.arguments.clone(),
                operations: vec![],
                constructions: vec![],
                normalizations: vec![],
            })),
        };
        let encoding = request_encoding(&call, budget)?;
        call_key(&call, &encoding, budget)?;
        Ok(())
    }
}

fn request_encoding(
    value: &impl DefinitionReferences,
    budget: &mut Budget<'_>,
) -> Result<DefinitionEncoding, UpdateError> {
    let mut references = HashSet::new();
    let cancel = budget.cancel;
    value.visit_definition_ids(
        &mut |id| {
            budget.visit().map_err(|error| match error {
                UpdateError::Cancelled => DefinitionReferenceError::Cancelled,
                _ => DefinitionReferenceError::LimitExceeded,
            })?;
            references.insert(id.clone());
            Ok(())
        },
        cancel,
    )?;
    Ok(PortableDefinitionTable::encode(&references).map_err(wire_error)?)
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

    pub(super) fn missing(
        &mut self,
        request: Request,
        budget: &mut Budget<'_>,
    ) -> Result<(), UpdateError> {
        budget.visit()?;
        if !self.collect {
            return Err(match request {
                Request::Function(id) => UpdateError::MissingTarget(id),
                Request::Native(id) => UpdateError::MissingNative(id),
                Request::Shared(application) => UpdateError::MissingBody(application.body),
                _ => UpdateError::MissingCoverage,
            });
        }
        // The walker bounds executable keys before lookup. Shared requests also
        // carry a separate application argument vector used by this hash.
        if let Request::Shared(application) = &request {
            check_application_arguments(&application.arguments)?;
        }
        if self.seen.contains(&request) {
            return Ok(());
        }

        request.account(budget)?;
        match &request {
            Request::Function(id) | Request::Native(id) => {
                budget.application(&BodyApplication {
                    body: id.clone(),
                    arguments: vec![],
                })?
            }
            Request::Shared(application) => budget.application(application)?,
            _ => {}
        }
        self.seen.insert(request.clone());
        match request {
            // The existing function planner also materializes checked native imports.
            // Keep Native distinct here only to preserve strict admission's error.
            Request::Function(value) | Request::Native(value) => self.result.functions.push(value),
            Request::Shared(value) => self.result.shared.push(value),
            Request::Interface(value) => self.result.interfaces.push(value),
            Request::Construction(value) => self.result.constructions.push(value),
            Request::Layout(value) => self.result.layouts.push(value),
        }
        Ok(())
    }

    pub(super) fn finish(self) -> DemandRequests {
        self.result
    }
}
