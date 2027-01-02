//! Machine evidence for the offline scalar producer. Inputs must come
//! from the same trusted LLVM invocation. These checks establish product
//! correspondence, not the safety of arbitrary native code.
mod table;
mod text;
pub mod tools;
mod unwind;

use crate::{core_symbol, invalid};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{compact::check_cancel, diagnostic::BackendCompileError, object::ObjectBody};
use kagari_exec::native_bundle::{RELOADABLE_TABLE, UpdateMode, static_symbol};
use object::{
    Architecture, Object, ObjectKind, pe,
    read::pe::{ExportTarget, PeFile64},
};
use std::{collections::BTreeMap, error::Error};

type Inspection<T> = Result<T, Box<dyn Error>>;

/// Assembly for the private AMD64 helper, linked only for objects that need it.
pub const STACK_PROBE: &str = include_str!("win64/chkstk.s");

/// Products of one fixed-frame scalar build using function sections and no ICF.
pub struct MachineOutput<'a> {
    pub object: &'a [u8],
    /// Output of llvm-remarkutil count by function and numeric argument,
    /// filtered to prolog-epilog's StackSize analysis.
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
        updates: UpdateMode,
        selected: &[bool],
        requires_core: &[bool],
        cancel: &CancellationToken,
    ) -> Result<Vec<Option<ObjectBody>>, BackendCompileError> {
        let evidence = self.inspect(updates, selected, requires_core, cancel);
        check_cancel(cancel)?;
        evidence.map_err(|e| invalid(&e.to_string()))
    }

    fn inspect(
        &self,
        updates: UpdateMode,
        selected: &[bool],
        requires_core: &[bool],
        cancel: &CancellationToken,
    ) -> Inspection<Vec<Option<ObjectBody>>> {
        cancel.check().map_err(|_| "cancelled")?;
        if selected.len() != requires_core.len() {
            return Err("mismatched provider flags".into());
        }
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
        let mut machine = Machine {
            sizes: stack_sizes(self.stack_sizes, cancel)?,
            frames: unwind::frames(&image, cancel)?,
            helper: self
                .probe_object
                .map(|data| text::probe(data, cancel))
                .transpose()?,
            functions: text::functions(self.object, cancel)?,
            private: BTreeMap::new(),
        };
        if updates == UpdateMode::Reloadable {
            let start = exports.remove(RELOADABLE_TABLE).ok_or("missing table")?;
            if !exports.is_empty() {
                return Err("unexpected DLL exports".into());
            }
            exports = table::entries(self.object, &image, start, selected, requires_core, cancel)?;
        }
        let mut results = Vec::with_capacity(selected.len());
        for (index, &emit) in selected.iter().enumerate() {
            cancel.check().map_err(|_| "cancelled")?;
            if !emit {
                results.push(None);
                continue;
            }
            let name = static_symbol(index.try_into()?, requires_core[index]);
            let (name, start) = exports
                .remove_entry(name.as_str())
                .ok_or_else(|| format!("missing DLL export {name}"))?;
            results.push(Some(machine.entry(&image, name, start, cancel)?));
        }
        // Each surviving private core belongs to its own exported body,
        // even if the public adapter inlined it and only another caller
        // kept the out-of-line copy alive.
        for (index, body) in results.iter_mut().enumerate() {
            cancel.check().map_err(|_| "cancelled")?;
            if let Some(body) = body
                && let Some((_, core)) = machine.private.remove(core_symbol(index).as_str())
            {
                body.code_bytes = body
                    .code_bytes
                    .checked_add(core.code_bytes)
                    .ok_or("text size overflow")?;
            }
        }
        if !machine.functions.is_empty()
            || !exports.is_empty()
            || !machine.frames.is_empty()
            || !machine.sizes.is_empty()
            || !machine.private.is_empty()
        {
            return Err("machine output outside selected functions".into());
        }
        Ok(results)
    }
}

struct Machine<'a> {
    sizes: BTreeMap<&'a str, u32>,
    frames: BTreeMap<u32, unwind::Frame>,
    helper: Option<&'a [u8]>,
    functions: BTreeMap<&'a str, text::Function<'a>>,
    private: BTreeMap<&'a str, (u32, ObjectBody)>,
}

struct Frame<'a> {
    name: &'a str,
    start: u32,
    code_bytes: u32,
    size: u32,
    children: Vec<(&'a str, u32)>,
    nested: u32,
}

impl<'a> Machine<'a> {
    /// Consume each COFF definition on first entry. A back edge cannot
    /// find either that definition or a completed bound and fails closed.
    fn frame(
        &mut self,
        image: &PeFile64<'_>,
        name: &'a str,
        start: u32,
        cancel: &CancellationToken,
    ) -> Inspection<Frame<'a>> {
        let missing = || format!("incomplete machine evidence for {name}");
        let function = self.functions.remove(name).ok_or_else(missing)?;
        let size = self.sizes.remove(name).ok_or_else(missing)?;
        let code_bytes = function.size()?;
        let end = start.checked_add(code_bytes).ok_or("invalid DLL extent")?;
        let children = function.check(image, start, self.helper, cancel)?;
        match self.frames.remove(&start) {
            Some(frame) if frame.end == end && frame.size == size => {}
            None if size == 0 => {}
            _ => return Err(format!("LLVM frame or extent disagrees with DLL for {name}").into()),
        }
        Ok(Frame {
            name,
            start,
            code_bytes,
            size,
            children,
            nested: 8,
        })
    }

    /// Account for actual linked calls after inlining. Walk on the heap
    /// so the offline compiler's stack is independent of script depth.
    fn entry(
        &mut self,
        image: &PeFile64<'_>,
        name: &'a str,
        start: u32,
        cancel: &CancellationToken,
    ) -> Inspection<ObjectBody> {
        let mut path = vec![self.frame(image, name, start, cancel)?];
        loop {
            cancel.check().map_err(|_| "cancelled")?;
            let parent = path.last_mut().expect("pending public entry");
            if let Some((name, start)) = parent.children.pop() {
                if let Some(&(address, child)) = self.private.get(name) {
                    if address != start {
                        return Err("inconsistent linked call target".into());
                    }
                    parent.nested = parent.nested.max(child.stack_bytes);
                } else {
                    path.push(self.frame(image, name, start, cancel)?);
                }
                continue;
            }
            // The fixed frame includes outgoing home space. Count one
            // return address per frame, then the largest child or one
            // callback linkage. Runtime reserves its own helper margin.
            let frame = path.pop().expect("complete frame");
            let body = ObjectBody {
                stack_bytes: frame
                    .size
                    .checked_add(8)
                    .and_then(|s| s.checked_add(frame.nested))
                    .ok_or("stack bound overflow")?,
                code_bytes: frame.code_bytes,
            };
            let Some(parent) = path.last_mut() else {
                return Ok(body);
            };
            parent.nested = parent.nested.max(body.stack_bytes);
            self.private.insert(frame.name, (frame.start, body));
        }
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
