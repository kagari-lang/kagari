use super::Writer;
use crate::{
    program::{
        CompactFunction, CompactProgram, LocalKind, Origin,
        sections::{Diagnostics, Item, Recipe, Reload, Subject},
    },
    wire::{Error, check_cancel, relocation::Relocation},
};
use kagari_exec::abi::representation::SlotBank;
use kagari_types::ty::Ty;
use std::collections::HashMap;

impl Writer<'_, '_> {
    pub(in crate::wire) fn sections(&mut self, program: &CompactProgram) -> Result<(), Error> {
        self.tools(
            program.source_manifest.as_ref(),
            program.functions.iter().enumerate(),
            program.reflection.as_deref(),
            program.reload.as_ref(),
            None,
        )
    }

    pub(super) fn tools<'a>(
        &mut self,
        debug: Option<&Diagnostics>,
        functions: impl Iterator<Item = (usize, &'a CompactFunction)> + Clone,
        reflection: Option<&[Item]>,
        reload: Option<&Reload>,
        core_types: Option<&HashMap<Ty, u32>>,
    ) -> Result<(), Error> {
        self.out.count(
            usize::from(debug.is_some())
                + usize::from(reflection.is_some())
                + usize::from(reload.is_some()),
        )?;
        if let Some(debug) = debug {
            let mut writer = Writer::new(self.pool, Relocation::global(), self.out.cancel);
            writer.debug(functions, debug)?;
            writer.pool.expansion.section();
            self.out.b(1)?;
            self.out.blob(&writer.out.bytes)?;
        } else {
            for (_, body) in functions {
                check_cancel(self.out.cancel)?;
                if !body.debug.origins.is_empty() || !body.debug.locals.is_empty() {
                    self.pool.expansion.normalized = true;
                    break;
                }
            }
        }
        if let Some(items) = reflection {
            let mut writer = Writer::new(self.pool, Relocation::global(), self.out.cancel);
            writer.reflection(items, core_types)?;
            writer.pool.expansion.section();
            self.out.b(2)?;
            self.out.blob(&writer.out.bytes)?;
        }
        if let Some(reload) = reload {
            self.publication(reload)?;
        }
        Ok(())
    }

    pub(in crate::wire) fn publication(&mut self, reload: &Reload) -> Result<(), Error> {
        let mut writer = Writer::new(self.pool, Relocation::global(), self.out.cancel);
        writer.reload(reload)?;
        writer.pool.expansion.section();
        self.out.b(3)?;
        self.out.blob(&writer.out.bytes)
    }

    fn debug<'a>(
        &mut self,
        functions: impl Iterator<Item = (usize, &'a CompactFunction)> + Clone,
        debug: &Diagnostics,
    ) -> Result<(), Error> {
        self.out.count(debug.documents.len())?;
        for document in &debug.documents {
            self.text(&document.uri)?;
            self.out.u(document.byte_length)?;
            self.out.bytes(&document.fingerprint)?;
        }
        let maps = functions.clone().filter(|(_, f)| {
            !f.debug.locals.is_empty()
                || f.debug
                    .origins
                    .iter()
                    .any(|p| matches!(p.origin, Origin::Source { .. }))
        });
        self.out.count(maps.count())?;
        for (i, body) in functions {
            check_cancel(self.out.cancel)?;
            let spans = body.debug.origins.iter().filter_map(|p| match &p.origin {
                Origin::Source { file, span } => Some((p.pc, *file, span)),
                Origin::Synthetic => None,
            });
            // F6 omits synthetic origins, even when the entire map disappears.
            let count = spans.clone().count();
            self.pool.expansion.normalized |= count != body.debug.origins.len();
            if count == 0 && body.debug.locals.is_empty() {
                continue;
            }
            self.out.index(i)?;
            self.out.count(count)?;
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
                self.out.b(match watch.kind {
                    LocalKind::Local => 0,
                    LocalKind::Parameter => 1,
                    LocalKind::Capture => 2,
                })?;
                self.out.flag(watch.mutable)?;
                self.out.u(watch.depth)?;
            }
        }
        Ok(())
    }

    fn reflection(
        &mut self,
        items: &[Item],
        core_types: Option<&HashMap<Ty, u32>>,
    ) -> Result<(), Error> {
        // Tools may refer to a Core type but must never insert one.
        let ty_id = |writer: &mut Self, ty: &Ty| match core_types {
            Some(types) => writer
                .out
                .u(*types.get(ty).ok_or(Error::Invalid("unknown Core type"))?),
            None => writer.ty(ty),
        };
        self.out.count(items.len())?;
        for item in items {
            check_cancel(self.out.cancel)?;
            match &item.subject {
                Subject::Type(ty) => {
                    self.out.b(0)?;
                    ty_id(self, ty)?;
                }
                Subject::Function(id) => {
                    self.out.b(1)?;
                    self.f(*id)?;
                }
                Subject::Field(ty, i) => {
                    self.out.b(2)?;
                    ty_id(self, ty)?;
                    self.out.u(*i)?;
                }
                Subject::Variant(ty, i) => {
                    self.out.b(3)?;
                    ty_id(self, ty)?;
                    self.out.u(*i)?;
                }
                Subject::Method(ty, i) => {
                    self.out.b(4)?;
                    ty_id(self, ty)?;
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

    pub(super) fn recipes(&mut self, recipes: &[Recipe]) -> Result<(), Error> {
        self.out.count(recipes.len())?;
        for recipe in recipes {
            self.row(recipe.cell)?;
            self.out.blob(&recipe.direct)?;
            self.out.count(recipe.bindings.len())?;
            for key in &recipe.bindings {
                self.key(key)?;
            }
        }
        Ok(())
    }

    fn reload(&mut self, reload: &Reload) -> Result<(), Error> {
        self.recipes(&reload.recipes)?;
        self.types(&reload.extra_layouts)
    }
}
