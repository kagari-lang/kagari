//! Compact function framing, slot records and raw architectural words.

mod packed;

use super::{
    Error,
    bounds::{Bounds, MAX_SHORT_TABLE, function_metadata, limit},
    check_cancel,
    io::{Input, Output},
};
use crate::{
    program::{CompactFunction, CompactProgram, FuncDebugInfo, SwitchTable},
    word::{CompactOp, MAX_BANK, MAX_INTERFACE_CONTRACT},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        references::DefinitionReferenceError,
        wire::{DefinitionDecoding, DefinitionEncoding},
    },
};
use kagari_exec::{
    abi::representation::SlotType,
    call_contracts::wire::InterfaceCallContractRecord,
    declarations::wire::native::SignatureRecord,
    decode_limits::{MAX_NESTED_RECORDS, MAX_TABLE_RECORDS},
    exec_types::wire::module::ConcreteFunctionIdentityRecord,
    source::manifest::SourceManifest,
    type_wire::WireType,
};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
enum SlotRecord {
    Value(WireType),
    Cell(WireType),
}

impl SlotRecord {
    fn encode(
        value: &SlotType,
        definitions: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, Error> {
        let ty = WireType::encode(value.semantic_type(), definitions, cancel)
            .map_err(DefinitionReferenceError::from)?;
        Ok(match value {
            SlotType::Value(_) => Self::Value(ty),
            SlotType::Cell(_) => Self::Cell(ty),
        })
    }

    fn decode(
        self,
        definitions: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<SlotType, Error> {
        let convert = |ty: WireType| {
            ty.decode(definitions, cancel)
                .map_err(DefinitionReferenceError::from)
        };
        Ok(match self {
            Self::Value(ty) => SlotType::Value(convert(ty)?),
            Self::Cell(ty) => SlotType::Cell(convert(ty)?),
        })
    }
}

pub(super) fn measure(
    program: &CompactProgram,
    bounds: &mut Bounds,
    cancel: &CancellationToken,
) -> Result<(), Error> {
    for value in &program.functions {
        check_cancel(cancel)?;
        bounds.words(value.words.len())?;
        limit(
            value.signature.params.len(),
            MAX_NESTED_RECORDS,
            "signature parameters",
        )?;
        bounds.records(
            value.refs.len(),
            MAX_BANK - usize::from(value.max_out_refs),
            "ref bank",
        )?;
        bounds.records(
            value.scalars.len(),
            MAX_BANK - usize::from(value.max_out_scalars),
            "scalar bank",
        )?;
        bounds.records(value.switches.len(), MAX_SHORT_TABLE, "switches")?;
        bounds.records(
            value.interface_calls.len(),
            MAX_INTERFACE_CONTRACT as usize + 1,
            "interface call contracts",
        )?;
        for call in &value.interface_calls {
            check_cancel(cancel)?;
            limit(
                call.normalizations.len(),
                MAX_NESTED_RECORDS,
                "interface call normalizations",
            )?;
            limit(
                call.operations.len(),
                MAX_NESTED_RECORDS,
                "interface call operations",
            )?;
            limit(
                call.constructions.len(),
                MAX_NESTED_RECORDS,
                "interface call constructions",
            )?;
        }
        bounds.records(value.debug.origins.len(), value.words.len(), "origins")?;
        bounds.records(value.debug.locals.len(), MAX_TABLE_RECORDS, "debug locals")?;
        for table in &value.switches {
            check_cancel(cancel)?;
            bounds.records(table.cases.len(), MAX_TABLE_RECORDS, "switch cases")?;
        }
    }
    Ok(())
}

pub(super) fn encode(
    value: &CompactFunction,
    definitions: &DefinitionEncoding,
    out: &mut Output<'_>,
) -> Result<(), Error> {
    let cancel = out.cancel;
    out.record(&(value.words.len() as u32))?;
    for word in &value.words {
        out.bytes(&word.to_le_bytes())?;
    }
    out.record(&ConcreteFunctionIdentityRecord::encode(
        &value.identity,
        definitions,
        cancel,
    )?)?;
    out.record(&SignatureRecord::encode(
        &value.signature,
        definitions,
        cancel,
    )?)?;
    out.record(&(value.max_out_refs, value.max_out_scalars, value.is_async))?;
    for bank in [&value.refs, &value.scalars] {
        if out.is_packed() {
            packed::encode_slots(bank, definitions, out)?;
        } else {
            out.records(bank, |out, value| {
                out.record(&SlotRecord::encode(value, definitions, cancel)?)
            })?;
        }
    }
    out.records(&value.switches, |out, table| {
        out.record(&table.default)?;
        out.records(&table.cases, Output::record)
    })?;
    out.records(&value.interface_calls, |out, call| {
        out.record(&InterfaceCallContractRecord::encode(
            call,
            definitions,
            cancel,
        )?)
    })?;
    if out.is_packed() {
        packed::encode_origins(&value.debug.origins, out)?;
    } else {
        out.records(&value.debug.origins, Output::record)?;
    }
    out.records(&value.debug.locals, Output::record)
}

pub(super) fn decode(
    definitions: &DefinitionDecoding,
    input: &mut Input<'_, '_>,
    bounds: &mut Bounds,
    manifest: Option<&SourceManifest>,
) -> Result<CompactFunction, Error> {
    let cancel = input.cancel;
    let value = decode_local(definitions, input, bounds)?;
    function_metadata(&value, manifest, cancel)?;
    Ok(value)
}

pub(super) fn decode_local(
    definitions: &DefinitionDecoding,
    input: &mut Input<'_, '_>,
    bounds: &mut Bounds,
) -> Result<CompactFunction, Error> {
    let cancel = input.cancel;
    let count = input.record::<u32>()? as usize;
    bounds.words(count)?;
    let bytes = input.bytes(count * 4)?;
    let mut words = Vec::with_capacity(count);
    for chunk in bytes.chunks(4096) {
        check_cancel(cancel)?;
        words.extend(
            chunk
                .as_chunks::<4>()
                .0
                .iter()
                .copied()
                .map(CompactOp::from_le_bytes),
        );
    }
    let identity = input
        .record::<ConcreteFunctionIdentityRecord>()?
        .decode(definitions, cancel)?;
    let signature = input
        .record::<SignatureRecord>()?
        .decode(definitions, cancel)?;
    let (max_out_refs, max_out_scalars, is_async): (u16, u16, bool) = input.record()?;
    let mut slots = |max_out: u16| {
        if input.is_packed() {
            return packed::decode_slots(input, definitions, bounds, max_out);
        }
        input.records(
            bounds,
            MAX_BANK - usize::from(max_out),
            "slot bank",
            |input| input.record::<SlotRecord>()?.decode(definitions, cancel),
        )
    };
    let refs = slots(max_out_refs)?;
    let scalars = slots(max_out_scalars)?;
    let switch_count = input.count(bounds, MAX_SHORT_TABLE, "switches")?;
    let mut switches = Vec::new();
    for _ in 0..switch_count {
        let default = input.record()?;
        let cases = input.records(bounds, MAX_TABLE_RECORDS, "switch cases", Input::record)?;
        switches.push(SwitchTable { cases, default });
    }
    let interface_calls = input.records(
        bounds,
        MAX_INTERFACE_CONTRACT as usize + 1,
        "interface call contracts",
        |input| {
            Ok(input
                .record::<InterfaceCallContractRecord>()?
                .decode(definitions, cancel)?)
        },
    )?;
    let origins = if input.is_packed() {
        packed::decode_origins(input, bounds, count)?
    } else {
        input.records(bounds, count, "origins", Input::record)?
    };
    let locals = input.records(bounds, MAX_TABLE_RECORDS, "debug locals", Input::record)?;
    let value = CompactFunction {
        identity,
        signature,
        refs,
        scalars,
        max_out_refs,
        max_out_scalars,
        is_async,
        words,
        switches,
        interface_calls,
        debug: FuncDebugInfo { origins, locals },
    };
    Ok(value)
}
