//! Legacy module-slot presentation.

use crate::disassembly::{
    presentation::{DisplayContext, physical, quoted, values::visibility},
    resolution::Resolution,
};
use kagari_exec::{
    abi::representation::semantic_representation, ids::FunctionRef, statics::StaticDescriptor,
};
use std::io::{self, Write};

pub(super) fn static_slot(
    writer: &mut impl Write,
    context: &DisplayContext,
    resolution: &Resolution<'_>,
    owner: usize,
    slot: usize,
    record: &StaticDescriptor<FunctionRef>,
) -> io::Result<()> {
    let contract = &record.contract;
    let supplier = resolution.module(&contract.supplier);
    writeln!(
        writer,
        "  @{owner}:slot#{slot} {} name={} type={} physical={} visibility={} mutable={} supplier=@{supplier} {} initializer=@{supplier}:{} state=runtime-only",
        context.definition(&contract.declaration),
        quoted(&contract.name),
        context.ty(&contract.ty),
        physical(semantic_representation(&contract.ty)),
        visibility(contract.visibility),
        contract.mutable,
        context.module(&contract.supplier),
        record.initializer.index(),
    )
}
