//! Definition reference traversal for the owning records.
use crate::instruction::ConstructionTarget as BytecodeConstruction;
use crate::instruction::{BytecodeInstruction, CallTarget, FieldRef};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};

impl DefinitionReferences for FieldRef {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        for value0 in &self.arguments {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        Ok(())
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
            Self::Shared {
                module: _,
                target: _,
                contract,
            } => {
                ((contract).as_ref()).visit_definition_ids(visit, cancel)?;
            }
            Self::ModuleFunction {
                module: _,
                function: _,
            } => {}
            Self::Function(_) => {}
            Self::InterfaceMethod {
                module: _,
                contract,
            } => {
                ((contract).as_ref()).visit_definition_ids(visit, cancel)?;
            }
            Self::Native(_) => {}
            Self::Slot(_) => {}
            Self::ClosureRegister {
                register: _,
                params: _,
                return_type: _,
            } => {}
            Self::RuntimePrimitive(_) => {}
            Self::RuntimeHelper(_) => {}
        }
        Ok(())
    }
}

impl DefinitionReferences for BytecodeInstruction {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        match self {
            Self::Convert {
                dst: _,
                src: _,
                conversion: _,
            } => {}
            Self::Numeric {
                dst: _,
                operation: _,
                lhs: _,
                rhs: _,
            } => {}
            Self::Await { future, .. } | Self::MakeFuture { future, .. } => {
                future.visit_definition_ids(visit, cancel)?
            }

            Self::LoadConst {
                dst: _,
                constant: _,
            } => {}
            Self::BinaryOperands { .. } | Self::PredicateBranch { .. } => {}
            Self::LoadModule { dst: _, slot: _ } => {}
            Self::StoreModule { slot: _, src: _ } => {}
            Self::Move { dst: _, src: _ } => {}
            Self::Unary {
                dst: _,
                op: _,
                operand: _,
            } => {}
            Self::Binary {
                dst: _,
                op: _,
                lhs: _,
                rhs: _,
            } => {}
            Self::Call {
                dst: _,
                callee,
                args: _,
            } => {
                (callee).visit_definition_ids(visit, cancel)?;
            }
            Self::MakeTuple {
                dst: _,
                elements: _,
            } => {}
            Self::MakeRange {
                dst: _,
                start: _,
                end: _,
                ty,
            } => {
                (ty).visit_definition_ids(visit, cancel)?;
            }
            Self::RepeatArray {
                element,
                dst: _,
                value: _,
                count: _,
            } => {
                (element).visit_definition_ids(visit, cancel)?;
            }
            Self::MakeArray {
                element,
                dst: _,
                elements: _,
            } => {
                (element).visit_definition_ids(visit, cancel)?;
            }
            Self::MakeClosure {
                dst: _,
                function: _,
                captures: _,
            } => {}
            Self::MakeCell { dst: _, value: _ } => {}
            Self::ReadCell { dst: _, cell: _ } => {}
            Self::WriteCell { cell: _, value: _ } => {}
            Self::UpcastInterface {
                dst: _,
                value: _,
                source,
                target,
            } => {
                (source).visit_definition_ids(visit, cancel)?;
                (target).visit_definition_ids(visit, cancel)?;
            }
            Self::MakeInterface { target, .. } => {
                target.visit_definition_ids(visit, cancel)?;
            }
            Self::MakeStruct {
                dst: _,
                structure: _,
                arguments,
                fields: _,
            } => {
                for value0 in arguments {
                    (value0).visit_definition_ids(visit, cancel)?;
                }
            }
            Self::MakeEnum {
                dst: _,
                enumeration: _,
                arguments,
                variant: _,
                fields: _,
            } => {
                for value0 in arguments {
                    (value0).visit_definition_ids(visit, cancel)?;
                }
            }
            Self::TestEnumVariant {
                dst: _,
                value: _,
                enumeration: _,
                arguments,
                variant: _,
            } => {
                for value0 in arguments {
                    (value0).visit_definition_ids(visit, cancel)?;
                }
            }
            Self::ReadEnumPayload {
                dst: _,
                value: _,
                enumeration: _,
                arguments,
                variant: _,
                index: _,
            } => {
                for value0 in arguments {
                    (value0).visit_definition_ids(visit, cancel)?;
                }
            }
            Self::ReadAggregateField {
                dst: _,
                base: _,
                field,
            } => {
                (field).visit_definition_ids(visit, cancel)?;
            }
            Self::WriteAggregateField {
                base: _,
                field,
                value: _,
            } => {
                (field).visit_definition_ids(visit, cancel)?;
            }
            Self::ReadAggregateIndex {
                dst: _,
                base: _,
                index: _,
            } => {}
            Self::WriteAggregateIndex {
                base: _,
                index: _,
                value: _,
            } => {}
            Self::ReadPath {
                dst: _,
                root_or_view: _,
                path: _,
                dynamic_args: _,
            } => {}
            Self::SetPath {
                root_or_view: _,
                path: _,
                dynamic_args: _,
                value: _,
            } => {}
            Self::ModifyPath {
                dst: _,
                root_or_view: _,
                path: _,
                dynamic_args: _,
                op: _,
                value: _,
            } => {}
            Self::MakePathView {
                dst: _,
                root_or_view: _,
                path: _,
                dynamic_args: _,
            } => {}
            Self::Jump { target: _ } => {}
            Self::Branch {
                cond: _,
                then_target: _,
                else_target: _,
            } => {}
            Self::Return(_) => {}
            Self::Unreachable => {}
        }
        Ok(())
    }
}

impl DefinitionReferences for BytecodeConstruction {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        match self {
            Self::Declared {
                arguments,
                operations,
                constructions,
                ..
            } => {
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
