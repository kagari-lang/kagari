//! Visit identity references in the owning MIR records.
use crate::instruction::{
    AggregateFieldRef, CallTarget, ConstructionTarget, Instruction, PathRef, SourceFunctionContract,
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};

impl DefinitionReferences for AggregateFieldRef {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        self.owner.visit_definition_ids(visit, cancel)
    }
}

impl DefinitionReferences for PathRef {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        if let Some(declaration) = &self.declaration {
            declaration.visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}

impl DefinitionReferences for Instruction {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        match self {
            Self::Await { future, .. } | Self::MakeFuture { future, .. } => {
                future.visit_definition_ids(visit, cancel)
            }
            Self::Call { callee, .. } => callee.visit_definition_ids(visit, cancel),
            Self::MakeRange { ty, .. } => ty.visit_definition_ids(visit, cancel),
            Self::RepeatArray { element, .. } | Self::MakeArray { element, .. } => {
                element.visit_definition_ids(visit, cancel)
            }
            Self::UpcastInterface { source, target, .. } => {
                source.visit_definition_ids(visit, cancel)?;
                target.visit_definition_ids(visit, cancel)
            }
            Self::MakeInterface { target, .. } => target.visit_definition_ids(visit, cancel),
            Self::MakeStruct { structure, .. } => structure.visit_definition_ids(visit, cancel),
            Self::MakeEnum { enumeration, .. }
            | Self::TestEnumVariant { enumeration, .. }
            | Self::ReadEnumPayload { enumeration, .. } => {
                enumeration.visit_definition_ids(visit, cancel)
            }
            Self::ReadAggregateField { field, .. } | Self::WriteAggregateField { field, .. } => {
                field.visit_definition_ids(visit, cancel)
            }
            Self::ReadPath { path, .. }
            | Self::SetPath { path, .. }
            | Self::ModifyPath { path, .. }
            | Self::MakePathView { path, .. } => path.visit_definition_ids(visit, cancel),
            Self::Convert { .. }
            | Self::Numeric { .. }
            | Self::LoadConst { .. }
            | Self::LoadLocal { .. }
            | Self::LoadModule { .. }
            | Self::StoreLocal { .. }
            | Self::StoreModule { .. }
            | Self::Move { .. }
            | Self::Unary { .. }
            | Self::Binary { .. }
            | Self::MakeTuple { .. }
            | Self::MakeClosure { .. }
            | Self::MakeCell { .. }
            | Self::ReadCell { .. }
            | Self::WriteCell { .. }
            | Self::ReadAggregateIndex { .. }
            | Self::WriteAggregateIndex { .. } => Ok(()),
        }
    }
}

impl DefinitionReferences for CallTarget {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        match self {
            Self::Shared(call) => call.visit_definition_ids(visit, cancel),
            Self::SourceFunction(call) => call.visit_definition_ids(visit, cancel),
            Self::InterfaceMethod(call) => call.visit_definition_ids(visit, cancel),
            Self::Native(call) => call.visit_definition_ids(visit, cancel),
            Self::Function(_)
            | Self::Value(_)
            | Self::Closure { .. }
            | Self::RuntimePrimitive(_)
            | Self::RuntimeHelper(_) => Ok(()),
        }
    }
}

impl DefinitionReferences for SourceFunctionContract {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        visit(&self.declaration)?;
        self.arguments.visit_definition_ids(visit, cancel)
    }
}

impl DefinitionReferences for ConstructionTarget {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        match self {
            Self::Declared {
                implementation,
                arguments,
                operations,
                constructions,
            } => {
                implementation.visit_definition_ids(visit, cancel)?;
                for ty in arguments {
                    ty.visit_definition_ids(visit, cancel)?;
                }
                for operation in operations {
                    operation.visit_definition_ids(visit, cancel)?;
                }
                for construction in constructions {
                    construction.visit_definition_ids(visit, cancel)?;
                }
            }
            Self::Bound(required) => required.visit_definition_ids(visit, cancel)?,
        }
        Ok(())
    }
}
