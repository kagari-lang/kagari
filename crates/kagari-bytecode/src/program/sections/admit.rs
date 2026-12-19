//! Reject a bad optional feature locally. These checks cannot admit an instruction.

use super::{Demand, Reload, Subject};
use crate::{
    catalog::check,
    program::{
        CompactProgram, FuncDebugInfo, ModuleRef, Origin,
        contract::{BodyRole, Row, Shape},
    },
    verify::VerifyError,
    word::{Opcode, decode_at},
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{abi::representation::SlotBank, decode_limits::MAX_INSTRUCTIONS};
use kagari_types::ty::{Ty, TyKind};
use std::collections::{HashMap, HashSet};

impl CompactProgram {
    pub(crate) fn admit_sections(&mut self, cancel: &CancellationToken) -> Result<(), VerifyError> {
        if !self.valid_diagnostics(cancel)? {
            self.source_manifest = None;
            for body in &mut self.functions {
                check(cancel)?;
                body.debug = FuncDebugInfo::default();
            }
        }
        if self.reload.is_none() && self.reflection.is_none() {
            return Ok(());
        }
        let mut types = HashMap::new();
        for module in &self.modules {
            for layout in &module.layouts {
                check(cancel)?;
                let fields = match &layout.shape {
                    Shape::Structure(item) => Members::Fields(item.fields.len()),
                    Shape::Enumeration { layout, .. } => Members::Variants(layout.variants.len()),
                    Shape::Service { .. } => Members::Service,
                };
                types.insert(layout.ty(), fields);
            }
            for view in &module.interfaces {
                check(cancel)?;
                types.insert(
                    Ty::interface(view.interface.clone()),
                    Members::Methods(view.methods.len()),
                );
            }
        }
        if let Some(section) = &self.reload
            && !self.valid_reload(section, &types, cancel)?
        {
            self.reload = None;
        }
        if let Some(items) = &self.reflection {
            let mut subjects = HashSet::new();
            let mut seen_types = HashSet::new();
            let mut valid = true;
            for item in items {
                check(cancel)?;
                valid &= subjects.insert(&item.subject);
                valid &= match &item.subject {
                    Subject::Type(ty) => valid_type(ty, &types, &mut seen_types, cancel)?,
                    Subject::Function(id) => id.index() < self.functions.len(),
                    Subject::Field(ty, i) => {
                        matches!(types.get(ty), Some(Members::Fields(n)) if (*i as usize) < *n)
                    }
                    Subject::Variant(ty, i) => {
                        matches!(types.get(ty), Some(Members::Variants(n)) if (*i as usize) < *n)
                    }
                    Subject::Method(ty, i) => {
                        matches!(types.get(ty), Some(Members::Methods(n)) if (*i as usize) < *n)
                    }
                    Subject::Static(row) => self
                        .modules
                        .get(row.owner.index())
                        .is_some_and(|module| (row.index as usize) < module.statics.len()),
                    Subject::Parameter(id, i) => self
                        .functions
                        .get(id.index())
                        .is_some_and(|body| (*i as usize) < body.signature.params.len()),
                    Subject::Module(id) => id.index() < self.modules.len(),
                };
                let mut keys = HashSet::new();
                for (key, _) in &item.attributes {
                    check(cancel)?;
                    valid &= keys.insert(key);
                }
            }
            if !valid {
                self.reflection = None;
            }
        }
        Ok(())
    }

    fn valid_reload(
        &self,
        reload: &Reload,
        types: &HashMap<Ty, Members>,
        cancel: &CancellationToken,
    ) -> Result<bool, VerifyError> {
        let mut seen_types = HashSet::new();
        let mut defining = HashSet::new();
        let mut modules = HashSet::new();
        for (owner, module) in self.modules.iter().enumerate() {
            modules.insert(&module.identity);
            for (index, cell) in module.statics.iter().enumerate() {
                check(cancel)?;
                if cell.contract.supplier == module.identity {
                    defining.insert(Row::new(ModuleRef::new(owner), index));
                }
            }
        }
        for recipe in &reload.recipes {
            check(cancel)?;
            if !defining.remove(&recipe.cell) || recipe.direct.is_empty() {
                return Ok(false);
            }
            for key in &recipe.bindings {
                check(cancel)?;
                if key.symbol.is_empty() || !modules.contains(&key.owner) {
                    return Ok(false);
                }
                for ty in &key.arguments {
                    if !valid_type(ty, types, &mut seen_types, cancel)? {
                        return Ok(false);
                    }
                }
            }
        }
        for demand in &reload.demands {
            check(cancel)?;
            let valid = match demand {
                Demand::Body(id) => self
                    .functions
                    .get(id.index())
                    .is_some_and(|b| b.role == BodyRole::Ordinary),
                Demand::Layout(ty) => valid_type(ty, types, &mut seen_types, cancel)?,
                Demand::Dispatch(row) => self
                    .modules
                    .get(row.owner.index())
                    .is_some_and(|module| (row.index as usize) < module.vtables.len()),
                Demand::Import(row) => self
                    .modules
                    .get(row.owner.index())
                    .is_some_and(|module| (row.index as usize) < module.native_imports.len()),
                Demand::Static(row) => self
                    .modules
                    .get(row.owner.index())
                    .is_some_and(|module| (row.index as usize) < module.statics.len()),
            };
            if !valid {
                return Ok(false);
            }
        }
        Ok(defining.is_empty())
    }

    fn valid_diagnostics(&self, cancel: &CancellationToken) -> Result<bool, VerifyError> {
        let docs = self.source_manifest.as_ref().map(|m| &m.documents);
        if docs.is_some_and(|docs| docs.iter().any(|d| d.uri.len() > 4096)) {
            return Ok(false);
        }
        let mut words = MAX_INSTRUCTIONS;
        for body in &self.functions {
            check(cancel)?;
            if body.debug.locals.is_empty() && body.debug.origins.is_empty() {
                continue;
            }
            words = words
                .checked_sub(body.words.len())
                .ok_or(VerifyError::Limit("instruction words"))?;
            let mut positions = vec![0u8; body.words.len()];
            let mut pc = 0;
            while pc < body.words.len() {
                check(cancel)?;
                let Ok(op) = decode_at(&body.words, pc) else {
                    return Ok(false);
                };
                if !matches!(op.opcode, Opcode::CaptureRef | Opcode::CaptureScalar) {
                    positions[pc] = 1;
                }
                if let Some(poll) = op.for_loop_back_edge_origin_pc() {
                    positions[poll] = 2;
                }
                pc = op.next_pc;
            }
            let mut last = None;
            for point in &body.debug.origins {
                check(cancel)?;
                if last.is_some_and(|prev| prev >= point.pc)
                    || positions.get(point.pc as usize).is_none_or(|pos| *pos == 0)
                {
                    return Ok(false);
                }
                last = Some(point.pc);
                if let Origin::Source { file, span } = &point.origin
                    && (span.start > span.end
                        || docs
                            .and_then(|ds| ds.get(*file as usize))
                            .is_none_or(|doc| span.end > doc.byte_length))
                {
                    return Ok(false);
                }
            }
            for watch in &body.debug.locals {
                check(cancel)?;
                let limit = match watch.bank {
                    SlotBank::Ref => body.refs.len(),
                    SlotBank::Scalar => body.scalars.len(),
                };
                if usize::from(watch.slot) >= limit
                    || watch.pcs.is_empty()
                    || positions.get(watch.pcs.start as usize) != Some(&1)
                    || (watch.pcs.end as usize != body.words.len()
                        && positions.get(watch.pcs.end as usize) != Some(&1))
                {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
}

enum Members {
    Fields(usize),
    Variants(usize),
    Methods(usize),
    Service,
}

// F6: a structural type can hide a missing nominal definition. A section
// has its own visited set so that a failed feature cannot vouch for another.
fn valid_type(
    ty: &Ty,
    definitions: &HashMap<Ty, Members>,
    seen: &mut HashSet<Ty>,
    cancel: &CancellationToken,
) -> Result<bool, VerifyError> {
    let mut pending = vec![ty.clone()];
    while let Some(item) = pending.pop() {
        check(cancel)?;
        if !seen.insert(item.clone()) {
            continue;
        }
        match item.kind() {
            // The executable catalog validates definition contents once.
            TyKind::Host(_)
            | TyKind::Enum(_)
            | TyKind::Struct(_)
            | TyKind::NativeObject(_)
            | TyKind::Trait(_) => {
                if !definitions.contains_key(&item) {
                    return Ok(false);
                }
            }
            _ if !item.is_concrete() => return Ok(false),
            _ => item.for_each_child(|ty| pending.push(ty.clone())),
        }
    }
    Ok(true)
}
