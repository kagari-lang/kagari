//! Referenced Compact tables use the verified body's owner and program-global code slots.

use crate::{
    compact::{
        program::{CompactFunction, CompactModule, CompactTarget, SlotBank, TypedConstant},
        verify::VerifiedCompactProgram,
        word::{DecodedInstruction, Opcode, Operands},
    },
    disassembly::presentation::{DisplayContext, quoted, values},
};
use kagari_base::identity::ModuleIdentity;
use kagari_exec::ids::FunctionRef;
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
        (Opcode::MakeEnum | Opcode::MakeResultErr, Operands::Construct { layout, .. })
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
        (_, Operands::CallNative { import, .. } | Operands::ResultOrigin { import, .. }) => {
            (Table::Native, import)
        }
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
                    let (interface, _) = verified
                        .interface_vtable(function, slot)
                        .expect("verified interface reference");
                    let supplier = owners[interface.application.key.module()];
                    for target in &interface.targets {
                        if let CompactTarget::Native(import) = target {
                            entries
                                .insert((supplier, Table::Native, usize::from(*import)), function);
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
                values::structure(writer, &context, owner, slot, &module.structures[slot])?
            }
            Table::Enumeration => {
                values::enumeration(writer, &context, owner, slot, &module.enumerations[slot])?
            }
            Table::Interface => {
                write_interface(writer, &context, verified, &owners, reference, function)?
            }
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
    owners: &BTreeMap<&ModuleIdentity, usize>,
    (owner, slot): (usize, usize),
    function: FunctionRef,
) -> io::Result<()> {
    let (table, template) = verified
        .interface_vtable(function, slot as u32)
        .expect("verified interface reference");
    let supplier = owners[table.application.key.module()];
    writeln!(
        writer,
        "  @{owner}:interface#{slot} {} arguments={} supplier=@{supplier} trait={} for={}",
        context.table_key(&table.application.key),
        context.arguments(&table.application.arguments),
        context.ty(&template.trait_type),
        context.ty(&template.for_type)
    )?;
    for (index, target) in table.targets.iter().enumerate() {
        write!(writer, "    method_slot={index} target=")?;
        match target {
            CompactTarget::Function(function) => writeln!(writer, "@{}", function.index())?,
            CompactTarget::Native(import) => writeln!(writer, "@{supplier}:native#{import}")?,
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
    let schema = module
        .external_types
        .iter()
        .find(|schema| &schema.declaration == reference.owner())
        .expect("verified external Host schema");
    let field = reference
        .resolve(schema)
        .expect("verified field membership");
    let policy = field.host_policy.expect("verified Host field policy");
    writeln!(
        writer,
        "  @{owner}:host_field#{slot} {} type={} visibility={} readable={} mutable={}",
        context.definition(reference.field()),
        context.ty(&field.ty),
        values::visibility(field.visibility),
        policy.readable,
        field.mutable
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
        context.definition(&import.binding),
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
