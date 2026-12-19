use super::Reader;
use crate::{
    program::{
        CompactProgram, DebugLocal, FuncDebugInfo, Origin, PcOrigin,
        sections::{Demand, Diagnostics, Document, Item, Recipe, Reload, Subject},
    },
    wire::{
        Error, check_cancel,
        io::{Budget, Input},
        relocation::Relocation,
        require,
    },
};
use kagari_exec::{abi::representation::SlotBank, decode_limits::MAX_TABLE_RECORDS};
use std::collections::HashSet;

impl Reader<'_, '_, '_> {
    pub(in crate::wire) fn sections(mut self, program: &mut CompactProgram) -> Result<(), Error> {
        let mut previous = 0;
        for _ in 0..self.input.count(u8::MAX as usize)? {
            let kind = self.input.b()?;
            require(
                kind > previous && (kind <= 3 || kind >= 128),
                "optional section order or kind",
            )?;
            previous = kind;
            let bytes = self.input.blob()?;
            let budget = Budget::default();
            let reader = Reader::new(
                Input::new(bytes, self.input.cancel, &budget),
                self.tables,
                Relocation::global(),
            );
            // Parse into temporary rows. A failed section leaves only that
            // feature unavailable. Always propagate cancellation.
            let section = match kind {
                1 => reader.debug(program),
                2 => reader.reflection(program),
                3 => reader.reload(program),
                _ => Ok(()),
            };
            if let Err(Error::Cancelled) = section {
                return Err(Error::Cancelled);
            }
            check_cancel(self.input.cancel)?;
        }
        self.finish()
    }

    fn debug(mut self, program: &mut CompactProgram) -> Result<(), Error> {
        let documents = self.list(MAX_TABLE_RECORDS, |r| {
            Ok(Document {
                uri: r.text()?,
                byte_length: r.input.u()?,
                fingerprint: r.input.fixed()?,
            })
        })?;
        let mut seen = HashSet::new();
        let maps = self.list(program.functions.len(), |reader| {
            let id = reader.f()?;
            require(seen.insert(id), "duplicate debug map")?;
            let origins = reader.list(MAX_TABLE_RECORDS, |r| {
                Ok(PcOrigin {
                    pc: r.input.u()?,
                    origin: Origin::Source {
                        file: r.input.u()?,
                        span: r.input.u()?..r.input.u()?,
                    },
                })
            })?;
            let locals = reader.list(MAX_TABLE_RECORDS, |r| {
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
        program.source_manifest = Some(Diagnostics { documents });
        for (id, debug) in maps {
            program.functions[id.index()].debug = debug;
        }
        Ok(())
    }

    fn reflection(mut self, program: &mut CompactProgram) -> Result<(), Error> {
        let items = self.list(MAX_TABLE_RECORDS, |reader| {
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
            let attributes = reader.list(MAX_TABLE_RECORDS, |r| {
                Ok((r.text()?, r.input.text()?.to_owned()))
            })?;
            Ok(Item {
                subject,
                name,
                attributes,
            })
        })?;
        self.finish()?;
        program.reflection = Some(items);
        Ok(())
    }

    fn reload(mut self, program: &mut CompactProgram) -> Result<(), Error> {
        let recipes = self.list(MAX_TABLE_RECORDS, |r| {
            Ok(Recipe {
                cell: r.row()?,
                direct: r.input.blob()?.to_owned(),
                bindings: r.list(MAX_TABLE_RECORDS, Self::key)?,
            })
        })?;
        let demands = self.list(MAX_TABLE_RECORDS, |r| {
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
