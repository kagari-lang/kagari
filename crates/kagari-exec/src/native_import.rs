//! Checked native applications. Declarations own signatures; IDs select installed entries.
use crate::declarations::{NativeDeclaration, reference::ReferenceAccess};
use crate::exec_types::identity::last_segment;
use crate::{
    call_contracts::{generic::GenericBody, receiver::access_valid, witness::OperationWitness},
    exec_types::{ConcreteFunctionIdentity, proofs::ProofCatalog},
    native_import::{linked::matches_declaration, result::NativeResultAdapter},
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
        substitution::TypeTransformError,
        validation::{native_bounds_valid, types_in_scope},
    },
};

pub mod callables;
pub mod foundation;
mod linked;

pub mod result;

/// An installed declaration names an entry within its module's binding namespace.
/// The name does not select compiler/verifier policy or grant registration authority.
/// Returns an error if the module path exceeds the identity limit.
pub fn binding_id(module: &ModuleIdentity, name: &str) -> Result<DefinitionId, DefinitionIdError> {
    DefinitionId::root(module.clone())?.child(DefinitionKind::Function, name, 0)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeImport {
    /// Checked declaration's required short Rust loan on the nominal receiver.
    pub receiver_access: Option<ReferenceAccess>,
    /// Convert a validated Rust body result using this preselected interface table.
    pub result_adapter: Option<NativeResultAdapter>,
    /// A shared native entry retains method binders in its template application.
    pub generic: Option<GenericBody>,
    pub instance: ConcreteFunctionIdentity,
    pub binding: DefinitionId,
    pub signature: Signature,
    pub requirements: Vec<GenericBound>,
    pub callables: Vec<OperationWitness>,
}

impl NativeImport {
    pub fn structurally_valid(&self) -> bool {
        let parameters = self
            .generic
            .as_ref()
            .map_or(&[][..], |body| body.parameters.as_slice());
        let valid = |ty: &Ty| types_in_scope([ty], parameters, &CancellationToken::default());
        access_valid(self.receiver_access, &self.signature.params)
            && self.generic.as_ref().is_none_or(|body| {
                !body.parameters.is_empty()
                    && body
                        .parameters
                        .iter()
                        .enumerate()
                        .all(|(position, parameter)| {
                            parameter.position == position
                                && parameter
                                    .owner
                                    .authored()
                                    .is_some_and(|owner| !owner.is_root())
                        })
                    && body.bounds == self.requirements
                    && native_bounds_valid(&body.bounds, &body.parameters, &Default::default())
            })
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
                .is_none_or(|adapter| adapter.structurally_valid(parameters))
            && self
                .callables
                .iter()
                .all(|call| call.structurally_valid(parameters))
            && self.instance.arguments.iter().all(valid)
            && self.signature.params.iter().all(valid)
            && valid(&self.signature.result)
    }
}

impl NativeImport {
    pub fn matches_declaration(
        &self,
        declaration: &NativeDeclaration,
        catalog: &ProofCatalog<'_>,
        cancel: &CancellationToken,
    ) -> Result<bool, TypeTransformError> {
        matches_declaration(self, declaration, catalog, cancel)
    }
}

mod references;

#[doc(hidden)]
pub mod wire;
