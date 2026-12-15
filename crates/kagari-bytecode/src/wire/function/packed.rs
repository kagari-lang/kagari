//! Delivery-only function tables. The dense fingerprint retains expanded slots
//! and absolute program counters and source positions.

use super::SlotRecord;
use crate::{
    program::{Origin, PcOrigin},
    wire::{
        Error,
        bounds::Bounds,
        check_cancel,
        io::{Input, Output},
    },
    word::MAX_BANK,
};
use kagari_base::identity::wire::{DefinitionDecoding, DefinitionEncoding};
use kagari_exec::abi::representation::SlotType;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use serde::{Deserialize, Serialize};

// Only constant-size types may repeat. Repeating an arbitrary nested type could
// multiply later type walks even if the decoded type itself shares storage.
#[derive(Serialize, Deserialize)]
enum Slots {
    Values(BuiltinType, u32),
    Cells(BuiltinType, u32),
    Other(SlotRecord),
}

pub(super) fn encode_slots(
    mut slots: &[SlotType],
    definitions: &DefinitionEncoding,
    out: &mut Output<'_>,
) -> Result<(), Error> {
    out.record(&(slots.len() as u32))?;
    while let Some(first) = slots.first() {
        if let TyKind::Builtin(ty) = first.semantic_type().kind() {
            let mut count = 1;
            while slots.get(count) == Some(first) {
                check_cancel(out.cancel)?;
                count += 1;
            }
            out.record(&match first {
                SlotType::Value(_) => Slots::Values(*ty, count as u32),
                SlotType::Cell(_) => Slots::Cells(*ty, count as u32),
            })?;
            slots = &slots[count..];
        } else {
            out.record(&Slots::Other(SlotRecord::encode(
                first,
                definitions,
                out.cancel,
            )?))?;
            slots = &slots[1..];
        }
    }
    Ok(())
}

pub(super) fn decode_slots(
    input: &mut Input<'_, '_>,
    definitions: &DefinitionDecoding,
    bounds: &mut Bounds,
    max_out: u16,
) -> Result<Vec<SlotType>, Error> {
    let count = input.count(bounds, MAX_BANK - usize::from(max_out), "slot bank")?;
    let mut slots = Vec::new();
    while slots.len() < count {
        let (slot, run) = match input.record::<Slots>()? {
            Slots::Values(ty, run) => (SlotType::Value(Ty::builtin(ty)), run as usize),
            Slots::Cells(ty, run) => (SlotType::Cell(Ty::builtin(ty)), run as usize),
            Slots::Other(value) => {
                let slot = value.decode(definitions, input.cancel)?;
                if matches!(slot.semantic_type().kind(), TyKind::Builtin(_)) {
                    return Err(Error::Invalid("noncanonical builtin slot"));
                }
                slots.push(slot);
                continue;
            }
        };
        if run == 0 || run > count - slots.len() {
            return Err(Error::Invalid("slot run length"));
        }
        if slots.last() == Some(&slot) {
            return Err(Error::Invalid("split slot run"));
        }
        slots.resize(slots.len() + run, slot);
    }
    Ok(slots)
}

#[derive(Serialize, Deserialize)]
enum Location {
    Synthetic,
    Source { file: u32, delta: i64, len: u32 },
}

pub(super) fn encode_origins(origins: &[PcOrigin], out: &mut Output<'_>) -> Result<(), Error> {
    let mut pc = 0;
    let mut start = 0;
    out.records(origins, |out, entry| {
        let step = entry
            .pc
            .checked_sub(pc)
            .ok_or(Error::Invalid("origin PC order"))?;
        pc = entry.pc;
        let location = match &entry.origin {
            Origin::Synthetic => Location::Synthetic,
            Origin::Source { file, span } => {
                let delta = i64::from(span.start) - i64::from(start);
                start = span.start;
                let len = span
                    .end
                    .checked_sub(start)
                    .ok_or(Error::Invalid("origin span"))?;
                Location::Source {
                    file: *file,
                    delta,
                    len,
                }
            }
        };
        out.record(&(step, location))
    })
}

pub(super) fn decode_origins(
    input: &mut Input<'_, '_>,
    bounds: &mut Bounds,
    words: usize,
) -> Result<Vec<PcOrigin>, Error> {
    let mut pc = 0u32;
    let mut start = 0u32;
    input.records(bounds, words, "origins", |input| {
        let (step, location): (u32, Location) = input.record()?;
        pc = pc.checked_add(step).ok_or(Error::Invalid("origin PC"))?;
        let origin = match location {
            Location::Synthetic => Origin::Synthetic,
            Location::Source { file, delta, len } => {
                start = i64::from(start)
                    .checked_add(delta)
                    .and_then(|position| u32::try_from(position).ok())
                    .ok_or(Error::Invalid("origin span"))?;
                let end = start
                    .checked_add(len)
                    .ok_or(Error::Invalid("origin span"))?;
                Origin::Source {
                    file,
                    span: start..end,
                }
            }
        };
        Ok(PcOrigin { pc, origin })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::program::ModuleRef;
    use kagari_base::{cancellation::CancellationToken, identity::wire::PortableDefinitionTable};

    fn bounds() -> Bounds {
        Bounds::new(ModuleRef::new(0), 1, 1).unwrap()
    }

    #[test]
    fn slot_runs_expand_exactly_once_and_keep_cell_boundaries() {
        let cancel = CancellationToken::default();
        let definitions = PortableDefinitionTable::encode([]).unwrap();
        let decoding = definitions.table.decode().unwrap();
        let ty = BuiltinType::I32;
        let mut bank = vec![SlotType::Value(Ty::builtin(ty)); 200];
        bank.push(SlotType::Cell(Ty::builtin(ty)));
        bank.push(SlotType::Value(Ty::tuple(vec![Ty::builtin(ty)])));
        let mut out = Output::packed(&cancel);
        encode_slots(&bank, &definitions, &mut out).unwrap();
        let decode = |bytes: &[u8]| {
            let mut input = Input::packed(bytes, &cancel);
            decode_slots(&mut input, &decoding, &mut bounds(), 0)
        };
        assert_eq!(decode(&out.bytes).unwrap(), bank);

        let mut out = Output::packed(&cancel);
        out.record(&(1u32, Slots::Values(ty, u32::MAX))).unwrap();
        assert!(matches!(
            decode(&out.bytes),
            Err(Error::Invalid("slot run length"))
        ));
        let mut out = Output::packed(&cancel);
        out.record(&(2u32, Slots::Cells(ty, 1), Slots::Cells(ty, 1)))
            .unwrap();
        assert!(matches!(
            decode(&out.bytes),
            Err(Error::Invalid("split slot run"))
        ));
    }

    #[test]
    fn source_deltas_allow_backtracking_across_synthetic_pcs_but_never_wrap() {
        let cancel = CancellationToken::default();
        let entries = [
            PcOrigin {
                pc: 0,
                origin: Origin::Source {
                    file: 2,
                    span: (u32::MAX - 1)..u32::MAX,
                },
            },
            PcOrigin {
                pc: 1,
                origin: Origin::Synthetic,
            },
            PcOrigin {
                pc: 300,
                origin: Origin::Source {
                    file: 1,
                    span: 0..3,
                },
            },
        ];
        let mut out = Output::packed(&cancel);
        encode_origins(&entries, &mut out).unwrap();
        let decode =
            |bytes: &[u8]| decode_origins(&mut Input::packed(bytes, &cancel), &mut bounds(), 301);
        assert_eq!(decode(&out.bytes).unwrap(), entries);
        let mut out = Output::packed(&cancel);
        out.record(&(
            1u32,
            0u32,
            Location::Source {
                file: 0,
                delta: -1,
                len: 2,
            },
        ))
        .unwrap();
        assert!(matches!(
            decode(&out.bytes),
            Err(Error::Invalid("origin span"))
        ));
    }
}
