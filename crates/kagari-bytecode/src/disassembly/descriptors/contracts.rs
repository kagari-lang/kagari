//! Borrowed declaration spelling and shared witness rendering for descriptors.

use crate::disassembly::{
    presentation::DisplayContext,
    resolution::{Resolution, contracts},
};
use kagari_base::identity::definition::DefinitionId;
use kagari_exec::{
    declarations::{callable::CallableImplementation, reference::ReferenceAccess},
    exec_types::{ConcreteFunctionIdentity, InterfaceTableApplication},
    native_import::callables::NativeCallableApplication,
};
use kagari_types::{
    callable::Signature,
    language::operation::NativeCallableRequirement,
    ty::{GenericBound, GenericParam, NominalTy, Ty},
};
use std::io::{self, Write};

pub(super) fn arguments(context: &DisplayContext, types: &[Ty]) -> String {
    format!(
        "[{}]",
        types
            .iter()
            .map(|ty| context.ty(ty))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

pub(super) fn instance(context: &DisplayContext, identity: &ConcreteFunctionIdentity) -> String {
    context
        .protocol_helper(identity)
        .unwrap_or_else(|| application(context, &identity.declaration, &identity.arguments))
}

pub(super) fn table_application(
    context: &DisplayContext,
    table: &InterfaceTableApplication,
) -> String {
    format!(
        "{} arguments={}",
        context.table_key(&table.key),
        arguments(context, &table.arguments)
    )
}

fn application(context: &DisplayContext, declaration: &DefinitionId, types: &[Ty]) -> String {
    format!(
        "{} arguments={}",
        context.definition(declaration),
        arguments(context, types)
    )
}

pub(super) fn nominal(context: &DisplayContext, ty: &NominalTy) -> String {
    let NominalTy {
        declaration,
        arguments: types,
        associated_types,
    } = ty;
    let bindings = associated_types.iter();
    let bindings = bindings
        .into_iter()
        .map(|(member, ty)| format!("{} = {}", context.definition(member), context.ty(ty)))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "{} arguments={} associated=[{bindings}]",
        context.definition(declaration),
        arguments(context, types)
    )
}

pub(super) fn signature(context: &DisplayContext, signature: &Signature) -> String {
    let Signature { params, result } = signature;
    format!(
        "params={} -> {}",
        arguments(context, params),
        context.ty(result)
    )
}

pub(super) fn access(access: Option<ReferenceAccess>) -> &'static str {
    match access {
        None => "none",
        Some(ReferenceAccess::Shared) => "shared",
        Some(ReferenceAccess::Mutable) => "mutable",
    }
}

pub(super) fn implementation(context: &DisplayContext, value: &CallableImplementation) -> String {
    match value {
        CallableImplementation::Required => "required".into(),
        CallableImplementation::Script => "script".into(),
        CallableImplementation::Native(binding) => {
            format!("native {}", context.definition(binding))
        }
    }
}

pub(super) fn requirement(
    context: &DisplayContext,
    required: &NativeCallableRequirement,
) -> String {
    let NativeCallableRequirement {
        receiver,
        interface,
        member,
        arguments: types,
    } = required;
    format!(
        "receiver={} interface=({}) member={} arguments={}",
        context.ty(receiver),
        nominal(context, interface),
        context.definition(member),
        arguments(context, types)
    )
}

pub(super) fn parameters(
    writer: &mut impl Write,
    context: &DisplayContext,
    prefix: &str,
    parameters: &[GenericParam],
) -> io::Result<()> {
    for (index, parameter) in parameters.iter().enumerate() {
        let GenericParam { owner, position } = parameter;
        writeln!(
            writer,
            "{prefix}parameter#{index} owner={} position={position}",
            context.binder_owner(owner)
        )?;
    }
    Ok(())
}

pub(super) fn bounds(
    writer: &mut impl Write,
    context: &DisplayContext,
    prefix: &str,
    bounds: &[GenericBound],
) -> io::Result<()> {
    for (index, bound) in bounds.iter().enumerate() {
        let GenericBound { ty, constraints } = bound;
        writeln!(
            writer,
            "{prefix}requirement#{index} type={}",
            context.ty(ty)
        )?;
        for (index, constraint) in constraints.iter().enumerate() {
            writeln!(
                writer,
                "{prefix}  constraint#{index} {}",
                nominal(context, constraint)
            )?;
        }
    }
    Ok(())
}

pub(super) fn table_reference(
    resolution: &Resolution<'_>,
    application: &InterfaceTableApplication,
) -> String {
    let (owner, slot) = resolution.interface(application);
    format!("@{owner}:interface#{slot}")
}

pub(super) fn operations(
    writer: &mut impl Write,
    context: &DisplayContext,
    resolution: &Resolution<'_>,
    prefix: &str,
    operations: &[NativeCallableApplication],
) -> io::Result<()> {
    for (index, operation) in operations.iter().enumerate() {
        write!(writer, "{prefix}operation#{index} ")?;
        contracts::selected(writer, context, resolution, operation)?;
        writeln!(writer)?;
    }
    Ok(())
}
