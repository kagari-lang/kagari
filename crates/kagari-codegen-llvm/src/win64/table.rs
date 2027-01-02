//! Establish the correspondence from a sparse wire row to executable text.
use super::{Inspection, text};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::native_bundle::{RELOADABLE_ROW_BYTES, RELOADABLE_TABLE, static_symbol};
use object::{
    FileKind, Object, ObjectSection, ObjectSymbol, RelocationKind, RelocationTarget, SectionKind,
    SymbolKind, pe,
    read::{
        coff::{CoffBigFile, CoffFile, CoffHeader},
        pe::PeFile64,
    },
};
use std::collections::{BTreeMap, HashSet};

pub(super) fn entries<'a>(
    object: &'a [u8],
    image: &PeFile64<'_>,
    start: u32,
    selected: &[bool],
    dependent: &[bool],
    cancel: &CancellationToken,
) -> Inspection<BTreeMap<&'a str, u32>> {
    let count = selected.iter().filter(|&&v| v).count();
    let size = count
        .checked_mul(RELOADABLE_ROW_BYTES)
        .and_then(|n| n.checked_add(8))
        .ok_or("table size")?;
    let data = text::bytes_at(image, start, size, false)?;
    if !start.is_multiple_of(8) || data[..8] != (count as u64).to_le_bytes() {
        return Err("invalid table header".into());
    }
    let mut relocations = HashSet::new();
    let blocks = image
        .data_directories()
        .relocation_blocks(image.data(), &image.section_table())?
        .ok_or("missing DLL base relocations")?;
    for block in blocks {
        for reloc in block? {
            cancel.check().map_err(|_| "cancelled")?;
            if reloc.typ != pe::IMAGE_REL_BASED_DIR64 || !relocations.insert(reloc.virtual_address)
            {
                return Err("invalid DLL relocation".into());
            }
        }
    }
    let names = match FileKind::parse(object)? {
        FileKind::Coff => targets(CoffFile::<&[u8]>::parse(object)?, data, cancel)?,
        FileKind::CoffBig => targets(CoffBigFile::parse(object)?, data, cancel)?,
        _ => return Err("expected COFF".into()),
    };
    let mut entries = BTreeMap::new();
    let mut rows = selected.iter().enumerate().filter(|(_, present)| **present);
    for (i, (row, name)) in data[8..]
        .as_chunks::<RELOADABLE_ROW_BYTES>()
        .0
        .iter()
        .zip(names)
        .enumerate()
    {
        cancel.check().map_err(|_| "cancelled")?;
        let (wire, _) = rows.next().ok_or("extra entry")?;
        let flag = dependent[wire];
        let offset = u32::try_from(16 + i * RELOADABLE_ROW_BYTES)?;
        if row[..4] != (wire as u32).to_le_bytes()
            || row[4..8] != u32::from(flag).to_le_bytes()
            || name != static_symbol(wire.try_into()?, flag)
            || !relocations.remove(&start.checked_add(offset).ok_or("table address")?)
        {
            return Err("wrong DLL table row or relocation".into());
        }
        let va = u64::from_le_bytes(row[8..].try_into()?);
        entries.insert(
            name,
            va.checked_sub(image.relative_address_base())
                .ok_or("entry address")?
                .try_into()?,
        );
    }
    if !relocations.is_empty() || entries.len() != count {
        return Err("unexpected DLL relocation or entry count".into());
    }
    Ok(entries)
}

fn targets<'a, H: CoffHeader>(
    file: CoffFile<'a, &'a [u8], H>,
    linked: &[u8],
    cancel: &CancellationToken,
) -> Inspection<Vec<&'a str>> {
    let mut tables = file
        .symbols()
        .filter(|s| s.is_global() && s.name() == Ok(RELOADABLE_TABLE));
    let symbol = tables.next().ok_or("missing COFF table")?;
    let section = file.section_by_index(symbol.section_index().ok_or("undefined table")?)?;
    let data = section.data()?;
    if tables.next().is_some()
        || section.kind() != SectionKind::ReadOnlyData
        || section.align() < 8
        || symbol.address() != section.address()
        || data.len() != linked.len()
        || data[..8] != linked[..8]
    {
        return Err("invalid COFF table".into());
    }
    let mut names = Vec::new();
    let mut relocs = section.relocations();
    for (i, row) in data[8..]
        .as_chunks::<RELOADABLE_ROW_BYTES>()
        .0
        .iter()
        .enumerate()
    {
        cancel.check().map_err(|_| "cancelled")?;
        let (offset, r) = relocs.next().ok_or("missing COFF table relocation")?;
        let pos = 8 + i * RELOADABLE_ROW_BYTES;
        if offset != (pos + 8) as u64
            || r.kind() != RelocationKind::Absolute
            || r.size() != 64
            || r.addend() != 0
            || row[..8] != linked[pos..pos + 8]
            || row[8..] != [0; 8]
        {
            return Err("invalid COFF entry relocation".into());
        }
        let RelocationTarget::Symbol(index) = r.target() else {
            return Err("entry symbol required".into());
        };
        let target = file.symbol_by_index(index)?;
        if !target.is_global() || target.kind() != SymbolKind::Text || target.is_undefined() {
            return Err("invalid entry target".into());
        }
        names.push(target.name()?);
    }
    if names.len() != section.coff_relocations()?.len() {
        return Err("extra COFF table relocation".into());
    }
    Ok(names)
}
