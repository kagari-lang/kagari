//! Retained update products enter the same bounded queues as checked source calls.

use crate::source::lower::{
    BoxingProofs, LoweringRequests, MirLoweringError, instances::InstancePlanner,
};
use kagari_base::{identity::references::DefinitionReferenceError, span::Span};
use kagari_exec::{
    call_contracts::construction::evidence::{ConstructionRequirement, ConstructionSelection},
    exec_types::{
        ConcreteFunctionIdentity, GeneratedEntry, InterfaceTableApplication,
        bridges::{InterfaceTableKey, ProtocolHelper},
    },
};
use kagari_sema::{
    resolver::resolved::ResolvedName, typeck::table::ResolvedInterfaceImplementation,
};
use kagari_types::ty::TyKind;

impl InstancePlanner<'_> {
    pub(in crate::source::lower) fn request_publication(
        &mut self,
        requests: &LoweringRequests,
    ) -> Result<(), MirLoweringError> {
        let span = Span::default();
        // Re-select with the candidate's type environment. A disappeared
        // MakeInterface must not drop its row or resurrect the old selector.
        let mut dispatches = Vec::with_capacity(requests.dispatch.len());
        for dispatch in &requests.dispatch {
            self.check()?;
            dispatches.push(ConstructionRequirement {
                receiver: dispatch.receiver.clone(),
                interface: dispatch.view.clone(),
            });
        }
        for witness in self.bind_constructions(dispatches, span)? {
            let ConstructionSelection::Declared { implementation, .. } = &witness.selection else {
                return Err(MirLoweringError::MissingBinding("published interface row"));
            };
            self.boxing_proofs.push(BoxingProofs {
                retained: true,
                application: implementation.clone(),
                witnesses: vec![witness],
            });
        }
        for key in &requests.imports {
            self.check()?;
            self.prepare_native_slot(&key.declaration, &key.arguments, span)?;
        }
        Ok(())
    }

    pub(in crate::source::lower) fn request_products(
        &mut self,
        requests: &LoweringRequests,
    ) -> Result<(), MirLoweringError> {
        for (index, request) in requests.products.functions.iter().enumerate() {
            self.check()?;
            let Some(origin) = requests.function_origins.get(&index) else {
                self.request_function(request, Span::default())?;
                continue;
            };
            let start = self.instances.len();
            self.ancestry = origin.ancestry.clone();
            self.span_origin = Some(origin.module.clone());
            self.request_function(request, origin.span)?;
            let admitted = start..self.instances.len();
            self.pending_ancestry
                .try_reserve(admitted.len())
                .map_err(|_| DefinitionReferenceError::LimitExceeded)?;
            for index in admitted {
                self.pending_ancestry.insert(index, self.ancestry.clone());
            }
            self.ancestry = Default::default();
            self.span_origin = None;
        }
        let span = Span::default();
        for ty in &requests.products.layouts {
            self.check()?;
            // A published type can outlive its last constructor. There is
            // no new caller whose type check would discharge these bounds.
            let (parameters, bounds, arguments) = match ty.kind() {
                TyKind::Struct(view) => self
                    .catalog
                    .structure(&view.declaration)
                    .map(|record| (&record.generic_params, &record.bounds, &view.arguments)),
                TyKind::Enum(view) => self
                    .catalog
                    .enumeration(&view.declaration)
                    .map(|record| (&record.generic_params, &record.bounds, &view.arguments)),
                _ => None,
            }
            .ok_or(MirLoweringError::MissingBinding(
                "retained layout declaration",
            ))?;
            self.options
                .check_application(self.catalog, parameters, bounds, arguments)?;
            self.layout_roots.push((ty.clone(), None));
        }
        for witness in &requests.products.native_witnesses {
            self.prepare_native_witness(witness, span)?;
        }
        for request in &requests.products.constructions {
            self.request_construction(request, span)?;
        }

        Ok(())
    }

    fn request_function(
        &mut self,
        request: &ConcreteFunctionIdentity,
        span: Span,
    ) -> Result<(), MirLoweringError> {
        if self.request_protocol_helper(request, span)?
            || self.request_bridge_wrapper(request, span)?
        {
            return Ok(());
        }
        if !self.owns(&request.declaration) {
            return Err(MirLoweringError::MissingBinding("requested instance owner"));
        }
        if let Some(ResolvedName::Function(function)) = self
            .module
            .environment()
            .declarations()
            .definition_target(&request.declaration)
        {
            let typed = self
                .module
                .environment()
                .signatures()
                .function(function)
                .ok_or(MirLoweringError::MissingTypedFunction(function))?;
            self.options.check_application(
                self.catalog,
                &typed.generic_params,
                &typed.bounds,
                &request.arguments,
            )?;
        }
        if !self.prepare_native_target(&request.declaration, &request.arguments, span)? {
            self.enqueue_interface_method(&request.declaration, &request.arguments, span)?;
        }
        Ok(())
    }

    fn request_protocol_helper(
        &mut self,
        request: &ConcreteFunctionIdentity,
        span: Span,
    ) -> Result<bool, MirLoweringError> {
        let Some(GeneratedEntry::ProtocolHelper(helper)) = request.generated.as_deref() else {
            return Ok(false);
        };
        let invalid = || MirLoweringError::MissingBinding("retained protocol helper placement");
        let module = self.owner_identity();
        if !request.valid_placement(module) {
            return Err(invalid());
        }
        let ProtocolHelper::Closed {
            protocol,
            receiver,
            interface,
        } = helper;
        let id = self.enqueue_protocol_body(None, *protocol, receiver, span, interface.as_ref())?;
        if self.instances[id.index()].lower(self.catalog, self.options, span)? != *request {
            return Err(invalid());
        }
        Ok(true)
    }

    fn request_bridge_wrapper(
        &mut self,
        request: &ConcreteFunctionIdentity,
        span: Span,
    ) -> Result<bool, MirLoweringError> {
        let Some(GeneratedEntry::BridgeWrapper(wrapper)) = request.generated.as_deref() else {
            return Ok(false);
        };
        let InterfaceTableKey::Intrinsic(_) = &wrapper.table else {
            return Ok(false);
        };
        if !request.valid_placement(self.owner_identity())
            || self.catalog.trait_method(&wrapper.member).is_none()
        {
            return Err(MirLoweringError::MissingBinding("retained bridge wrapper"));
        }
        self.request_construction(
            &InterfaceTableApplication {
                key: wrapper.table.clone(),
                arguments: vec![],
            },
            span,
        )?;
        Ok(true)
    }

    fn request_construction(
        &mut self,
        request: &InterfaceTableApplication,
        span: Span,
    ) -> Result<(), MirLoweringError> {
        self.check()?;
        let invalid = || MirLoweringError::MissingBinding("requested interface table");
        if request.key.module() != self.owner_identity() || !request.key.valid() {
            return Err(invalid());
        }
        let declaration = match &request.key {
            InterfaceTableKey::Authored(id) => id,
            InterfaceTableKey::Intrinsic(key) if request.arguments.is_empty() => {
                if !matches!(
                    self.select_construction(&key.receiver, &key.interface)?,
                    Some(ResolvedInterfaceImplementation::Intrinsic)
                ) {
                    return Err(invalid());
                }
                self.require_parent_interfaces(
                    &key.receiver,
                    &key.interface,
                    &Default::default(),
                    span,
                )?;
                let selected =
                    self.intrinsic_interface_bridge(&key.receiver, &key.interface, span)?;
                return (selected == request.key).then_some(()).ok_or_else(invalid);
            }
            _ => return Err(invalid()),
        };
        let contract = self
            .catalog
            .implementation_signature(declaration)
            .ok_or_else(invalid)?;
        self.options.check_application(
            self.catalog,
            &contract.generic_params,
            &contract.bounds,
            &request.arguments,
        )?;
        let arguments = request.arguments.to_vec();
        self.record_interface(declaration, &arguments, span)
    }
}
