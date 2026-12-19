use super::Writer;
use crate::{
    program::{
        CompactProgram, Origin,
        sections::{Demand, Diagnostics, Item, Reload, Subject},
    },
    wire::{Error, check_cancel, io::Budget, relocation::Relocation},
};
use kagari_exec::abi::representation::SlotBank;

impl Writer<'_, '_> {
    pub(in crate::wire) fn sections(&mut self, program: &CompactProgram) -> Result<(), Error> {
        let enabled = [
            program.source_manifest.is_some(),
            program.reflection.is_some(),
            program.reload.is_some(),
        ];
        self.out
            .count(enabled.into_iter().filter(|enabled| *enabled).count())?;
        for (index, enabled) in enabled.into_iter().enumerate() {
            if !enabled {
                continue;
            }
            let budget = Budget::default();
            let mut writer = Writer::new(self.pool, Relocation::global(), self.out.cancel, &budget);
            match index {
                0 => writer.debug(program, program.source_manifest.as_ref().unwrap())?,
                1 => writer.reflection(program.reflection.as_ref().unwrap())?,
                2 => writer.reload(program.reload.as_ref().unwrap())?,
                _ => unreachable!(),
            }
            self.out.b(index as u8 + 1)?;
            self.out.blob(&writer.out.bytes)?;
        }
        Ok(())
    }

    fn debug(&mut self, program: &CompactProgram, debug: &Diagnostics) -> Result<(), Error> {
        self.out.count(debug.documents.len())?;
        for document in &debug.documents {
            self.text(&document.uri)?;
            self.out.u(document.byte_length)?;
            self.out.bytes(&document.fingerprint)?;
        }
        let maps = program.functions.iter().enumerate().filter(|(_, f)| {
            !f.debug.locals.is_empty()
                || f.debug
                    .origins
                    .iter()
                    .any(|p| matches!(p.origin, Origin::Source { .. }))
        });
        self.out.count(maps.clone().count())?;
        for (i, body) in maps {
            self.out.index(i)?;
            let spans = body.debug.origins.iter().filter_map(|p| match &p.origin {
                Origin::Source { file, span } => Some((p.pc, *file, span)),
                Origin::Synthetic => None,
            });
            self.out.count(spans.clone().count())?;
            for (pc, file, span) in spans {
                check_cancel(self.out.cancel)?;
                self.out.u(pc)?;
                self.out.u(file)?;
                self.out.u(span.start)?;
                self.out.u(span.end)?;
            }
            self.out.count(body.debug.locals.len())?;
            for watch in &body.debug.locals {
                self.text(&watch.name)?;
                self.out.flag(watch.bank == SlotBank::Scalar)?;
                self.out.u(watch.slot.into())?;
                self.out.u(watch.pcs.start)?;
                self.out.u(watch.pcs.end)?;
            }
        }
        Ok(())
    }

    fn reflection(&mut self, items: &[Item]) -> Result<(), Error> {
        self.out.count(items.len())?;
        for item in items {
            match &item.subject {
                Subject::Type(ty) => {
                    self.out.b(0)?;
                    self.ty(ty)?;
                }
                Subject::Function(id) => {
                    self.out.b(1)?;
                    self.f(*id)?;
                }
                Subject::Field(ty, i) => {
                    self.out.b(2)?;
                    self.ty(ty)?;
                    self.out.u(*i)?;
                }
                Subject::Variant(ty, i) => {
                    self.out.b(3)?;
                    self.ty(ty)?;
                    self.out.u(*i)?;
                }
                Subject::Method(ty, i) => {
                    self.out.b(4)?;
                    self.ty(ty)?;
                    self.out.u(*i)?;
                }
                Subject::Static(row) => {
                    self.out.b(5)?;
                    self.row(*row)?;
                }
                Subject::Parameter(id, i) => {
                    self.out.b(6)?;
                    self.f(*id)?;
                    self.out.u(*i)?;
                }
                Subject::Module(id) => {
                    self.out.b(7)?;
                    self.m(*id)?;
                }
            }
            self.text(&item.name)?;
            self.out.count(item.attributes.len())?;
            for (key, value) in &item.attributes {
                self.text(key)?;
                self.out.blob(value.as_bytes())?;
            }
        }
        Ok(())
    }

    fn reload(&mut self, reload: &Reload) -> Result<(), Error> {
        self.out.count(reload.recipes.len())?;
        for recipe in &reload.recipes {
            self.row(recipe.cell)?;
            self.out.blob(&recipe.direct)?;
            self.out.count(recipe.bindings.len())?;
            for key in &recipe.bindings {
                self.key(key)?;
            }
        }
        self.out.count(reload.demands.len())?;
        for demand in &reload.demands {
            check_cancel(self.out.cancel)?;
            match demand {
                Demand::Body(id) => {
                    self.out.b(0)?;
                    self.f(*id)?;
                }
                Demand::Layout(ty) => {
                    self.out.b(1)?;
                    self.ty(ty)?;
                }
                Demand::Dispatch(row) => {
                    self.out.b(2)?;
                    self.row(*row)?;
                }
                Demand::Import(row) => {
                    self.out.b(3)?;
                    self.row(*row)?;
                }
                Demand::Static(row) => {
                    self.out.b(4)?;
                    self.row(*row)?;
                }
            }
        }
        Ok(())
    }
}
