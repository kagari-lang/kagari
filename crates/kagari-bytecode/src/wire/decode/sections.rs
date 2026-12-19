use super::Reader;
use crate::{
    patch::{Function, Patch},
    program::{
        CompactProgram, DebugLocal, FuncDebugInfo, Origin, PcOrigin,
        sections::{Demand, Diagnostics, Document, Item, Recipe, Reload, Subject},
    },
    wire::{COUNT, Error, check_cancel, io::Input, relocation::Relocation, require},
};
use kagari_exec::abi::representation::SlotBank;
use std::collections::HashSet;

enum Target<'a> {
    Program(&'a mut CompactProgram),
    Patch(&'a mut Patch),
}

impl Reader<'_, '_, '_> {
    pub(in crate::wire) fn sections(mut self, program: &mut CompactProgram) -> Result<(), Error> {
        self.read_sections(Target::Program(program))?;
        self.finish()
    }

    pub(super) fn tools(&mut self, patch: &mut Patch) -> Result<(), Error> {
        self.read_sections(Target::Patch(patch))
    }

    fn read_sections(&mut self, mut target: Target<'_>) -> Result<(), Error> {
        let mut previous = 0;
        for _ in 0..self.input.count(u8::MAX as usize)? {
            let kind = self.input.b()?;
            require(
                kind > previous && (kind <= 3 || kind >= 128),
                "optional section order or kind",
            )?;
            previous = kind;
            let bytes = self.input.blob()?;
            let budget = self.input.budget.independent();
            let reader = Reader::new(
                Input::new(bytes, self.input.cancel, &budget),
                self.tables,
                Relocation::global(),
            );
            // Parse into temporary rows. A failed section leaves only that
            // feature unavailable. Always propagate cancellation.
            let section = match (kind, &mut target) {
                (1, _) => reader.debug(&mut target),
                (2, Target::Program(p)) => reader.reflection(&mut p.reflection),
                (2, Target::Patch(p)) => reader.reflection(&mut p.reflection),
                (3, Target::Program(p)) => reader.reload(p),
                (3, Target::Patch(_)) => return Err(Error::Invalid("reload section in patch")),
                _ => Ok(()),
            };
            if let Err(Error::Cancelled) = section {
                return Err(Error::Cancelled);
            }
            check_cancel(self.input.cancel)?;
        }
        Ok(())
    }

    fn debug(mut self, target: &mut Target<'_>) -> Result<(), Error> {
        let documents = self.list(COUNT, |r| {
            Ok(Document {
                uri: r.text()?,
                byte_length: r.input.u()?,
                fingerprint: r.input.fixed()?,
            })
        })?;
        let mut seen = HashSet::new();
        let maps = self.list(self.tables.functions, |reader| {
            let id = reader.f()?;
            if let Target::Patch(patch) = target {
                require(
                    patch.functions[id.index()].body().is_some(),
                    "debug map on reference",
                )?;
            }
            require(seen.insert(id), "duplicate debug map")?;
            let origins = reader.list(COUNT, |r| {
                Ok(PcOrigin {
                    pc: r.input.u()?,
                    origin: Origin::Source {
                        file: r.input.u()?,
                        span: r.input.u()?..r.input.u()?,
                    },
                })
            })?;
            let locals = reader.list(COUNT, |r| {
                Ok(DebugLocal {
                    name: r.text()?,
                    bank: if r.input.flag()? {
                        SlotBank::Scalar
                    } else {
                        SlotBank::Ref
                    },
                    slot: r.input.short()?,
                    pcs: r.input.u()?..r.input.u()?,
                })
            })?;
            Ok((id, FuncDebugInfo { origins, locals }))
        })?;
        self.finish()?;
        let manifest = Some(Diagnostics { documents });
        match target {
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
        Ok(())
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
        let demands = self.list(COUNT, |r| {
            Ok(match r.input.b()? {
                0 => Demand::Body(r.f()?),
                1 => Demand::Layout(r.ty()?),
                2 => Demand::Dispatch(r.row()?),
                3 => Demand::Import(r.row()?),
                4 => Demand::Static(r.row()?),
                _ => return Err(Error::Invalid("reload demand")),
            })
        })?;
        self.finish()?;
        program.reload = Some(Reload { recipes, demands });
        Ok(())
    }
}
