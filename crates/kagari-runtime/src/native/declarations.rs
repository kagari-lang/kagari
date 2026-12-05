//! Explicit scoped signatures precede Rust implementation binding.
use crate::{
    error::RuntimeError,
    native::{
        adapter::NativeAdapter,
        assembly::authoring::{MethodAuthoring, MethodDefinition, SealedPreparation},
        binding::NativeResult,
        types::{AppliedTrait, MethodRef, ParameterRef, Type},
    },
};
use kagari_common::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_contract::declarations::{
    FnDecl, NativeDeclaration,
    callable::{CallableImplementation, MethodPolicy},
    host::HostCallPolicy,
    reference::ReferenceAccess,
};
use kagari_types::declaration::FnSignatureCore;
use kagari_types::{
    declaration::Param,
    language::operation::NativeCallableRequirement,
    ty::{GenericBound, GenericParam, Ty},
};
use std::collections::BTreeMap;

pub(crate) fn normalize_bounds(signature: &mut FnDecl) -> NativeResult<()> {
    signature.signature.bounds = GenericBound::normalize(
        signature.signature.bounds.clone(),
        &CancellationToken::default(),
    )
    .map_err(|error| conflict(format!("native bounds: {error:?}")))?;
    Ok(())
}

/// Input parameters carry exact semantic types.
#[derive(Debug, Clone)]
pub struct FunctionDecl {
    pub(crate) host_policy: Option<HostCallPolicy>,
    pub(crate) documentation: Option<String>,
    pub(crate) name: String,
    pub(crate) params: Vec<(String, Type)>,
    pub(crate) result: Type,
}

impl FunctionDecl {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            host_policy: None,
            documentation: None,
            name: name.into(),
            params: vec![],
            result: Type::unit(),
        }
    }

    pub fn documentation(mut self, text: impl Into<String>) -> Self {
        self.documentation = Some(text.into());
        self
    }

    /// Declare external-ID passing styles and effects beside the ordinary signature.
    /// Only a checked HostCallContext adapter may bind this policy.
    pub fn host_policy(mut self, policy: HostCallPolicy) -> Self {
        self.host_policy = Some(policy);
        self
    }

    pub fn parameter(mut self, name: impl Into<String>, ty: Type) -> Self {
        self.params.push((name.into(), ty));
        self
    }

    pub fn returns(mut self, ty: Type) -> Self {
        self.result = ty;
        self
    }

    pub(crate) fn lower(self, implementation: CallableImplementation) -> NativeResult<FnDecl> {
        Ok(FnDecl {
            host_policy: self.host_policy,
            implementation,
            method_policy: MethodPolicy::default(),
            signature: FnSignatureCore {
                name: self.name,
                params: self
                    .params
                    .into_iter()
                    .map(|(name, ty)| Param {
                        name,
                        ty: ty.abi().clone(),
                        mutable: false,
                    })
                    .collect(),
                return_type: self.result.abi().clone(),
                generic_params: vec![],
                bounds: vec![],
            },
        })
    }
}

#[derive(Debug, Clone)]
pub struct MethodDecl {
    pub(crate) signature: FunctionDecl,
    pub(crate) instance: bool,
    receiver_access: Option<ReferenceAccess>,
}

impl MethodDecl {
    /// Declare passing/effects for an explicit external-ID member callback.
    pub fn host_policy(mut self, policy: HostCallPolicy) -> Self {
        self.signature.host_policy = Some(policy);
        self
    }

    /// Require a short shared or exclusive host loan for this instance member.
    /// The common binding adapter must agree with this declared capability.
    pub fn receiver_access(mut self, access: ReferenceAccess) -> Self {
        self.receiver_access = Some(access);
        self
    }

    pub fn documentation(mut self, text: impl Into<String>) -> Self {
        self.signature.documentation = Some(text.into());
        self
    }

    pub fn instance(name: impl Into<String>) -> Self {
        Self {
            signature: FunctionDecl::new(name),
            instance: true,
            receiver_access: None,
        }
    }

    pub fn static_method(name: impl Into<String>) -> Self {
        Self {
            signature: FunctionDecl::new(name),
            instance: false,
            receiver_access: None,
        }
    }

    pub fn parameter(mut self, name: impl Into<String>, ty: Type) -> Self {
        self.signature = self.signature.parameter(name, ty);
        self
    }

    pub fn returns(mut self, ty: Type) -> Self {
        self.signature = self.signature.returns(ty);
        self
    }

    /// State the concrete value produced behind an interface return type.
    /// The authoring wrapper retains this fact until semantic sealing checks it;
    /// the portable MethodDecl itself never owns an adapter or factory.
    pub fn produces(self, ty: Type) -> MethodAuthoring {
        MethodAuthoring::new(self).produces(ty)
    }

    /// Configure method-local generics, bounds and requirements during submission.
    /// Configuration runs after fluent signature setters and before adapter
    /// preparation. Further configure calls run in insertion order, stopping on
    /// the first error; a failed submission does not publish a partial method.
    pub fn configure(
        self,
        configure: impl FnOnce(&mut FunctionBuilder<'_>) -> NativeResult<()> + 'static,
    ) -> MethodAuthoring {
        MethodAuthoring::new(self).configure(configure)
    }

    /// Complete this definition with a directly selected adapter or primitive.
    /// The owned adapter is prepared only against the sealed declaration catalog.
    /// No additional Send bound is imposed on authoring-only state.
    pub fn implementation<M, R>(
        self,
        adapter: impl NativeAdapter<M, R> + 'static,
    ) -> MethodDefinition {
        MethodAuthoring::new(self).implementation(adapter)
    }

    /// Complete this definition with a factory given its exact sealed target.
    /// The read-only view includes the exact native declaration and catalog;
    /// adapters still receive the authored method signature. Declaration-only
    /// projection never invokes the factory. Preparation errors install nothing.
    pub fn implementation_with<M, R, A>(
        self,
        factory: impl FnOnce(&SealedPreparation<'_>) -> NativeResult<A> + 'static,
    ) -> MethodDefinition
    where
        A: NativeAdapter<M, R>,
    {
        MethodAuthoring::new(self).implementation_with(factory)
    }

    /// Complete this definition with a transferable adapter. Authoring stays local;
    /// only the retained adapter must be Send for assembly transfer.
    pub fn implementation_send<M, R>(
        self,
        adapter: impl NativeAdapter<M, R> + Send + 'static,
    ) -> MethodDefinition {
        MethodAuthoring::new(self).implementation_send(adapter)
    }

    /// Complete this definition with a transferable factory. The returned adapter
    /// is created and prepared on the consuming thread and need not be Send.
    pub fn implementation_with_send<M, R, A>(
        self,
        factory: impl FnOnce(&SealedPreparation<'_>) -> NativeResult<A> + Send + 'static,
    ) -> MethodDefinition
    where
        A: NativeAdapter<M, R>,
    {
        MethodAuthoring::new(self).implementation_with_send(factory)
    }

    pub(crate) fn lower(mut self, receiver: Type) -> NativeResult<FnDecl> {
        if self.instance {
            self.signature.params.insert(0, ("self".into(), receiver));
        }
        if self.receiver_access.is_some() && !self.instance {
            return Err(conflict("receiver access requires an instance method"));
        }
        let mut signature = self.signature.lower(CallableImplementation::Required)?;
        signature.method_policy.receiver_access = self.receiver_access;
        Ok(signature)
    }
}

#[derive(Debug, Clone)]
pub struct CallableRequirement {
    pub(crate) requirement: NativeCallableRequirement,
}

impl CallableRequirement {
    pub fn arguments(mut self, arguments: impl IntoIterator<Item = Type>) -> NativeResult<Self> {
        self.requirement.arguments = arguments.into_iter().map(|ty| ty.abi().clone()).collect();
        Ok(self)
    }

    pub fn method(receiver: Type, method: MethodRef) -> NativeResult<Self> {
        let interface = method.owner.apply([])?;
        Self::applied_method(receiver, interface, method)
    }

    pub fn applied_method(
        receiver: Type,
        interface: AppliedTrait,
        method: MethodRef,
    ) -> NativeResult<Self> {
        if interface.contract.id != method.owner.id {
            return Err(conflict("callable member belongs to another trait"));
        }
        Ok(Self {
            requirement: NativeCallableRequirement {
                receiver: receiver.abi().clone(),
                interface: interface.ty,
                member: method.id,
                arguments: vec![],
            },
        })
    }
}

#[derive(Debug, Clone)]
pub struct SelectedCall {
    pub(crate) declaration: DefinitionId,

    pub(crate) slot: usize,
}

impl SelectedCall {
    /// Recover a token from an exact scoped requirement. Invocation still checks
    /// its declaration owner and consumes the installed compiler-selected operation.
    pub fn from_declaration(
        declaration: &NativeDeclaration,
        requirement: &NativeCallableRequirement,
    ) -> NativeResult<Self> {
        let mut matches = declaration
            .callable_requirements
            .iter()
            .enumerate()
            .filter(|(_, candidate)| *candidate == requirement);
        let (slot, _) = matches
            .next()
            .ok_or_else(|| conflict("unknown native callable requirement"))?;
        if matches.next().is_some() {
            return Err(conflict("ambiguous native callable requirement"));
        }
        Self::at_slot(declaration, slot)
    }

    /// Recover an owner-scoped token by ordered slot, including repeated requirements.
    pub fn at_slot(declaration: &NativeDeclaration, slot: usize) -> NativeResult<Self> {
        if declaration.callable_requirements.get(slot).is_none() {
            return Err(conflict("unknown native callable requirement slot"));
        }
        Ok(Self {
            declaration: declaration.declaration.clone(),

            slot,
        })
    }
}

pub struct FunctionBuilder<'a> {
    pub(crate) id: DefinitionId,

    pub(crate) concrete_results: &'a mut BTreeMap<DefinitionId, Ty>,
    pub(crate) signature: &'a mut FnDecl,
    pub(crate) requirements: &'a mut Vec<NativeCallableRequirement>,
    pub(crate) names: &'a mut Vec<String>,
}

impl FunctionBuilder<'_> {
    pub fn type_parameter(&mut self, name: impl Into<String>) -> NativeResult<ParameterRef> {
        let name = name.into();
        if self.names.contains(&name) {
            return Err(conflict("duplicate type parameter"));
        }
        let parameter = GenericParam {
            owner: (&self.id).into(),
            position: self.names.len(),
        };
        let ty = Type::from_semantic(parameter.as_type());
        self.names.push(name);
        self.signature.signature.generic_params.push(parameter);
        Ok(ParameterRef { ty })
    }

    pub fn parameter(&mut self, name: impl Into<String>, ty: Type) -> NativeResult<()> {
        let ty = ty.abi().clone();
        self.signature.signature.params.push(Param {
            name: name.into(),
            ty,
            mutable: false,
        });
        Ok(())
    }

    pub fn returns(&mut self, ty: Type) -> NativeResult<()> {
        self.signature.signature.return_type = ty.abi().clone();
        Ok(())
    }

    /// The exported result stays an interface; compilation verifies its construction.
    pub fn produces(&mut self, ty: Type) -> NativeResult<()> {
        self.concrete_results
            .insert(self.id.clone(), ty.abi().clone());
        Ok(())
    }

    pub fn bound(&mut self, ty: Type, contract: AppliedTrait) -> NativeResult<()> {
        let ty = ty.abi().clone();
        let Ty::Trait(contract) = contract.ty().abi().clone() else {
            unreachable!("trait input")
        };
        self.signature.signature.bounds.push(GenericBound {
            ty,
            constraints: vec![contract],
        });
        Ok(())
    }

    pub fn requires(&mut self, requirement: CallableRequirement) -> NativeResult<SelectedCall> {
        let requirement = requirement.requirement;
        let slot = self.requirements.len();
        self.requirements.push(requirement);
        Ok(SelectedCall {
            declaration: self.id.clone(),

            slot,
        })
    }
}

fn conflict(error: impl ToString) -> RuntimeError {
    RuntimeError::metadata_conflict(error.to_string())
}
