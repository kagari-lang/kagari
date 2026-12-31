use super::{DebugSection, DeferredDebug, Reader, Tables};
use crate::{
    patch::{Function, Patch},
    program::{
        CompactProgram, DebugLocal, FuncDebugInfo, LocalKind, Origin, PcOrigin,
        sections::{Diagnostics, Document, Item, Recipe, Reload, Subject},
    },
    wire::{
        COUNT, Error,
        archive::DebugPolicy,
        check_cancel,
        io::{Budget, Input, Output, reserve},
        relocation::Relocation,
        require,
    },
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{abi::representation::SlotBank, ids::FunctionRef};
use std::{mem, sync::Arc};

type DebugRows = (Diagnostics, Vec<(FunctionRef, FuncDebugInfo)>);

enum Target<'a> {
    Program(&'a mut CompactProgram),
    Patch(&'a mut Patch),
}

impl<'a> Input<'a, '_> {
    /// F6 framing is mandatory even for a directory-only supplier lookup.
    pub(in crate::wire) fn section_frames(
        &mut self,
        mut visit: impl FnMut(u8, Input<'a, '_>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let mut previous = 0;
        for _ in 0..self.count(u8::MAX as usize)? {
            let kind = self.b()?;
            require(
                kind > previous && (kind <= 3 || kind >= 128),
                "optional section order or kind",
            )?;
            previous = kind;
            let bytes = self.blob()?;
            let budget = self.budget.independent();
            visit(kind, Input::new(bytes, self.cancel, &budget))?;
            check_cancel(self.cancel)?;
        }
        Ok(())
    }
}

impl Tables {
    pub(in crate::wire) fn sections(
        self,
        mut input: Input<'_, '_>,
        program: &mut CompactProgram,
        policy: DebugPolicy,
    ) -> Result<DebugSection, Error> {
        let mut framed = None;
        input.section_frames(|kind, section| {
            if kind == 1 {
                framed = Some(section.bytes);
                if !matches!(policy, DebugPolicy::Eager) {
                    return Ok(());
                }
            }
            Target::Program(program).section(kind, section, &self)
        })?;
        input.finish()?;
        let Some(bytes) = framed else {
            return Ok(DebugSection::Complete);
        };
        if !matches!(policy, DebugPolicy::Defer) {
            return Ok(if program.source_manifest.is_some() {
                DebugSection::Complete
            } else {
                DebugSection::Discarded
            });
        }
        let mut payload = Output::new(input.cancel);
        payload.bytes(bytes)?;
        check_cancel(input.cancel)?;
        Ok(DebugSection::Deferred(DeferredDebug {
            payload: payload.bytes,
            strings: self.strings,
            functions: self.functions,
            allowance: input.budget.capacity(),
        }))
    }
}

impl DeferredDebug {
    /// Decode syntax only. Keep Watch coordinates for validation, not names.
    pub(crate) fn decode(&self, cancel: &CancellationToken) -> Result<DebugRows, Error> {
        let budget = Budget::from_allowance(self.allowance);
        let input = Input::new(&self.payload, cancel, &budget);
        let rows = debug(input, &self.strings, self.functions, None);
        check_cancel(cancel)?;
        rows
    }
}

impl Target<'_> {
    fn section(&mut self, kind: u8, input: Input<'_, '_>, tables: &Tables) -> Result<(), Error> {
        let reader = Reader::new(input, tables, Relocation::global());
        // Only a complete inner section is installed. Invalid outer tags and
        // cancellation are never downgraded to an unavailable feature.
        let section = match (kind, self) {
            (1, target) => debug(
                reader.input,
                &tables.strings,
                tables.functions,
                Some(target),
            )
            .map(|rows| target.install(rows)),
            (2, Target::Program(p)) => reader.reflection(&mut p.reflection),
            (2, Target::Patch(p)) => reader.reflection(&mut p.reflection),
            (3, Target::Program(p)) => reader.reload(p),
            (3, Target::Patch(_)) => return Err(Error::Invalid("reload section in patch")),
            _ => Ok(()),
        };
        match section {
            Err(Error::Cancelled) => Err(Error::Cancelled),
            _ => Ok(()),
        }
    }

    fn install(&mut self, (diagnostics, maps): DebugRows) {
        let manifest = Some(diagnostics);
        match self {
            Target::Program(program) => {
                program.source_manifest = manifest;
                for (id, debug) in maps {
                    program.functions[id.index()].debug = debug;
                }
            }
            Target::Patch(patch) => {
                patch.source_manifest = manifest;
                for (id, debug) in maps {
                    match &mut patch.functions[id.index()] {
                        Function::Replace(body) | Function::Add(body) => body.debug = debug,
                        Function::Reference(_) => unreachable!("checked debug subject"),
                    }
                }
            }
        }
    }
}

fn debug(
    mut input: Input<'_, '_>,
    strings: &[Arc<str>],
    functions: usize,
    target: Option<&Target<'_>>,
) -> Result<DebugRows, Error> {
    // F6 references are global. Charge even names omitted by execution-only
    // admission so the same malformed map is unavailable under both policies.
    let text = |r: &mut Input<'_, '_>| {
        let value = strings
            .get(r.u()? as usize)
            .ok_or(Error::Invalid("string index"))?;
        r.budget.owned(value.len())?;
        Ok(value.as_ref())
    };
    let documents = input.list(COUNT, |r| {
        Ok(Document {
            uri: text(r)?.to_owned(),
            byte_length: r.u()?,
            fingerprint: r.fixed()?,
        })
    })?;
    let mut seen = Vec::new();
    reserve(&mut seen, functions)?;
    seen.resize(functions, false);
    let maps = input.list(functions, |reader| {
        let index = reader.u()? as usize;
        require(index < functions, "function index")?;
        if let Some(Target::Patch(patch)) = target {
            require(
                patch.functions[index].body().is_some(),
                "debug map on reference",
            )?;
        }
        require(!mem::replace(&mut seen[index], true), "duplicate debug map")?;
        let origins = reader.list(COUNT, |r| {
            Ok(PcOrigin {
                pc: r.u()?,
                origin: Origin::Source {
                    file: r.u()?,
                    span: r.u()?..r.u()?,
                },
            })
        })?;
        let locals = reader.list(COUNT, |r| {
            let name = text(r)?;
            Ok(DebugLocal {
                name: if target.is_some() {
                    name.to_owned()
                } else {
                    String::new()
                },
                bank: if r.flag()? {
                    SlotBank::Scalar
                } else {
                    SlotBank::Ref
                },
                slot: r.short()?,
                pcs: r.u()?..r.u()?,
                kind: match r.b()? {
                    0 => LocalKind::Local,
                    1 => LocalKind::Parameter,
                    2 => LocalKind::Capture,
                    _ => return Err(Error::Invalid("watch kind")),
                },
                mutable: r.flag()?,
                depth: r.u()?,
            })
        })?;
        Ok((FunctionRef::new(index), FuncDebugInfo { origins, locals }))
    })?;
    input.finish()?;
    Ok((Diagnostics { documents }, maps))
}

impl Reader<'_, '_, '_> {
    pub(super) fn tools(&mut self, patch: &mut Patch) -> Result<(), Error> {
        let mut target = Target::Patch(patch);
        self.input
            .section_frames(|kind, section| target.section(kind, section, self.tables))
    }

    fn reflection(mut self, reflection: &mut Option<Vec<Item>>) -> Result<(), Error> {
        let items = self.list(COUNT, |reader| {
            let subject = match reader.input.b()? {
                0 => Subject::Type(reader.ty()?),
                1 => Subject::Function(reader.f()?),
                2 => Subject::Field(reader.ty()?, reader.input.u()?),
                3 => Subject::Variant(reader.ty()?, reader.input.u()?),
                4 => Subject::Method(reader.ty()?, reader.input.u()?),
                5 => Subject::Static(reader.row()?),
                6 => Subject::Parameter(reader.f()?, reader.input.u()?),
                7 => Subject::Module(reader.m()?),
                _ => return Err(Error::Invalid("reflection subject")),
            };
            let name = reader.text()?;
            let attributes = reader.list(COUNT, |r| Ok((r.text()?, r.input.text()?.to_owned())))?;
            Ok(Item {
                subject,
                name,
                attributes,
            })
        })?;
        self.finish()?;
        *reflection = Some(items);
        Ok(())
    }

    pub(super) fn recipes(&mut self) -> Result<Vec<Recipe>, Error> {
        self.list(COUNT, |r| {
            Ok(Recipe {
                cell: r.row()?,
                direct: r.input.blob()?.to_owned(),
                bindings: r.list(COUNT, Self::key)?,
            })
        })
    }

    fn reload(mut self, program: &mut CompactProgram) -> Result<(), Error> {
        let recipes = self.recipes()?;
        let extra_layouts = self.list(COUNT, Self::ty)?;
        self.finish()?;
        program.reload = Some(Reload {
            recipes,
            extra_layouts,
        });
        Ok(())
    }
}
