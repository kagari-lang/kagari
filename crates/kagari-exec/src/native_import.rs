//! Checked native applications. Declarations own signatures; IDs select installed entries.
use crate::declarations::{
    NativeDeclaration, callable::CallableImplementation, reference::ReferenceAccess,
};
use crate::exec_types::identity::last_segment;
use crate::{
    call_contracts::receiver::access_valid,
    exec_types::ConcreteFunctionIdentity,
    native_import::{callables::NativeCallableApplication, result::NativeResultAdapter},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity,
        definition::{DefinitionId, DefinitionIdError},
    },
};
use kagari_types::{
    callable::Signature,
    ty::{
        GenericBound, Ty,
        matching::matches_except_projections,
        substitution::{TypeSubstitution, TypeTransformError},
        validation::types_in_scope,
    },
};

pub mod callables;
pub mod foundation;
pub mod result;

/// An installed declaration names an entry within its module's binding namespace.
/// The name does not select compiler/verifier policy or grant registration authority.
/// Returns an error if the module path exceeds the identity limit.
pub fn binding_id(module: &ModuleIdentity, name: &str) -> Result<DefinitionId, DefinitionIdError> {
    DefinitionId::root(module.clone())?.child(DefinitionKind::Function, name, 0)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NativeImport {
    /// Checked declaration's required short Rust loan on the nominal receiver.
    pub receiver_access: Option<ReferenceAccess>,
    /// Convert a validated Rust body result using this preselected interface table.
    pub result_adapter: Option<NativeResultAdapter>,
    pub instance: ConcreteFunctionIdentity,
    pub binding: DefinitionId,
    pub signature: Signature,
    pub requirements: Vec<GenericBound>,
    pub callables: Vec<NativeCallableApplication>,
}

impl NativeImport {
    pub fn structurally_valid(&self) -> bool {
        self.structurally_valid_with(&CancellationToken::default())
    }

    pub(crate) fn structurally_valid_with(&self, cancel: &CancellationToken) -> bool {
        let valid = |ty: &Ty| types_in_scope([ty], &[], cancel);
        access_valid(self.receiver_access, &self.signature.params)
            && {
                let view = &self.binding;
                !view.module().package().as_str().is_empty()
                    && !view.module().segments().any(str::is_empty)
                    && last_segment(view).is_some_and(|part| {
                        !part.name.is_empty()
                            && matches!(
                                part.kind,
                                DefinitionKind::Function | DefinitionKind::Method
                            )
                    })
            }
            && self.instance.generated.is_none()
            && !(self.instance.declaration).is_root()
            && self.instance.arguments.len() <= 4096
            && self.signature.params.len() <= 4096
            && self.requirements.len() <= 4096
            && self.callables.len() <= 4096
            && self
                .result_adapter
                .as_ref()
                .is_none_or(|adapter| adapter.structurally_valid(&[]))
            && self
                .callables
                .iter()
                .all(|call| call.structurally_valid_with(cancel))
            && self.instance.arguments.iter().all(valid)
            && self.signature.params.iter().all(valid)
            && valid(&self.signature.result)
    }

    /// Check the declared binding and substituted call ABI before linking.
    /// Projected components are closed by the source checker. The final import
    /// is independently matched with the provider before execution.
    pub fn matches_application(
        &self,
        declaration: &NativeDeclaration,
        cancel: &CancellationToken,
    ) -> Result<bool, TypeTransformError> {
        let function = &declaration.function;
        if self.instance.declaration != declaration.declaration
            || self.receiver_access != function.method_policy.receiver_access
            || function.implementation != CallableImplementation::Native(self.binding.clone())
            || self.instance.arguments.len() != function.signature.generic_params.len()
            || !self.structurally_valid_with(cancel)
        {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            return Ok(false);
        }
        let mut substitution = TypeSubstitution::default();
        for (parameter, argument) in function
            .signature
            .generic_params
            .iter()
            .zip(&self.instance.arguments)
        {
            substitution.bind(&parameter.owner, parameter.position, argument);
        }
        let normalize = |ty| substitution.apply(ty, cancel);
        if function.signature.params.len() != self.signature.params.len()
            || !matches_except_projections(
                &normalize(&function.signature.return_type)?,
                &self.signature.result,
                cancel,
            )?
        {
            return Ok(false);
        }
        for (parameter, actual) in function.signature.params.iter().zip(&self.signature.params) {
            if !matches_except_projections(&normalize(&parameter.ty)?, actual, cancel)? {
                return Ok(false);
            }
        }
        let bounds = substitution.apply_bounds(&function.signature.bounds, cancel)?;
        if bounds != self.requirements {
            return Ok(false);
        }

        match (&declaration.concrete_result, &self.result_adapter) {
            (Some(expected), Some(adapter))
                if matches_except_projections(expected, &adapter.receiver, cancel)? => {}
            (None, None) => {}
            _ => return Ok(false),
        }
        Ok(
            declaration.callable_requirements.len() == self.callables.len()
                && declaration
                    .callable_requirements
                    .iter()
                    .zip(&self.callables)
                    .all(|(required, call)| required.member == call.requirement.member),
        )
    }
}

mod references;
