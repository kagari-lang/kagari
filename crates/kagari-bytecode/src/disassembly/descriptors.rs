//! Referenced Compact tables use the verified body's owner and program-global code slots.

use crate::{
    disassembly::presentation::{DisplayContext, quoted, values},
    program::{CompactFunction, CompactModule, CompactTarget, ModuleRef, TypedConstant},
    verify::VerifiedCompactProgram,
    word::{DecodedInstruction, Opcode, Operands},
};
use kagari_base::identity::ModuleIdentity;
use kagari_exec::{abi::representation::SlotBank, ids::FunctionRef};
use kagari_types::ty::Ty;
use std::{
    collections::BTreeMap,
    io::{self, Write},
    ops::Range,
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Table {
    Constant,
    Structure,
    Enumeration,
    Interface,
    HostField,
    Native,
    Static,
}

impl Table {
    fn label(self) -> &'static str {
        match self {
            Self::Constant => "const",
            Self::Structure => "struct",
            Self::Enumeration => "enum",
            Self::Interface => "interface",
            Self::HostField => "host_field",
            Self::Native => "native",
            Self::Static => "static",
        }
    }
}

fn references(instruction: &DecodedInstruction) -> [Option<(Table, u32)>; 2] {
    let reference = match (instruction.opcode, instruction.operands) {
        (
            Opcode::LoadConst | Opcode::LoadConstWide | Opcode::LoadString | Opcode::LoadStringWide,
            Operands::Index { index, .. },
        ) => (Table::Constant, index),
        (
            Opcode::LoadStaticScalar
            | Opcode::LoadStaticRef
            | Opcode::StoreStaticScalar
            | Opcode::StoreStaticRef,
            Operands::Index { index, .. },
        ) => (Table::Static, index),
        (Opcode::MakeStruct, Operands::Construct { layout, .. })
        | (
            Opcode::GetStructFieldScalar | Opcode::GetStructFieldRef,
            Operands::AggregateRead { layout, .. },
        )
        | (_, Operands::StructFieldWrite { layout, .. }) => (Table::Structure, layout),
        (Opcode::MakeEnum, Operands::Construct { layout, .. })
        | (
            Opcode::EnumTag
            | Opcode::TestEnumVariant
            | Opcode::GetEnumPayloadScalar
            | Opcode::GetEnumPayloadRef,
            Operands::AggregateRead { layout, .. },
        ) => (Table::Enumeration, layout),
        (_, Operands::MakeInterface { table, .. }) => (Table::Interface, table),
        (
            Opcode::HostGetFieldScalar
            | Opcode::HostGetFieldRef
            | Opcode::HostSetFieldScalar
            | Opcode::HostSetFieldRef,
            Operands::Field { field, .. },
        ) => (Table::HostField, field),
        (_, Operands::CallNative { import, .. }) => (Table::Native, import),
        (_, Operands::RangeBound { import, layout, .. }) => {
            return [
                Some((Table::Native, import)),
                Some((Table::Enumeration, layout)),
            ];
        }
        _ => return [None, None],
    };
    [Some(reference), None]
}

pub(super) fn write_operand_names(
    writer: &mut impl Write,
    body: &CompactFunction,
    owner: usize,
    instruction: &DecodedInstruction,
) -> io::Result<()> {
    for (table, slot) in references(instruction).into_iter().flatten() {
        write!(writer, " ; @{owner}:{}#{slot}", table.label())?;
    }
    match instruction.operands {
        Operands::CallDirect { target, .. }
        | Operands::MakeClosure { target, .. }
        | Operands::MakeFuture { target, .. } => write!(writer, " ; body=@{target}")?,
        Operands::CallInterface { contract, .. } => {
            let target = &body.interface_calls[contract as usize];
            let context = DisplayContext;
            write!(
                writer,
                " ; interface={} method_slot={}",
                context.ty(&Ty::interface(target.interface.clone())),
                target.method_slot
            )?;
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn write(
    writer: &mut impl Write,
    verified: &VerifiedCompactProgram,
    selected: Range<usize>,
) -> io::Result<()> {
    let executable = verified.program();
    let owners = executable
        .modules
        .iter()
        .enumerate()
        .map(|(index, module)| (&module.identity, index))
        .collect::<BTreeMap<_, _>>();
    let mut entries = BTreeMap::new();
    for index in selected.clone() {
        let function = FunctionRef::new(index);
        let owner = verified
            .owner_module(function)
            .expect("verified body owner")
            .index();
        for instruction in verified
            .instructions(function)
            .expect("verified body index")
        {
            for (table, slot) in references(instruction).into_iter().flatten() {
                let first = entries
                    .insert((owner, table, slot as usize), function)
                    .is_none();
                if first && table == Table::Interface {
                    let interface = verified
                        .interface_vtable(function, slot)
                        .expect("verified interface reference");
                    for target in &interface.targets {
                        if let CompactTarget::Native(import) = target {
                            entries.insert(
                                (import.owner.index(), Table::Native, import.index as usize),
                                function,
                            );
                        }
                    }
                }
            }
        }
    }
    for (index, module) in executable.modules.iter().enumerate() {
        for (slot, descriptor) in module.statics.iter().enumerate() {
            if descriptor.contract.supplier == module.identity
                && selected.contains(&descriptor.initializer.index())
            {
                entries.insert((index, Table::Static, slot), descriptor.initializer);
            }
        }
    }
    let context = DisplayContext;
    let mut current_owner = None;
    for ((owner, table, slot), function) in entries {
        let module = &executable.modules[owner];
        if current_owner != Some(owner) {
            writeln!(
                writer,
                "descriptors @{owner}: {}",
                context.module(&module.identity)
            )?;
            current_owner = Some(owner);
        }
        let reference = (owner, slot);
        match table {
            Table::Constant => {
                let TypedConstant { ty, value } = &module.constants[slot];
                write!(
                    writer,
                    "  @{owner}:const#{slot} type={} literal=",
                    context.ty(&Ty::builtin(*ty))
                )?;
                values::literal(writer, value)?;
            }
            Table::Structure => {
                let layout = verified
                    .struct_layout(function, slot as u32)
                    .expect("verified struct operand");
                values::structure(writer, &context, owner, slot, layout)?
            }
            Table::Enumeration => {
                let layout = verified
                    .enum_layout(function, slot as u32)
                    .expect("verified enum operand");
                values::enumeration(writer, &context, owner, slot, layout)?
            }
            Table::Interface => write_interface(writer, &context, verified, reference, function)?,
            Table::HostField => write_host_field(writer, &context, module, reference)?,
            Table::Native => write_native(writer, &context, module, reference)?,
            Table::Static => write_static(writer, &context, module, &owners, reference)?,
        }
    }
    Ok(())
}

fn write_interface(
    writer: &mut impl Write,
    context: &DisplayContext,
    verified: &VerifiedCompactProgram,
    (owner, slot): (usize, usize),
    function: FunctionRef,
) -> io::Result<()> {
    let table = verified
        .interface_vtable(function, slot as u32)
        .expect("verified interface reference");
    let (supplier, row) = verified.tables(ModuleRef::new(owner)).unwrap()[slot]
        .supplier
        .unwrap_or((ModuleRef::new(owner), slot));
    writeln!(
        writer,
        "  @{owner}:interface#{slot} supplier=@{}:interface#{row} trait={} for={}",
        supplier.index(),
        context.ty(&Ty::interface(table.view.clone())),
        context.ty(&table.receiver)
    )?;
    for (index, target) in table.targets.iter().enumerate() {
        write!(writer, "    method_slot={index} target=")?;
        match target {
            CompactTarget::Function(function) => writeln!(writer, "@{}", function.index())?,
            CompactTarget::Native(import) => {
                writeln!(writer, "@{}:native#{}", import.owner.index(), import.index)?
            }
        }
    }
    Ok(())
}

fn write_host_field(
    writer: &mut impl Write,
    context: &DisplayContext,
    module: &CompactModule,
    (owner, slot): (usize, usize),
) -> io::Result<()> {
    let reference = &module.host_fields[slot];
    writeln!(
        writer,
        "  @{owner}:host_field#{slot} {}::{} type={} readable={} mutable={} installation=not_checked",
        context.ty(&reference.owner),
        quoted(&reference.binding),
        context.ty(&reference.ty),
        reference.read,
        reference.write
    )
}

fn write_native(
    writer: &mut impl Write,
    context: &DisplayContext,
    module: &CompactModule,
    (owner, slot): (usize, usize),
) -> io::Result<()> {
    let import = &module.native_imports[slot];
    writeln!(
        writer,
        "  @{owner}:native#{slot} {} arguments={} binding={} receiver_access={:?} installation=not_checked",
        context.definition(&import.instance.declaration),
        context.arguments(&import.instance.arguments),
        context.definition(&import.instance.declaration),
        import.receiver_access
    )?;
    writeln!(
        writer,
        "    signature ({}) -> {}",
        context.type_list(&import.signature.params),
        context.ty(&import.signature.result)
    )
}

fn write_static(
    writer: &mut impl Write,
    context: &DisplayContext,
    module: &CompactModule,
    owners: &BTreeMap<&ModuleIdentity, usize>,
    (owner, slot): (usize, usize),
) -> io::Result<()> {
    let record = &module.statics[slot];
    let contract = &record.contract;
    let supplier = owners[&contract.supplier];
    let bank = match SlotBank::for_value(&contract.ty) {
        SlotBank::Ref => "ref",
        SlotBank::Scalar => "scalar",
    };
    writeln!(
        writer,
        "  @{owner}:static#{slot} {} name={} type={} bank={bank} visibility={} mutable={} supplier=@{supplier} {} initializer=@{} state=runtime-only",
        context.definition(&contract.declaration),
        quoted(&contract.name),
        context.ty(&contract.ty),
        values::visibility(contract.visibility),
        contract.mutable,
        context.module(&contract.supplier),
        record.initializer.index()
    )
}
