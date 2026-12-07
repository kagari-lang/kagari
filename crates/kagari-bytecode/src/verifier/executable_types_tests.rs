use crate::{
    instruction::{BytecodeInstruction, EnumId, Slot},
    module::{BytecodeFunction, BytecodeModule, FunctionMetadata},
    verifier::{BytecodeVerificationError, operation::verify_instruction, verify_metadata_types},
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_exec::{
    abi::representation::ValueType,
    layout::{EnumLayout, EnumVariantLayout, validate_enum_layouts},
};
use kagari_types::{
    scalar::BuiltinType,
    ty::{GenericParam, Ty},
};

#[test]
fn enum_instructions_require_a_closed_layout_slot() {
    let identity = ModuleIdentity::single_file("enum-layout");
    let declaration = DefinitionId::root(identity.clone())
        .unwrap()
        .child(DefinitionKind::Enum, "Choice", 0)
        .unwrap();
    let member = declaration
        .child(DefinitionKind::Variant, "One", 0)
        .unwrap();
    let parameter = GenericParam {
        owner: (&declaration).into(),
        position: 0,
    }
    .as_type();
    let integer = Ty::builtin(BuiltinType::I32);
    let layout = |element: Ty| EnumLayout {
        declaration: declaration.clone(),
        arguments: vec![element.clone()],
        variants: vec![EnumVariantLayout {
            declaration: member.clone(),
            reports_failure: false,
            shape: Default::default(),
            payload: vec![element],
        }],
    };
    let module = BytecodeModule {
        identity,
        enumerations: vec![layout(parameter), layout(integer.clone())],
        ..Default::default()
    };
    assert!(validate_enum_layouts(&module.enumerations, &[], &Default::default()).is_ok());
    let function = BytecodeFunction {
        slot_count: 3,
        metadata: FunctionMetadata {
            slots: vec![ValueType::I32, ValueType::HeapObject, ValueType::Bool],
            ..Default::default()
        },
        ..Default::default()
    };
    let instructions = |index| {
        let enumeration = EnumId::new(index);
        let arguments = vec![integer.clone()];
        [
            BytecodeInstruction::MakeEnum {
                dst: Slot::new(1),
                enumeration,
                arguments: arguments.clone(),
                variant: 0,
                fields: vec![Slot::new(0)],
            },
            BytecodeInstruction::TestEnumVariant {
                dst: Slot::new(2),
                value: Slot::new(1),
                enumeration,
                arguments: arguments.clone(),
                variant: 0,
            },
            BytecodeInstruction::ReadEnumPayload {
                dst: Slot::new(0),
                value: Slot::new(1),
                enumeration,
                arguments,
                variant: 0,
                index: 0,
            },
        ]
    };
    for instruction in instructions(1) {
        assert_eq!(
            verify_instruction(&module, &function, &instruction, None, &[]),
            Ok(())
        );
    }
    // The same concrete arguments cannot make a declaration schema executable.
    for (instruction, reason) in instructions(0).into_iter().zip([
        "enum initializer layout or payload count",
        "enum pattern variant",
        "enum pattern payload",
    ]) {
        assert_eq!(
            verify_instruction(&module, &function, &instruction, None, &[]),
            Err(BytecodeVerificationError::InvalidOperation {
                function: function.id,
                reason
            })
        );
    }
}

#[test]
fn schema_representation_cannot_appear_in_a_frame() {
    let module = BytecodeModule {
        types: vec![ValueType::Unit, ValueType::Generic],
        ..Default::default()
    };
    let function = BytecodeFunction {
        metadata: FunctionMetadata {
            return_type: ValueType::Unit,
            params: vec![ValueType::Unit],
            slots: vec![ValueType::Unit],
            ..Default::default()
        },
        ..Default::default()
    };
    assert_eq!(verify_metadata_types(&module, &function), Ok(()));
    for slot in 0..3 {
        let mut forged = function.clone();
        match slot {
            0 => forged.metadata.return_type = ValueType::Generic,
            1 => forged.metadata.params[0] = ValueType::Generic,
            _ => forged.metadata.slots[0] = ValueType::Generic,
        }
        assert_eq!(
            verify_metadata_types(&module, &forged),
            Err(BytecodeVerificationError::InvalidOperation {
                function: forged.id,
                reason: "open frame type"
            })
        );
    }
}
