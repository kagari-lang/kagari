//! Retained update products enter the same bounded queues as checked source calls.

use crate::source::lower::{MirLoweringError, instances::InstancePlanner};
use kagari_common::span::Span;
use kagari_contract::{
    types::{
        ConcreteFunctionIdentity, GeneratedEntry, InterfaceTableApplication,
        bridges::{InterfaceTableKey, ProtocolHelper},
    },
    updates::{DemandRequests, InterfaceRequest},
};
use kagari_hir::{
    aggregates::implementations::{ImplementationSearchContext, ImplementationSearchLimits},
    language::semantics::ProtocolSemantics,
    types::semantic::{raise_nominal_type, raise_type},
};
use kagari_types::{
    language::Protocol,
    ty::{
        GenericParam, Ty,
        binder::{BinderOwner, TupleBinder, TupleBinderRole, TupleProtocol},
    },
};

impl InstancePlanner<'_> {
    pub(in crate::source::lower) fn request_products(
        &mut self,
        requests: &DemandRequests,
    ) -> Result<(), MirLoweringError> {
        let span = Span::default();
        for ty in &requests.layouts {
            self.check()?;
            self.layout_roots.push((raise_type(ty), span));
        }
        for request in &requests.functions {
            self.check()?;
            if self.request_protocol_helper(request, None, span)? {
                continue;
            }
            if !self.owns(&request.declaration) {
                return Err(MirLoweringError::MissingBinding("requested instance owner"));
            }
            let arguments = request.arguments.iter().map(raise_type).collect::<Vec<_>>();
            if !self.prepare_native_target(&request.declaration, &arguments, span)? {
                self.enqueue_interface_method(&request.declaration, &arguments, span)?;
            }
        }
        for request in &requests.constructions {
            self.request_construction(request, span)?;
        }
        for application in &requests.shared {
            self.check()?;
            let body = &application.body;
            if self.request_protocol_helper(body, Some(application.arguments.len()), span)? {
                continue;
            }
            if !self.owns(&body.declaration) {
                return Err(MirLoweringError::MissingBinding(
                    "requested shared body owner",
                ));
            }
            // Identity arguments specialize the receiver. Entry arguments describe
            // binders erased from that identity; request their canonical symbols,
            // never their concrete values, so the body stays shared.
            let arguments = body
                .arguments
                .iter()
                .map(raise_type)
                .chain((0..application.arguments.len()).map(|position| {
                    raise_type(
                        &GenericParam {
                            owner: (&body.declaration).into(),
                            position,
                        }
                        .as_type(),
                    )
                }))
                .collect::<Vec<_>>();
            if !self.prepare_native_target(&body.declaration, &arguments, span)? {
                self.enqueue_declaration(&body.declaration, arguments, span)?;
            }
        }
        for request in &requests.interfaces {
            self.request_interface(request, span)?;
        }
        Ok(())
    }

    fn request_protocol_helper(
        &mut self,
        request: &ConcreteFunctionIdentity,
        shared_arity: Option<usize>,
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
        let (protocol, receiver, interface, shared) = match helper {
            ProtocolHelper::Closed {
                protocol,
                receiver,
                interface,
            } if shared_arity.is_none() => (
                *protocol,
                raise_type(receiver),
                interface.as_ref().map(raise_nominal_type),
                false,
            ),
            ProtocolHelper::SharedTuple { protocol, arity }
                if shared_arity == Some(arity.get() as usize) =>
            {
                let owner = BinderOwner::Tuple(Box::new(TupleBinder {
                    module: module.clone(),
                    protocol: *protocol,
                    arity: arity.get(),
                    role: TupleBinderRole::Helper,
                }));
                let receiver = Ty::Tuple(
                    (0..arity.get() as usize)
                        .map(|position| {
                            GenericParam {
                                owner: owner.clone(),
                                position,
                            }
                            .as_type()
                        })
                        .collect(),
                );
                let protocol = match protocol {
                    TupleProtocol::PartialEq => Protocol::PartialEq,
                    TupleProtocol::Hash => Protocol::Hash,
                    TupleProtocol::Eq => return Err(invalid()),
                };
                (protocol, raise_type(&receiver), None, true)
            }
            _ => return Err(invalid()),
        };
        let id = self.enqueue_protocol_body(
            module.clone(),
            protocol,
            &receiver,
            span,
            interface.as_ref(),
            shared,
        )?;
        if self.instances[id.index()].lower(self.catalog, self.options, span)? != *request {
            return Err(invalid());
        }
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
                let key = self.intrinsic_interface_bridge(
                    &raise_type(&key.receiver),
                    &raise_nominal_type(&key.interface),
                    span,
                )?;
                return if key == request.key {
                    Ok(())
                } else {
                    Err(invalid())
                };
            }
            InterfaceTableKey::SharedTuple {
                protocol, arity, ..
            } if request.arguments.len() == arity.get() as usize
                && request.arguments.iter().all(Ty::is_concrete) =>
            {
                let protocol = match protocol {
                    TupleProtocol::PartialEq => Protocol::PartialEq,
                    TupleProtocol::Eq => Protocol::Eq,
                    TupleProtocol::Hash => Protocol::Hash,
                };
                let interface = protocol.nominal(self.catalog).ok_or_else(invalid)?;
                let arguments = request.arguments.iter().map(raise_type).collect::<Vec<_>>();
                if self.tuple_interface_bridge(&arguments, &interface, span)? != *request {
                    return Err(invalid());
                }
                // The shared wrapper already exists. As in program closure, this
                // concrete table adds an output debit, not a local admission charge
                // or new layout roots in the provider of the shared body.
                if !self.interface_instances.contains(request) {
                    self.closed_bridge_instances
                        .insert(self.interface_instances.len());
                    self.interface_instances.push(request.clone());
                }
                return Ok(());
            }
            _ => return Err(invalid()),
        };
        if self.catalog.implementation_signature(declaration).is_none() {
            return Err(MirLoweringError::MissingBinding(
                "requested interface table",
            ));
        }
        let arguments = request.arguments.iter().map(raise_type).collect::<Vec<_>>();
        self.record_interface(declaration, &arguments, span)
    }

    fn request_interface(
        &mut self,
        request: &InterfaceRequest,
        span: Span,
    ) -> Result<(), MirLoweringError> {
        self.check()?;
        let invalid = || MirLoweringError::MissingBinding("retained interface method");
        let receiver = request.receiver.as_ref().ok_or_else(invalid)?;
        let receiver = raise_type(receiver);
        let interface = raise_nominal_type(&request.interface);
        let contract = self
            .catalog
            .trait_(&interface.declaration)
            .ok_or_else(invalid)?;
        let method = contract
            .methods
            .get(request.method_slot as usize)
            .ok_or_else(invalid)?;
        if method.generic_params.len() != interface.arguments.len() + request.arguments.len() {
            return Err(invalid());
        }
        let member = &method.id.clone();
        let limits = ImplementationSearchLimits {
            max_checks: 100_000,
            max_depth: 64,
        };
        if let Some((declaration, arguments)) = self.catalog.concrete_interface_implementation(
            &interface,
            &receiver,
            &Default::default(),
            limits,
            &self.options.cancel,
        )? {
            if !self.owns(&declaration) {
                return Err(invalid());
            }
            self.record_interface(&declaration, &arguments, span)?;
            let (method, mut arguments) = self
                .catalog
                .implementation_method(
                    member,
                    &interface,
                    &receiver,
                    ImplementationSearchContext {
                        assumptions: &Default::default(),
                        limits,
                        cancel: &self.options.cancel,
                    },
                )?
                .ok_or_else(invalid)?;
            arguments.extend(request.arguments.iter().map(raise_type));
            if !self.prepare_native_target(&method, &arguments, span)? {
                // Receiver methods already have their canonical shared entry from
                // record_interface. Static methods need their requested application.
                let is_static = self.catalog.trait_method(member).is_some_and(|method| {
                    method
                        .params
                        .first()
                        .is_none_or(|parameter| parameter.name != "self")
                });
                if is_static {
                    self.enqueue_declaration(&method, arguments, span)?;
                }
            }
        } else if self
            .catalog
            .intrinsic_implementation(&interface, &receiver, &Default::default())
        {
            self.intrinsic_interface_bridge(&receiver, &interface, span)?;
        } else {
            return Err(invalid());
        }
        self.layout_roots.push((receiver, span));
        Ok(())
    }
}
