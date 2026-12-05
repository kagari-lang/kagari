//! Call-target identity and instruction-owned call contracts; never callee bodies.

use crate::{
    disassembly::{
        presentation::{DisplayContext, physical, quoted},
        resolution::{Resolution, contracts},
    },
    instruction::{CallTarget, RuntimeHelper},
    module::CallableTarget,
    program::BytecodeProgram,
};
use kagari_exec::{
    builtin_bridges::RuntimePrimitive, exec_types::GeneratedEntry, ids::FunctionRef,
};
use std::io::{self, Write};

pub(super) fn function(
    writer: &mut impl Write,
    context: &DisplayContext,
    program: &BytecodeProgram,
    module: usize,
    function: FunctionRef,
) -> io::Result<()> {
    write!(writer, "@{module}:{} ", function.index())?;
    let owner = &program.modules[module];
    let function = &owner.functions[function.index()];
    match &function.identity {
        Some(identity)
            if matches!(
                identity.generated.as_deref(),
                None | Some(
                    GeneratedEntry::RelocatedLocal { .. }
                        | GeneratedEntry::ProtocolHelper(_)
                        | GeneratedEntry::BridgeWrapper(_)
                )
            ) =>
        {
            contracts::instance(writer, context, identity)
        }
        _ => {
            write!(
                writer,
                "{}::{}",
                context.module(&owner.identity),
                quoted(&function.name)
            )
        }
    }
}

pub(super) fn target(
    writer: &mut impl Write,
    context: &DisplayContext,
    resolution: &Resolution<'_>,
    module: usize,
    target: &CallTarget,
) -> io::Result<()> {
    match target {
        CallTarget::Shared {
            module: owner,
            target,
            contract,
        } => {
            write!(writer, "shared.")?;
            match target {
                CallableTarget::Script(callee) => {
                    write!(writer, "script ")?;
                    function(writer, context, resolution.program, owner.index(), *callee)?;
                }
                CallableTarget::Native(native) => write!(
                    writer,
                    "native @{}:native#{}",
                    owner.index(),
                    native.index()
                )?,
            }
            write!(writer, " contract=")?;
            contracts::shared(writer, context, resolution, contract)
        }
        CallTarget::ModuleFunction {
            module: owner,
            function: callee,
        } => {
            write!(writer, "module_function ")?;
            function(writer, context, resolution.program, owner.index(), *callee)
        }
        CallTarget::Function(callee) => {
            write!(writer, "function ")?;
            function(writer, context, resolution.program, module, *callee)
        }
        CallTarget::InterfaceMethod {
            module: owner,
            contract,
        } => {
            write!(
                writer,
                "interface_method module=@{}, contract=",
                owner.index()
            )?;
            contracts::interface(writer, context, resolution, owner.index(), contract)
        }
        CallTarget::Native(native) => write!(writer, "native @{module}:native#{}", native.index()),
        CallTarget::Slot(register) => write!(writer, "register s{}", register.index()),
        CallTarget::ClosureRegister {
            register,
            params,
            return_type,
        } => {
            write!(
                writer,
                "closure_register s{}, physical_params=[",
                register.index()
            )?;
            for (index, param) in params.iter().enumerate() {
                if index != 0 {
                    write!(writer, ", ")?;
                }
                write!(writer, "{}", physical(*param))?;
            }
            write!(writer, "], physical_result={}", physical(*return_type))
        }
        CallTarget::RuntimePrimitive(primitive) => {
            let name = match primitive {
                RuntimePrimitive::ValuePartialCmp => "value_partial_cmp",
                RuntimePrimitive::ValueCmp => "value_cmp",
                RuntimePrimitive::ValueEq => "value_eq",
                RuntimePrimitive::ValueHash => "value_hash",
                RuntimePrimitive::ValueDebug => "value_debug",
                RuntimePrimitive::ValueDisplay => "value_display",
                RuntimePrimitive::StringPartsJoin => "string_parts_join",
                RuntimePrimitive::Assert => "assert",
            };
            write!(writer, "runtime_primitive.{name}")
        }
        CallTarget::RuntimeHelper(RuntimeHelper::DynamicCall) => {
            write!(writer, "runtime_helper.dynamic_call")
        }
    }
}
