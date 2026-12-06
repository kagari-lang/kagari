//! Explicit call arguments are in evaluation order, not adapter slot order.
use super::{HostPathSegmentDeclaration, NativePathOperation, NativePathOperationKind};
use crate::declarations::{
    FnDecl, NativeDeclaration, TypeDeclaration,
    callable::CallableImplementation,
    host::{HostPassingStyle, PathAccess},
};
use kagari_base::identity::{
    DefinitionKind, definition::DefinitionId, references::DefinitionReferenceError,
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::collections::BTreeSet;

impl NativeDeclaration {
    /// Resolve the explicit path against the actor's complete external schemas and
    /// check the direct callable shape. This does not authenticate an installation.
    pub fn validate_path_operation(
        &self,
        schemas: &[TypeDeclaration],
    ) -> Result<(), DefinitionReferenceError> {
        if let Some(operation) = &self.path_operation {
            if !operation.template_valid(self) {
                return Err(DefinitionReferenceError::InvalidContract);
            }
            let contract = operation.path.contract(schemas)?;
            if !operation.matches_leaf(&self.function, &contract.result) {
                return Err(DefinitionReferenceError::InvalidContract);
            }
        }
        Ok(())
    }
}

impl NativePathOperation {
    /// Check the leaf selected by schema resolution against the callable result/RHS.
    /// Use the contract resolved from this exact path, not a decoded result claim.
    fn matches_leaf(&self, function: &FnDecl, leaf: &Ty) -> bool {
        match self.kind {
            NativePathOperationKind::Read => function.signature.return_type == *leaf,
            NativePathOperationKind::Set => {
                function.signature.return_type == Ty::builtin(BuiltinType::Unit)
                    && function
                        .signature
                        .params
                        .last()
                        .is_some_and(|rhs| rhs.ty == *leaf)
            }
            NativePathOperationKind::Add => {
                function.signature.return_type == *leaf
                    && matches!((leaf).kind(), TyKind::Builtin(builtin) if builtin.number_type().is_some())
                    && function
                        .signature
                        .params
                        .last()
                        .is_some_and(|rhs| rhs.ty == *leaf)
            }
        }
    }

    pub(crate) fn template_valid(&self, declaration: &NativeDeclaration) -> bool {
        let function = &declaration.function;
        let Some(policy) = &function.host_policy else {
            return false;
        };
        let write = self.kind != NativePathOperationKind::Read;
        if !matches!(&function.implementation, CallableImplementation::Native(id) if id == &declaration.declaration)
            || !function.signature.generic_params.is_empty()
            || !function.signature.bounds.is_empty()
            || declaration.concrete_result.is_some()
            || !declaration.callable_requirements.is_empty()
            || function.method_policy.receiver_access.is_some()
            || policy.effects.may_suspend
            || policy.passing.len() != function.signature.params.len()
            || policy.passing.iter().any(|p| *p != HostPassingStyle::Owned)
            || (write
                && (!policy.effects.may_mutate_host_state
                    || self.path.access != PathAccess::ReadWrite))
            || self.path.access == PathAccess::None
            || !(1..=256).contains(&self.path.segments.len())
        {
            return false;
        }
        self.owned_callable(&declaration.declaration, &function.signature.name)
            && self.parameters_valid(function)
    }

    fn owned_callable(&self, declaration: &DefinitionId, name: &str) -> bool {
        let Some(module) = self.path.root.parent().filter(|id| id.is_root()) else {
            return false;
        };
        if self.path.root.kind() != Some(DefinitionKind::HostType)
            || self.path.root.occurrence() != Some(0)
        {
            return false;
        }
        let Some(parent) = declaration.parent() else {
            return false;
        };
        let expected = if parent == module {
            DefinitionKind::Function
        } else if parent.parent() == Some(module)
            && parent.kind() == Some(DefinitionKind::Impl)
            && parent.name() == Some("")
        {
            DefinitionKind::Method
        } else {
            return false;
        };
        declaration.kind() == Some(expected)
            && declaration.name() == Some(name)
            && declaration.occurrence() == Some(0)
    }

    fn parameters_valid(&self, function: &FnDecl) -> bool {
        let mut params = function.signature.params.iter();
        if !params.next().is_some_and(
            |param| matches!((param.ty).kind(), TyKind::Host(id) if id == &self.path.root),
        ) {
            return false;
        }
        let mut slots = BTreeSet::new();
        for segment in &self.path.segments {
            let valid = match segment {
                HostPathSegmentDeclaration::Index(index) => {
                    index.validate().is_ok()
                        && slots.insert(index.slot)
                        && params.next().is_some_and(|p| p.ty == index.index)
                }
                HostPathSegmentDeclaration::Virtual(step) => step.validate().is_ok(),
                HostPathSegmentDeclaration::Field(id) => {
                    id.kind() == Some(DefinitionKind::Field) && id.occurrence() == Some(0)
                }
            };
            if !valid {
                return false;
            }
        }
        if slots.iter().copied().ne(0..slots.len() as u32) {
            return false;
        }
        let leaf = if self.kind != NativePathOperationKind::Read {
            let Some(rhs) = params.next() else {
                return false;
            };
            &rhs.ty
        } else {
            &function.signature.return_type
        };
        let result = match self.path.segments.last() {
            Some(HostPathSegmentDeclaration::Index(index)) => &index.result,
            Some(HostPathSegmentDeclaration::Virtual(step)) => &step.result,
            // Only the complete linked schema owns a field's result type.
            Some(HostPathSegmentDeclaration::Field(_)) => leaf,
            None => return false,
        };
        params.next().is_none() && self.matches_leaf(function, result)
    }
}
