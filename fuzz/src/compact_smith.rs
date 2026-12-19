//! Small, independent Compact controls, with no source compiler.

use std::{fs, io, path::Path};

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_bytecode::{
    program::{CompactFunction, CompactModule, CompactProgram, ModuleRef, contract::BodyRole},
    wire,
    word::{Opcode, Operands, encode},
};
use kagari_exec::{
    abi::representation::SlotType, exec_types::ConcreteFunctionIdentity, ids::FunctionRef,
};
use kagari_types::{callable::Signature, scalar::BuiltinType, ty::Ty, visibility::Visibility};
use serde_json::{Value, json};

use crate::execution::{Outcome, check_compact};

#[derive(Clone, Copy)]
pub enum Control {
    Callable,
    Library,
    InvalidReturn,
    Loop,
}

pub fn control(case: Control, value: i32) -> Vec<u8> {
    let identity = ModuleIdentity::single_file("verification");
    let owner = DefinitionId::root(identity.clone()).unwrap();
    let declaration = owner.child(DefinitionKind::Function, "sample", 0).unwrap();
    let module = CompactModule {
        identity,
        realization_of: None,
        dependencies: vec![],
        layouts: vec![],
        interfaces: vec![],
        exports: vec![],
        structures: vec![],
        enumerations: vec![],
        constants: vec![],
        statics: vec![],
        vtables: vec![],
        native_imports: vec![],
        host_fields: vec![],
    };
    let int = Ty::builtin(BuiltinType::I32);
    let mut words = Vec::new();
    let mut emit = |opcode, operands| {
        words.extend_from_slice(encode(opcode, operands).unwrap().as_words());
    };
    emit(Opcode::LoadImmI, Operands::Imm { dst: 0, imm: value });
    if matches!(case, Control::Loop) {
        emit(Opcode::JumpBack, Operands::Jump { offset: -1 });
    } else {
        let slot = u32::from(matches!(case, Control::InvalidReturn));
        emit(Opcode::ReturnScalar, Operands::A { a: slot });
    }
    let function = CompactFunction {
        identity: ConcreteFunctionIdentity {
            declaration,
            arguments: vec![],
            generated: None,
        },
        signature: Signature {
            params: vec![],
            result: int.clone(),
        },
        refs: vec![],
        scalars: vec![SlotType::Value(int)],
        max_out_refs: 0,
        max_out_scalars: 0,
        role: BodyRole::Ordinary,
        access: Visibility::Public,
        words,
        switches: vec![],
        interface_calls: vec![],
        debug: Default::default(),
    };
    let program = CompactProgram {
        root: ModuleRef::new(0),
        modules: vec![module],
        functions: vec![function],
        source_manifest: None,
        overflow: Default::default(),
        entry: (!matches!(case, Control::Library)).then(|| FunctionRef::new(0)),
        reflection: None,
        reload: None,
    };
    wire::encode(&program, &CancellationToken::default()).expect("encode independent control")
}

/// Exercise the same independent controls in standalone and combined builds.
pub fn check_controls(root: Option<&Path>, mut emit: impl FnMut(Value)) -> io::Result<()> {
    if let Some(dir) = root {
        fs::create_dir_all(dir)?;
    }
    for (name, case) in [
        ("callable", Control::Callable),
        ("library", Control::Library),
        ("invalid-return", Control::InvalidReturn),
        ("loop", Control::Loop),
    ] {
        let data = control(case, 42);
        if let Some(dir) = root {
            fs::write(dir.join(name), &data)?;
        }
        let mut events = Vec::new();
        let result = check_compact(&data, |item| {
            emit(item.clone());
            events.push(item);
        });
        let reached = |stage, status, route| {
            events.iter().any(|item| {
                item["stage"] == stage && item["status"] == status && item["route"] == route
            })
        };
        match case {
            Control::Callable => {
                let vm = result.unwrap();
                assert_eq!(vm.outcome, Outcome::Return(json!({"i32": 42})));
                assert!(
                    vm.events["vm"].as_u64().unwrap() > 0,
                    "VERIFY controls callable-vm"
                );
                assert!(
                    reached("execute", "completed", "jit")
                        && events.iter().any(|event| {
                            event["route"] == "jit"
                                && event["detail"]["first_entry"] == "Some(Jit)"
                                && event["detail"]["vm"] == 0
                        }),
                    "VERIFY controls callable-jit"
                );
            }
            Control::Library => {
                assert!(
                    result.is_none() && reached("entry", "entryless", "vm"),
                    "VERIFY controls library-entry"
                );
            }
            Control::InvalidReturn => {
                assert!(
                    result.is_none()
                        && events.iter().any(|item| {
                            item["stage"] == "verify"
                                && item["status"] == "rejected"
                                && item["detail"].as_str().is_some_and(|message| {
                                    message.contains("V-WORD")
                                        && message.contains("local register index")
                                })
                        }),
                    "VERIFY controls invalid-return"
                );
            }
            Control::Loop => {
                assert!(
                    result.unwrap().outcome.cancelled(),
                    "VERIFY controls loop-cancellation"
                );
            }
        }
    }
    Ok(())
}
