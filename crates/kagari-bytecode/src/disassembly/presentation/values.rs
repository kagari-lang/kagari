//! Source-free rendering shared by the instruction and descriptor listings.

use crate::{
    disassembly::presentation::{DisplayContext, quoted},
    instruction::ConstantOperand,
};
use kagari_exec::layout::{EnumLayout, EnumVariantLayout, StructFieldLayout, StructLayout};
use kagari_types::visibility::Visibility;
use std::io::{self, Write};

pub(in crate::disassembly) fn literal(
    writer: &mut impl Write,
    value: &ConstantOperand,
) -> io::Result<()> {
    match value {
        ConstantOperand::Unit => writeln!(writer, "unit ()"),
        ConstantOperand::Bool(value) => writeln!(writer, "bool {value}"),
        ConstantOperand::I32(value) => writeln!(writer, "i32 {value}"),
        ConstantOperand::I64(value) => writeln!(writer, "i64 {value}"),
        ConstantOperand::U64(value) => writeln!(writer, "u64 {value}"),
        ConstantOperand::F32(value) => {
            writeln!(writer, "f32 {value} bits=0x{:08x}", value.to_bits())
        }
        ConstantOperand::F64(value) => {
            writeln!(writer, "f64 {value} bits=0x{:016x}", value.to_bits())
        }
        ConstantOperand::Str(value) => writeln!(writer, "str {}", quoted(value)),
        ConstantOperand::Char(value) => {
            writeln!(writer, "char '{value}'", value = value.escape_debug())
        }
    }
}

pub(in crate::disassembly) fn structure(
    writer: &mut impl Write,
    context: &DisplayContext,
    owner: usize,
    slot: usize,
    layout: &StructLayout,
) -> io::Result<()> {
    let StructLayout {
        declaration,
        arguments: types,
        fields,
    } = layout;
    writeln!(
        writer,
        "  @{owner}:struct#{slot} {} arguments={}",
        context.definition(declaration),
        context.arguments(types)
    )?;
    for (index, field) in fields.iter().enumerate() {
        let StructFieldLayout {
            visibility: access,
            declaration,
            name,
            ty,
            mutable,
        } = field;
        writeln!(
            writer,
            "    field#{index} {} name={} type={} visibility={} mutable={}",
            context.definition(declaration),
            quoted(name),
            context.ty(ty),
            visibility(*access),
            mutable
        )?;
    }
    Ok(())
}

pub(in crate::disassembly) fn enumeration(
    writer: &mut impl Write,
    context: &DisplayContext,
    owner: usize,
    slot: usize,
    layout: &EnumLayout,
) -> io::Result<()> {
    let EnumLayout {
        declaration,
        arguments: types,
        variants,
    } = layout;
    writeln!(
        writer,
        "  @{owner}:enum#{slot} {} arguments={}",
        context.definition(declaration),
        context.arguments(types)
    )?;
    for (index, variant) in variants.iter().enumerate() {
        let EnumVariantLayout {
            reports_failure,
            shape,
            declaration,
            payload,
        } = variant;
        writeln!(
            writer,
            "    variant#{index} {} reports_failure={reports_failure}",
            context.definition(declaration)
        )?;
        for (field, ty) in payload.iter().enumerate() {
            write!(writer, "      payload#{field}")?;
            if let Some(labels) = shape.labels() {
                write!(writer, " name={}", quoted(&labels[field]))?;
            }
            writeln!(writer, " type={}", context.ty(ty))?;
        }
    }
    Ok(())
}

pub(in crate::disassembly) fn visibility(value: Visibility) -> &'static str {
    match value {
        Visibility::Private => "private",
        Visibility::PublicSuper => "pub(super)",
        Visibility::Public => "pub",
        Visibility::PublicCrate => "pub(crate)",
    }
}
