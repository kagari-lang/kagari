//! Physical argument sources from sealed call sites; callee layouts own placement.
#[cfg(feature = "execution-diagnostics")]
use crate::diagnostics::{self, Event};

use crate::module::execution::{
    ExecutionModule, instruction::ExecutionInstruction, layout::Location,
    managed::ManagedOperation, tail::TailCall,
};
use kagari_bytecode::{
    instruction::{BytecodeInstruction, CallTarget, Slot},
    module::CallableTarget,
    program::{BytecodeProgram, ModuleRef},
};
use kagari_exec::{
    abi::representation::ValueType, call_contracts::interface::InterfaceCallContract,
};
use kagari_types::ty::Ty;

#[derive(Debug)]
pub(crate) struct PreparedCall {
    pub pc: usize,
    pub target: PreparedCallTarget,
    pub arguments: Box<[Location]>,
    pub destination: Option<Location>,
}

#[derive(Debug)]
pub(crate) enum PreparedCallTarget {
    Static {
        module: ModuleRef,
        target: CallableTarget,
    },
    Interface {
        closed: bool,
        receiver: Option<Slot>,
    },
    Closure(Box<PreparedClosureCall>),
}

/// The physical call contract; the closure retains its own checked provenance.
#[derive(Debug)]
pub(crate) struct PreparedClosureCall {
    pub register: Slot,
    pub params: Box<[ValueType]>,
    pub result: ValueType,
}

impl ExecutionModule {
    /// Physical slots refer to the containing verified program. Runtime linking
    /// binds ordinary routes once; activation selects their current implementation.
    pub(crate) fn prepare_calls(&mut self, slot: ModuleRef, program: &BytecodeProgram) {
        let module = &program.modules[slot.index()];
        for (prepared, function) in self.functions.iter_mut().zip(&module.functions) {
            let mut calls = Vec::new();
            let mut tails = Vec::new();
            for (pc, instruction) in function.instructions.iter().enumerate() {
                let BytecodeInstruction::Call { dst, callee, args } = instruction else {
                    continue;
                };
                let target = match *callee {
                    CallTarget::Function(function) => PreparedCallTarget::Static {
                        module: slot,
                        target: CallableTarget::Script(function),
                    },
                    CallTarget::ModuleFunction { module, function } => PreparedCallTarget::Static {
                        module,
                        target: CallableTarget::Script(function),
                    },
                    CallTarget::Native(import) => PreparedCallTarget::Static {
                        module: slot,
                        target: CallableTarget::Native(import),
                    },
                    CallTarget::InterfaceMethod {
                        module,
                        ref contract,
                    } => {
                        let owner = &program.modules[module.index()];
                        let signature = contract
                            .signature_in(
                                &owner.identity,
                                &owner.public_items,
                                &owner.trait_contracts,
                                &Default::default(),
                            )
                            .expect("verified interface signature");
                        let closed = closed_interface_contract(contract);
                        prepared.has_call_contracts = true;
                        PreparedCallTarget::Interface {
                            closed,
                            receiver: signature
                                .has_receiver
                                .then(|| *args.first().expect("verified interface receiver")),
                        }
                    }
                    CallTarget::ClosureRegister {
                        register,
                        ref params,
                        return_type,
                    } => PreparedCallTarget::Closure(Box::new(PreparedClosureCall {
                        register,
                        params: params.clone().into_boxed_slice(),
                        result: return_type,
                    })),
                    _ => continue,
                };
                prepared.has_call_contracts |= matches!(target, PreparedCallTarget::Static { .. });
                let arguments: Box<[Location]> = args
                    .iter()
                    .map(|register| {
                        prepared
                            .frame
                            .slot_layout
                            .location(register.index())
                            .expect("sealed caller operand")
                    })
                    .collect();
                let destination = dst.map(|register| {
                    prepared
                        .frame
                        .slot_layout
                        .location(register.index())
                        .expect("sealed return operand")
                });
                #[cfg(feature = "execution-diagnostics")]
                diagnostics::record(Event::CallDescriptor);
                let operation = if function.metadata.self_tail_calls.binary_search(&pc).is_ok() {
                    let index = tails.len();
                    tails.push(TailCall::prepare(calls.len(), &arguments, &prepared.frame));
                    ManagedOperation::SelfTailCall { index }
                } else {
                    ManagedOperation::Call { index: calls.len() }
                };
                prepared.instructions[pc] = ExecutionInstruction::managed(operation);
                calls.push(PreparedCall {
                    pc,
                    target,
                    arguments,
                    destination,
                });
            }
            prepared.calls = calls.into_boxed_slice();
            prepared.self_tail_calls = tails.into_boxed_slice();
        }
    }
}

/// The verifier already proved each witness. This classifies lexical environment
/// dependence only; it never selects another implementation or infers a type.
fn closed_interface_contract(contract: &InterfaceCallContract) -> bool {
    contract.receiver.is_none()
        && Ty::interface(contract.interface.clone()).is_concrete()
        && contract.arguments.iter().all(Ty::is_concrete)
}
