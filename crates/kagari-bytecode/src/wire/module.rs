//! Compact module framing; executable declarations and layouts use their owner codecs.

use super::{
    Error,
    bounds::{Bounds, MAX_SHORT_TABLE, limit},
    check_cancel,
    io::{Input, Output},
};
use crate::program::{CompactModule, CompactProgram, CompactVTable};
use kagari_base::{
    cancellation::CancellationToken,
    identity::wire::{DefinitionDecoding, DefinitionEncoding, PortableDefinitionRef},
};
use kagari_exec::{
    declarations::{host::HostFieldRef, wire::declarations::TypeDeclarationRecord},
    decode_limits::{MAX_NESTED_RECORDS, MAX_TABLE_RECORDS},
    exec_types::{
        ModuleContract,
        wire::module::{InterfaceTableApplicationRecord, ModuleContractRecord},
    },
    layout::wire::{EnumLayoutRecord, StructLayoutRecord},
    native_import::wire::NativeImportRecord,
    statics::wire::StaticDescriptorRecord,
};
use kagari_types::variant::MAX_VARIANT_LABELS;

pub(super) fn measure(
    program: &CompactProgram,
    bounds: &mut Bounds,
    cancel: &CancellationToken,
) -> Result<(), Error> {
    for value in &program.modules {
        check_cancel(cancel)?;
        for (count, max, name) in [
            (value.dependencies.len(), bounds.modules, "dependencies"),
            (
                value.external_types.len(),
                MAX_TABLE_RECORDS,
                "external types",
            ),
            (value.structures.len(), MAX_SHORT_TABLE, "structures"),
            (value.enumerations.len(), MAX_SHORT_TABLE, "enumerations"),
            (value.constants.len(), MAX_TABLE_RECORDS, "constants"),
            (value.statics.len(), MAX_SHORT_TABLE, "statics"),
            (value.vtables.len(), MAX_SHORT_TABLE, "vtables"),
            (
                value.native_imports.len(),
                MAX_SHORT_TABLE,
                "native imports",
            ),
            (value.host_fields.len(), MAX_SHORT_TABLE, "host fields"),
        ] {
            bounds.records(count, max, name)?;
        }
        for table in &value.vtables {
            check_cancel(cancel)?;
            bounds.records(table.targets.len(), MAX_NESTED_RECORDS, "vtable targets")?;
        }
        for layout in &value.structures {
            check_cancel(cancel)?;
            limit(
                layout.arguments.len(),
                MAX_NESTED_RECORDS,
                "structure arguments",
            )?;
            limit(layout.fields.len(), MAX_NESTED_RECORDS, "structure fields")?;
        }
        for layout in &value.enumerations {
            check_cancel(cancel)?;
            limit(layout.arguments.len(), MAX_NESTED_RECORDS, "enum arguments")?;
            limit(layout.variants.len(), MAX_NESTED_RECORDS, "enum variants")?;
            for variant in &layout.variants {
                check_cancel(cancel)?;
                limit(
                    variant.payload.len(),
                    MAX_NESTED_RECORDS,
                    "enum variant payload",
                )?;
                if let Some(labels) = variant.shape.labels() {
                    limit(labels.len(), MAX_VARIANT_LABELS, "enum variant labels")?;
                }
            }
        }
    }
    Ok(())
}

pub(super) fn encode(
    value: &CompactModule,
    definitions: &DefinitionEncoding,
    out: &mut Output<'_>,
) -> Result<(), Error> {
    let cancel = out.cancel;
    out.record(&value.identity)?;
    out.records(&value.dependencies, Output::record)?;
    if !out.is_packed() {
        out.record(&ModuleContractRecord::encode(
            &value.contract,
            definitions,
            cancel,
        )?)?;
    }
    out.records(&value.external_types, |out, value| {
        out.record(&TypeDeclarationRecord::encode(value, definitions, cancel)?)
    })?;
    // Preflight bounds layout lists, including the variant payloads and labels.
    out.records(&value.structures, |out, value| {
        out.record(&StructLayoutRecord::encode(value, definitions, cancel)?)
    })?;
    out.records(&value.enumerations, |out, value| {
        out.record(&EnumLayoutRecord::encode(value, definitions, cancel)?)
    })?;
    out.records(&value.constants, Output::record)?;
    out.records(&value.statics, |out, value| {
        out.record(&StaticDescriptorRecord::encode(value, definitions, cancel)?)
    })?;
    out.records(&value.vtables, |out, value| {
        out.record(&InterfaceTableApplicationRecord::encode(
            &value.application,
            definitions,
            cancel,
        )?)?;
        out.records(&value.targets, Output::record)
    })?;
    out.records(&value.native_imports, |out, value| {
        out.record(&NativeImportRecord::encode(value, definitions, cancel)?)
    })?;
    out.records(&value.host_fields, |out, value| {
        out.record(&definitions.reference(value.field())?)
    })
}

pub(super) fn decode(
    definitions: &DefinitionDecoding,
    input: &mut Input<'_, '_>,
    bounds: &mut Bounds,
) -> Result<CompactModule, Error> {
    decode_with_contract(definitions, input, bounds, None)
}

pub(super) fn decode_with_contract(
    definitions: &DefinitionDecoding,
    input: &mut Input<'_, '_>,
    bounds: &mut Bounds,
    contract: Option<ModuleContract>,
) -> Result<CompactModule, Error> {
    let cancel = input.cancel;
    let value = CompactModule {
        identity: input.record()?,
        dependencies: input.records(bounds, bounds.modules, "dependencies", Input::record)?,
        contract: match contract {
            Some(value) => value,
            None => input
                .record::<ModuleContractRecord>()?
                .decode(definitions, cancel)?,
        },
        external_types: input.records(bounds, MAX_TABLE_RECORDS, "external types", |input| {
            Ok(input
                .record::<TypeDeclarationRecord>()?
                .decode(definitions, cancel)?)
        })?,
        structures: input.records(bounds, MAX_SHORT_TABLE, "structures", |input| {
            Ok(input
                .record::<StructLayoutRecord>()?
                .decode(definitions, cancel)?)
        })?,
        enumerations: input.records(bounds, MAX_SHORT_TABLE, "enumerations", |input| {
            Ok(input
                .record::<EnumLayoutRecord>()?
                .decode(definitions, cancel)?)
        })?,
        constants: input.records(bounds, MAX_TABLE_RECORDS, "constants", Input::record)?,
        statics: input.records(bounds, MAX_SHORT_TABLE, "statics", |input| {
            Ok(input
                .record::<StaticDescriptorRecord<_>>()?
                .decode(definitions, cancel)?)
        })?,
        vtables: {
            let count = input.count(bounds, MAX_SHORT_TABLE, "vtables")?;
            let mut tables = Vec::new();
            for _ in 0..count {
                let application = input
                    .record::<InterfaceTableApplicationRecord>()?
                    .decode(definitions, cancel)?;
                let targets =
                    input.records(bounds, MAX_NESTED_RECORDS, "vtable targets", Input::record)?;
                tables.push(CompactVTable {
                    application,
                    targets,
                });
            }
            tables
        },
        native_imports: input.records(bounds, MAX_SHORT_TABLE, "native imports", |input| {
            Ok(input
                .record::<NativeImportRecord>()?
                .decode(definitions, cancel)?)
        })?,
        host_fields: input.records(bounds, MAX_SHORT_TABLE, "host fields", |input| {
            let id = definitions.resolve(input.record::<PortableDefinitionRef>()?)?;
            Ok(HostFieldRef::new(id)?)
        })?,
    };
    bounds.module(&value, cancel)?;
    Ok(value)
}
