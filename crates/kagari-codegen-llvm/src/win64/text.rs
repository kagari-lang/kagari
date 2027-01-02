//! Match COFF function sections and their relative references to linked bytes.
use super::Inspection;
use kagari_base::cancellation::CancellationToken;
use object::{
    Architecture, FileKind, LittleEndian as LE, Object, ObjectSection, ObjectSymbol,
    RelocationKind, RelocationTarget, SectionKind, SymbolKind, pe,
    read::{
        coff::{CoffBigFile, CoffFile, CoffHeader},
        pe::PeFile64,
    },
};
use std::collections::BTreeMap;

pub(super) struct Function<'a> {
    code: &'a [u8],
    references: Vec<Reference<'a>>,
}

struct Reference<'a> {
    offset: usize,
    addend: i64,
    target: Target<'a>,
}

enum Target<'a> {
    Probe,
    Private(&'a str),
    Constant(&'a [u8]),
}

pub(super) fn probe<'a>(data: &'a [u8], cancel: &CancellationToken) -> Inspection<&'a [u8]> {
    let mut symbols = functions(data, cancel)?;
    let probe = symbols.remove("__chkstk").ok_or("missing stack probe")?;
    if !symbols.is_empty() || !probe.references.is_empty() {
        return Err("expected a standalone stack probe".into());
    }
    Ok(probe.code)
}

pub(super) fn functions<'a>(
    data: &'a [u8],
    cancel: &CancellationToken,
) -> Inspection<BTreeMap<&'a str, Function<'a>>> {
    match FileKind::parse(data)? {
        FileKind::Coff => inspect(CoffFile::<&[u8]>::parse(data)?, cancel),
        FileKind::CoffBig => inspect(CoffBigFile::parse(data)?, cancel),
        _ => Err("expected COFF or BigObj".into()),
    }
}

fn inspect<'a, H: CoffHeader>(
    file: CoffFile<'a, &'a [u8], H>,
    cancel: &CancellationToken,
) -> Inspection<BTreeMap<&'a str, Function<'a>>> {
    if file.architecture() != Architecture::X86_64 {
        return Err("expected AMD64 COFF".into());
    }
    let mut entries = BTreeMap::new();
    for symbol in file
        .symbols()
        .filter(|s| s.is_global() || s.kind() == SymbolKind::Text)
    {
        cancel.check().map_err(|_| "cancelled")?;
        let name = symbol.name()?;
        if symbol.is_undefined() && name == "__chkstk" {
            continue;
        }
        let section =
            file.section_by_index(symbol.section_index().ok_or("unexpected external symbol")?)?;
        if section.kind() == SectionKind::ReadOnlyData {
            continue;
        }
        if section.kind() != SectionKind::Text
            || section.address() != symbol.address()
            || section.size() == 0
        {
            return Err("expected one function per text section".into());
        }
        let code = section.data()?;
        let mut references = Vec::with_capacity(section.coff_relocations()?.len());
        for (offset, relocation) in section.relocations() {
            cancel.check().map_err(|_| "cancelled")?;
            let RelocationTarget::Symbol(index) = relocation.target() else {
                return Err("unexpected text relocation target".into());
            };
            let offset = usize::try_from(offset)?;
            let addend = relocation.addend();
            if relocation.kind() != RelocationKind::Relative
                || relocation.size() != 32
                || code.get(offset..offset + 4) != Some(&[0; 4])
            {
                return Err("expected AMD64 REL32 with no inline offset".into());
            }
            let target = file.symbol_by_index(index)?;
            let call = addend == -4 && offset != 0 && code[offset - 1] == 0xe8;
            let target = if call && target.kind() == SymbolKind::Text && target.is_local() {
                Target::Private(target.name()?)
            } else if let Some(section) = target.section_index() {
                let data = file.section_by_index(section)?;
                if data.kind() != SectionKind::ReadOnlyData
                    || !data.coff_relocations()?.is_empty()
                    || target.address() != data.address()
                    || data.size() == 0
                {
                    return Err("expected a complete read-only constant".into());
                }
                Target::Constant(data.data()?)
            } else if call && target.name()? == "__chkstk" {
                Target::Probe
            } else {
                return Err("unknown scalar code dependency".into());
            };
            references.push(Reference {
                offset,
                addend,
                target,
            });
        }
        references.sort_unstable_by_key(|reference| reference.offset);
        if entries
            .insert(name, Function { code, references })
            .is_some()
        {
            return Err("duplicate COFF function".into());
        }
    }
    Ok(entries)
}

pub(super) fn bytes_at<'a>(
    image: &PeFile64<'a>,
    start: u32,
    len: usize,
    executable: bool,
) -> Inspection<&'a [u8]> {
    let section = image
        .section_table()
        .section_containing(start)
        .ok_or("missing linked section")?;
    let flags = section.characteristics.get(LE);
    if flags.contains(pe::IMAGE_SCN_MEM_EXECUTE) != executable
        || flags.contains(pe::IMAGE_SCN_MEM_WRITE)
    {
        return Err("linked section does not match COFF storage".into());
    }
    section
        .pe_data_at(image.data(), start)
        .and_then(|s| s.get(..len))
        .ok_or_else(|| "truncated DLL section".into())
}

impl<'a> Function<'a> {
    pub(super) fn size(&self) -> Inspection<u32> {
        Ok(self.code.len().try_into()?)
    }

    pub(super) fn check(
        &self,
        image: &PeFile64<'_>,
        start: u32,
        helper: Option<&[u8]>,
        cancel: &CancellationToken,
    ) -> Inspection<Vec<(&'a str, u32)>> {
        let mut calls = Vec::new();
        let linked = bytes_at(image, start, self.code.len(), true)?;
        let mut cursor = 0;
        for reference in &self.references {
            cancel.check().map_err(|_| "cancelled")?;
            let offset = reference.offset;
            if cursor > offset || self.code[cursor..offset] != linked[cursor..offset] {
                return Err("linked text differs from COFF".into());
            }
            cursor = offset + 4;
            // object normalizes the REL32 distance to the next instruction
            // (including any trailing immediate) into the explicit addend.
            let displacement = i32::from_le_bytes(linked[offset..cursor].try_into()?);
            let target = u32::try_from(
                i64::from(start) + i64::try_from(offset)? + i64::from(displacement)
                    - reference.addend,
            )?;
            let (expected, execute) = match reference.target {
                Target::Private(name) => {
                    calls.push((name, target));
                    continue;
                }
                Target::Probe => (helper.ok_or("missing stack probe object")?, true),
                Target::Constant(bytes) => (bytes, false),
            };
            if bytes_at(image, target, expected.len(), execute)? != expected {
                return Err("wrong linked relocation target".into());
            }
        }
        if self.code[cursor..] != linked[cursor..] {
            return Err("linked text differs from COFF".into());
        }
        Ok(calls)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        env,
        fmt::Write as _,
        io::Write as _,
        path::PathBuf,
        process::{Command, Stdio},
    };

    #[test]
    #[ignore = "requires LLVM 23.x"]
    fn bigobj_text_after_the_standard_section_limit() {
        let mut source = String::new();
        for i in 0..=u16::MAX {
            writeln!(source, ".section .r{i},\"dr\"\n.byte 1").unwrap();
        }
        source.push_str(".section .last,\"xr\"\n.globl leaf\nleaf:\nretq\n");
        let mut child =
            Command::new(PathBuf::from(env::var_os("KAGARI_LLVM_BIN").unwrap()).join("llvm-mc"))
                .args([
                    "-triple=x86_64-pc-windows-msvc",
                    "-filetype=obj",
                    "-o",
                    "-",
                    "-",
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(source.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        assert_eq!(FileKind::parse(&*output.stdout).unwrap(), FileKind::CoffBig);
        let entries = functions(&output.stdout, &CancellationToken::default()).unwrap();
        assert_eq!(entries["leaf"].code, [0xc3]);
    }
}
