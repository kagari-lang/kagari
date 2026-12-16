//! Machine evidence for the offline scalar producer. Inputs must come
//! from the same trusted LLVM invocation. These checks establish product
//! correspondence, not the safety of arbitrary native code.
mod unwind;

use crate::{check, invalid};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{diagnostic::BackendCompileError, object::ObjectBody};
use kagari_exec::{jit::JitBody, native_bundle::symbol};
use object::{
    Architecture, LittleEndian as LE, Object, ObjectKind, ObjectSection, ObjectSymbol,
    RelocationFlags, RelocationTarget, SectionKind, pe,
    read::{
        coff::CoffFile,
        pe::{ExportTarget, PeFile64},
    },
};
use std::{collections::BTreeMap, error::Error};

type Inspection<T> = Result<T, Box<dyn Error>>;

/// Assembly for the private AMD64 helper, linked only for objects that need it.
pub const STACK_PROBE: &str = include_str!("win64/chkstk.s");

/// Products of one fixed-frame scalar build using function sections and no ICF.
pub struct MachineOutput<'a> {
    pub object: &'a [u8],
    /// Output of llvm-remarkutil count by function and numeric argument,
    /// filtered to prologepilog's StackSize analysis.
    pub stack_sizes: &'a str,
    pub dll: &'a [u8],
    /// Separately assembled STACK_PROBE when referenced.
    pub probe_object: Option<&'a [u8]>,
}

impl MachineOutput<'_> {
    /// Match names, exact final bytes and unwinding to the selected body table.
    /// Missing or extra output and unresolved stack use fail the whole build.
    pub fn reconcile(
        &self,
        selected: &[Option<JitBody>],
        cancel: &CancellationToken,
    ) -> Result<Vec<Option<ObjectBody>>, BackendCompileError> {
        let evidence = self.inspect(selected, cancel);
        check(cancel)?;
        evidence.map_err(|e| invalid(&e.to_string()))
    }

    fn inspect(
        &self,
        selected: &[Option<JitBody>],
        cancel: &CancellationToken,
    ) -> Inspection<Vec<Option<ObjectBody>>> {
        cancel.check().map_err(|_| "cancelled")?;
        let image = PeFile64::parse(self.dll)?;
        if image.architecture() != Architecture::X86_64
            || image.kind() != ObjectKind::Dynamic
            || image.entry() != image.relative_address_base()
            || [
                pe::IMAGE_DIRECTORY_ENTRY_IMPORT,
                pe::IMAGE_DIRECTORY_ENTRY_DELAY_IMPORT,
                pe::IMAGE_DIRECTORY_ENTRY_TLS,
            ]
            .into_iter()
            .any(|dir| image.data_directory(dir).is_some())
        {
            return Err("expected a standalone Windows x64 DLL without entry or imports".into());
        }
        let mut exports = BTreeMap::new();
        let table = image.export_table()?.ok_or("missing exports")?;
        for export in table.exports()? {
            cancel.check().map_err(|_| "cancelled")?;
            let (Some(name), ExportTarget::Address(address)) = (export.name, export.target) else {
                return Err("expected named, non-forwarded exports".into());
            };
            if exports.insert(str::from_utf8(name)?, address).is_some() {
                return Err("duplicate DLL export".into());
            }
        }
        let mut sizes = stack_sizes(self.stack_sizes, cancel)?;
        let mut frames = unwind::frames(&image, cancel)?;
        let helper = if let Some(data) = self.probe_object {
            let mut symbols = functions(data, cancel)?;
            let probe = symbols.remove("__chkstk").ok_or("missing stack probe")?;
            if !symbols.is_empty() || probe.probe.is_some() {
                return Err("expected a standalone stack probe".into());
            }
            Some(probe.code)
        } else {
            None
        };
        let mut functions = functions(self.object, cancel)?;
        let mut results = Vec::with_capacity(selected.len());
        for (index, body) in selected.iter().enumerate() {
            cancel.check().map_err(|_| "cancelled")?;
            if body.is_none() {
                results.push(None);
                continue;
            }
            let name = symbol(index.try_into()?);
            let missing = || format!("incomplete machine evidence for {name}");
            let start = exports.remove(name.as_str()).ok_or_else(missing)?;
            let size = sizes.remove(name.as_str()).ok_or_else(missing)?;
            let function = functions.remove(name.as_str()).ok_or_else(missing)?;
            let code_bytes = u32::try_from(function.code.len())?;
            let end = start.checked_add(code_bytes).ok_or("invalid DLL extent")?;
            function.check(&image, start, helper)?;
            match frames.remove(&start) {
                Some(frame) if frame.end == end && frame.size == size => {}
                None if size == 0 => {}
                _ => {
                    return Err(
                        format!("LLVM frame or extent disagrees with DLL for {name}").into(),
                    );
                }
            }
            // The fixed frame already contains saves, spills and outgoing
            // home space. Include the entry and one call return address.
            // A probe returns before allocation. Runtime reserves its own
            // helper margin independently at the checked entry.
            let stack_bytes = size.checked_add(16).ok_or("stack bound overflow")?;
            results.push(Some(ObjectBody {
                code_bytes,
                stack_bytes,
            }));
        }
        if !functions.is_empty() || !exports.is_empty() || !frames.is_empty() || !sizes.is_empty() {
            return Err("machine output outside selected functions".into());
        }
        Ok(results)
    }
}

fn stack_sizes<'a>(csv: &'a str, cancel: &CancellationToken) -> Inspection<BTreeMap<&'a str, u32>> {
    let mut rows = csv.lines();
    if rows.next() != Some("Function,NumStackBytes") {
        return Err("expected LLVM StackSize report".into());
    }
    let mut sizes = BTreeMap::new();
    for row in rows {
        cancel.check().map_err(|_| "cancelled")?;
        let (name, amount) = row.split_once(',').ok_or("invalid stack report row")?;
        if sizes.insert(name, amount.parse()?).is_some() {
            return Err("duplicate LLVM stack report".into());
        }
    }
    Ok(sizes)
}

struct Function<'a> {
    code: &'a [u8],
    probe: Option<usize>,
}

fn functions<'a>(
    data: &'a [u8],
    cancel: &CancellationToken,
) -> Inspection<BTreeMap<&'a str, Function<'a>>> {
    let file: CoffFile<'_> = CoffFile::parse(data)?;
    if file.architecture() != Architecture::X86_64 {
        return Err("expected AMD64 COFF".into());
    }
    let mut entries = BTreeMap::new();
    for symbol in file.symbols().filter(|s| s.is_global()) {
        cancel.check().map_err(|_| "cancelled")?;
        let name = symbol.name()?;
        if symbol.is_undefined() && name == "__chkstk" {
            continue;
        }
        let section =
            file.section_by_index(symbol.section_index().ok_or("unexpected external symbol")?)?;
        if section.kind() != SectionKind::Text
            || section.address() != symbol.address()
            || section.size() == 0
        {
            return Err("expected one function per text section".into());
        }
        let code = section.data()?;
        let mut probe = None;
        for (offset, relocation) in section.relocations() {
            let RelocationTarget::Symbol(index) = relocation.target() else {
                return Err("unexpected text relocation target".into());
            };
            let offset = usize::try_from(offset)?;
            if !matches!(
                relocation.flags(),
                RelocationFlags::Coff {
                    typ: pe::IMAGE_REL_AMD64_REL32
                }
            ) || file.symbol_by_index(index)?.name()? != "__chkstk"
                || probe.replace(offset).is_some()
                || offset == 0
                || code.get(offset - 1..offset + 4) != Some(b"\xe8\0\0\0\0")
            {
                return Err("unexpected scalar text relocation".into());
            }
        }
        if entries.insert(name, Function { code, probe }).is_some() {
            return Err("duplicate COFF function".into());
        }
    }
    Ok(entries)
}

fn text_at<'a>(image: &PeFile64<'a>, start: u32, len: usize) -> Inspection<&'a [u8]> {
    let section = image
        .section_table()
        .section_containing(start)
        .ok_or("missing text")?;
    if !section
        .characteristics
        .get(LE)
        .contains(pe::IMAGE_SCN_MEM_EXECUTE)
    {
        return Err("non-executable function".into());
    }
    section
        .pe_data_at(image.data(), start)
        .and_then(|s| s.get(..len))
        .ok_or_else(|| "truncated DLL function".into())
}

impl Function<'_> {
    fn check(&self, image: &PeFile64<'_>, start: u32, helper: Option<&[u8]>) -> Inspection<()> {
        let linked = text_at(image, start, self.code.len())?;
        if let Some(offset) = self.probe {
            let end = offset + 4;
            let displacement = i32::from_le_bytes(linked[offset..end].try_into()?);
            let target =
                u32::try_from(i64::from(start) + i64::try_from(end)? + i64::from(displacement))?;
            let probe = helper.ok_or("missing stack probe object")?;
            if text_at(image, target, probe.len())? != probe {
                return Err("wrong linked stack probe".into());
            }
            if self.code[..offset] == linked[..offset] && self.code[end..] == linked[end..] {
                return Ok(());
            }
        } else if self.code == linked {
            return Ok(());
        }
        Err("linked text differs from COFF".into())
    }
}
