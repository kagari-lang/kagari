//! Checked implicit protocol applications, independent of executable planning.
use crate::{
    aggregates::{
        CatalogView,
        implementations::{ImplementationSearchError, ImplementationSearchLimits},
    },
    types::{TyExt, TypeSubstitution},
};
use kagari_base::cancellation::CancellationToken;
use kagari_types::{
    callable::Signature,
    language::{Protocol, adapter::adapter_contract, operation::NativeCallableRequirement},
    ty::{NominalTy, Ty},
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

impl CatalogView<'_> {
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
                    ImplementationSearchLimits {
                        max_checks: 100_000,
                        max_depth: 64,
                    },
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
