//! Checked implicit protocol applications, independent of executable planning.
use crate::{
    aggregates::{
        CatalogView,
        implementations::{
            ImplementationSearchContext, ImplementationSearchError, ImplementationSearchLimits,
        },
    },
    typeck::table::ResolvedIteration,
    types::{NominalTyExt, TyExt, TypeSubstitution},
};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_types::{
    callable::Signature,
    language::{Protocol, adapter::adapter_contract, operation::NativeCallableRequirement},
    ty::{NominalTy, Ty, TyKind},
};

/// A compiler-selected implicit language-protocol callable application.
pub struct ImplicitProtocolApplication {
    /// Recognized language protocol role.
    pub kind: Protocol,
    /// Applied native callable requirement used by executable metadata.
    pub requirement: NativeCallableRequirement,
    /// Selected source-independent parameter/result contract.
    pub signature: Signature,
}

/// A static `for` selection, including the two dispatches omitted from the body table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosedIteration {
    pub resolved: ResolvedIteration,
    pub into: IterationDispatch,
    pub next: IterationDispatch,
}

/// A unique declared implementation applied in binder order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IterationDispatch {
    pub implementation: DefinitionId,
    pub arguments: Vec<Ty>,
    pub target: DefinitionId,
}

impl CatalogView<'_> {
    /// Proves both protocol applications without caller bounds or dynamic dispatch.
    /// Missing, ambiguous, cancelled and over-budget proofs yield no suggestion.
    pub fn closed_iteration(
        &self,
        receiver: &Ty,
        cancel: &CancellationToken,
    ) -> Option<ClosedIteration> {
        let context = ImplementationSearchContext {
            assumptions: &Default::default(),
            limits: ImplementationSearchLimits::PROOF,
            cancel,
        };
        let (into, into_interface, item) =
            self.iteration_dispatch(receiver, Protocol::Iterable, context)?;
        let iter = self.associated_member(&into_interface.declaration, "Iter")?;
        let iterator = into_interface.associated_types.get(iter)?.clone();
        let (next, next_interface, pulled) =
            self.iteration_dispatch(&iterator, Protocol::Iterator, context)?;
        (item == pulled).then_some(ClosedIteration {
            resolved: ResolvedIteration {
                into_interface,
                iterator,
                next_interface,
                item,
            },
            into,
            next,
        })
    }

    fn iteration_dispatch(
        &self,
        receiver: &Ty,
        role: Protocol,
        context: ImplementationSearchContext<'_>,
    ) -> Option<(IterationDispatch, NominalTy, Ty)> {
        if !receiver.is_concrete() || matches!(receiver.kind(), TyKind::Trait(_)) {
            return None;
        }
        let requested = self.language_trait(role)?;
        let (implementation, arguments) = self
            .concrete_interface_implementation(
                &requested,
                receiver,
                context.assumptions,
                context.limits,
                context.cancel,
            )
            .ok()??;
        if !arguments.iter().all(Ty::is_concrete) {
            return None;
        }
        let signature = self.implementation_signature(&implementation)?;
        let method = self.trait_(&requested.declaration)?.methods.first()?;
        let target = self
            .implementation_method_target(signature, &method.id)?
            .clone();
        let substitution = signature
            .generic_params
            .iter()
            .cloned()
            .zip(arguments.iter().cloned())
            .collect();
        let mut interface = signature.trait_type.substitute(&substitution);
        // A forwarding impl may expose another implementation's associated
        // type. Normalize after substitution, under the same proof limits.
        for output in interface.associated_types.values_mut() {
            *output = self.normalize_application(output, context).ok()?;
            if !output.is_concrete() {
                return None;
            }
        }
        let member = self.associated_member(&interface.declaration, "Item")?;
        let item = interface.associated_types.get(member)?.clone();
        Some((
            IterationDispatch {
                implementation,
                arguments,
                target,
            },
            interface,
            item,
        ))
    }

    /// Checks an implicit protocol requirement against the receiver/interface and supplies its applied signature.
    ///
    /// # Errors
    ///
    /// Returns cancellation or bounded implementation-search failure. `None` means no
    /// supported implicit application was selected.
    pub fn implicit_protocol_application(
        &self,

        required: &NativeCallableRequirement,
        receiver: &Ty,
        interface: &NominalTy,
        cancel: &CancellationToken,
    ) -> Result<Option<ImplicitProtocolApplication>, ImplementationSearchError> {
        let Some((kind, expected)) = adapter_contract(required) else {
            return Ok(None);
        };
        if (receiver).clone() != required.receiver || (interface).clone() != required.interface {
            return Ok(None);
        }
        let intrinsic =
            self.intrinsic_implementation(interface, receiver, &Default::default(), cancel);
        cancel
            .check()
            .map_err(|_| ImplementationSearchError::Cancelled)?;
        if !intrinsic
            || self
                .concrete_interface_implementation(
                    interface,
                    receiver,
                    &Default::default(),
                    ImplementationSearchLimits::DISCOVERY,
                    cancel,
                )?
                .is_some()
        {
            return Ok(None);
        }
        let Some(contract) = self.trait_(&interface.declaration) else {
            return Ok(None);
        };
        let Some(method) = self.trait_method(&required.member) else {
            return Ok(None);
        };
        if contract.generic_params.len() != interface.arguments.len()
            || method.generic_params.len() != contract.generic_params.len()
        {
            return Ok(None);
        }
        let mut substitution = TypeSubstitution::default();
        substitution.extend(
            contract
                .generic_params
                .iter()
                .cloned()
                .zip(interface.arguments.iter().cloned()),
        );
        substitution.insert_receiver(interface.declaration.clone(), receiver.clone());
        let normalize = |ty: &Ty| {
            self.normalize_type(
                &ty.substitute(&substitution)
                    .with_associated_types(interface, receiver),
            )
        };
        let signature = Signature {
            params: method
                .params
                .iter()
                .map(|param| normalize(&param.ty))
                .collect(),
            result: normalize(&method.return_type),
        };
        Ok(
            (signature == expected).then(|| ImplicitProtocolApplication {
                kind,
                requirement: required.clone(),
                signature,
            }),
        )
    }
}
