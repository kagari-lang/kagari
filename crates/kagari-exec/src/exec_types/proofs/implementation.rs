//! Checked implementation sources share pattern matching without invented tables.
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_types::{
    declaration::AssociatedTypeFamily,
    ty::{
        GenericBound, GenericParam, NominalTy, Ty, TyKind,
        matching::ImplementationPattern,
        substitution::{TypeSubstitution, TypeTransformError, resolve_associated_outputs},
        validation::types_in_scope,
    },
};

use crate::{
    declarations::{FnDecl, TraitDef, callable::CallableImplementation, module::ImplDecl},
    exec_types::{InterfaceTable, bridges::InterfaceTableKey},
};

/// Source-independent facts from a verified interface or validated registration.
/// The caller owns declaration/method validation; proof checks applicability.
pub enum Implementation<'a> {
    Interface(&'a InterfaceTable),
    Native {
        declaration: &'a DefinitionId,
        implementation: &'a ImplDecl,
    },
}

impl<'a> From<&'a InterfaceTable> for Implementation<'a> {
    fn from(table: &'a InterfaceTable) -> Self {
        Self::Interface(table)
    }
}

impl<'a> Implementation<'a> {
    pub(super) fn methods(&self) -> &[FnDecl] {
        match self {
            Self::Interface(table) => &table.methods,
            Self::Native { implementation, .. } => &implementation.methods,
        }
    }

    pub(super) fn declaration(&self) -> Option<&DefinitionId> {
        match self {
            Self::Interface(table) => table.key.authored(),
            Self::Native { declaration, .. } => Some(declaration),
        }
    }

    pub(super) fn key(&self) -> InterfaceTableKey {
        match self {
            Self::Interface(table) => table.key.clone(),
            Self::Native { declaration, .. } => InterfaceTableKey::Authored((*declaration).clone()),
        }
    }

    pub(super) fn matches_key(&self, key: &InterfaceTableKey) -> bool {
        match self {
            Self::Interface(table) => &table.key == key,
            Self::Native { declaration, .. } => key.authored() == Some(*declaration),
        }
    }

    pub(super) fn parameters(&self) -> &'a [GenericParam] {
        match self {
            Self::Interface(table) => &table.generic_params,
            Self::Native { implementation, .. } => &implementation.generic_params,
        }
    }

    pub(super) fn bounds(&self) -> &'a [GenericBound] {
        match self {
            Self::Interface(table) => &table.bounds,
            Self::Native { implementation, .. } => &implementation.bounds,
        }
    }

    pub(super) fn receiver(&self) -> &'a Ty {
        match self {
            Self::Interface(table) => &table.for_type,
            Self::Native { implementation, .. } => &implementation.for_type,
        }
    }

    pub(super) fn interface(&self) -> Option<&'a NominalTy> {
        match self {
            Self::Interface(table) => match table.trait_type.kind() {
                TyKind::Trait(interface) => Some(interface),
                _ => None,
            },
            Self::Native { implementation, .. } => implementation.trait_type.as_ref(),
        }
    }

    pub(super) fn pattern(&self) -> Option<ImplementationPattern<'a>> {
        Some(ImplementationPattern {
            parameters: self.parameters(),
            receiver: self.receiver(),
            interface: self.interface()?,
        })
    }

    pub(super) fn families(&self) -> &'a [AssociatedTypeFamily] {
        match self {
            Self::Interface(table) => &table.associated_type_families,
            Self::Native { .. } => &[],
        }
    }

    pub(super) fn is_bridge(&self) -> bool {
        matches!(self, Self::Interface(table) if table.key.is_bridge())
    }

    pub(super) fn method(
        &self,
        name: &str,
        arguments: &[Ty],
        contract: Option<&TraitDef>,
        cancel: &CancellationToken,
    ) -> Result<Option<FnDecl>, TypeTransformError> {
        self.method_in(name, arguments, contract, &[], cancel)
    }

    pub(super) fn method_in(
        &self,
        name: &str,
        arguments: &[Ty],
        contract: Option<&TraitDef>,
        parameters: &[GenericParam],
        cancel: &CancellationToken,
    ) -> Result<Option<FnDecl>, TypeTransformError> {
        if let Self::Interface(table) = self {
            return Ok(table.instantiate(arguments, parameters).and_then(|table| {
                table
                    .methods
                    .into_iter()
                    .find(|method| method.signature.name == name)
            }));
        }
        let Self::Native { implementation, .. } = self else {
            unreachable!()
        };
        if arguments.len() != self.parameters().len()
            || !types_in_scope(arguments, parameters, cancel)
        {
            return Err(TypeTransformError::InvalidContract);
        }
        let mut bindings = TypeSubstitution::default();
        for (parameter, argument) in self.parameters().iter().zip(arguments) {
            bindings.bind(&parameter.owner, parameter.position, argument);
        }
        let applied = bindings.apply_nominal(
            self.interface()
                .ok_or(TypeTransformError::InvalidContract)?,
            cancel,
        )?;
        let receiver = bindings.apply(self.receiver(), cancel)?;
        let mut trait_bindings =
            TypeSubstitution::for_owner(&applied.declaration, &applied.arguments);
        trait_bindings.bind_receiver(&applied.declaration, &receiver);
        let provided = implementation
            .methods
            .iter()
            .find(|method| method.signature.name == name);
        let inherited = provided.is_none();
        let mut method = match provided {
            Some(method) => method.clone(),
            None => {
                let Some(method) = contract.and_then(|contract| {
                    contract
                        .methods
                        .iter()
                        .find(|method| method.signature.name == name)
                }) else {
                    return Ok(None);
                };
                if !matches!(
                    method.implementation,
                    CallableImplementation::Script | CallableImplementation::Native(_)
                ) {
                    return Ok(None);
                }
                method.clone()
            }
        };
        let bindings = if inherited {
            &trait_bindings
        } else {
            &bindings
        };
        let apply = |ty: &Ty| {
            let ty = bindings.apply(ty, cancel)?;
            if inherited {
                resolve_associated_outputs(&ty, &applied, &receiver, cancel)
            } else {
                Ok(ty)
            }
        };
        method
            .signature
            .generic_params
            .retain(|parameter| !self.parameters().contains(parameter));
        for param in &mut method.signature.params {
            param.ty = apply(&param.ty)?;
        }
        method.signature.return_type = apply(&method.signature.return_type)?;
        method.signature.bounds = bindings.apply_bounds(&method.signature.bounds, cancel)?;
        Ok(Some(method))
    }
}
