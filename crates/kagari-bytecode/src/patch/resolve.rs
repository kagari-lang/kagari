//! Bind keys before visiting bodies. Local F is reassigned only in decoded
//! instructions and records. No installed slot is written to portable words.

use super::{
    Authority, Directory, Error, Extension, Function, Operands, Patch, Reference, VerifiedPatch,
    codec,
    directory::{CAPACITY, Contract, Records},
    grants, scope, tables,
};
use crate::{
    catalog::check,
    program::{
        CompactProgram, CompactTarget, CompactVTable, ModuleRef,
        contract::{BodyRole, ExportTarget, Row},
        sections::{Demand, Reload, Subject},
    },
    verify::{self, Record, Rule, VerifyError},
    word::{DecodedInstruction, Operands as Fields},
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_exec::ids::FunctionRef;
use std::collections::{HashMap, HashSet};

struct Functions {
    map: Vec<FunctionRef>,
    slots: Vec<Option<FunctionRef>>,
    original: Vec<usize>,
    references: Vec<Reference>,
    decoded: Vec<Vec<DecodedInstruction>>,
}

impl Functions {
    fn bind(
        base: &Directory,
        patch: &mut Patch,
        decoded: Vec<Vec<DecodedInstruction>>,
        owners: &HashMap<ModuleIdentity, ModuleRef>,
        records: &mut Records,
        authority: &impl Authority,
        cancel: &CancellationToken,
    ) -> Result<Self, VerifyError> {
        let count = patch.functions.len();
        u32::try_from(count).map_err(|_| CAPACITY)?;
        let supplied = patch
            .functions
            .iter()
            .filter(|f| f.body().is_some())
            .count();
        let mut seen = HashSet::new();
        let mut map = Vec::new();
        let mut slots = Vec::new();
        let mut original = Vec::new();
        let mut references = Vec::new();
        seen.try_reserve(count).map_err(|_| CAPACITY)?;
        map.try_reserve_exact(count).map_err(|_| CAPACITY)?;
        slots.try_reserve_exact(count).map_err(|_| CAPACITY)?;
        slots.resize(count, None);
        original.try_reserve_exact(supplied).map_err(|_| CAPACITY)?;
        references
            .try_reserve_exact(count - supplied)
            .map_err(|_| CAPACITY)?;
        for (index, function) in patch.functions.iter_mut().enumerate() {
            check(cancel)?;
            let id = function.identity();
            Rule::Update.require(seen.insert(id.clone()), "duplicate patch application")?;
            let owner = *owners
                .get(id.module())
                .ok_or(Rule::Link.invalid("patch function owner"))?;
            let old = base.installed.functions.get(id);
            if let Function::Reference(id) = function {
                let contract = old.ok_or(Rule::Link.invalid("unknown installed function"))?;
                let local = supplied + references.len();
                map.push(FunctionRef::new(local));
                slots[local] = Some(contract.slot);
                references.push(Reference {
                    owner,
                    identity: id.clone(),
                    signature: contract.signature.clone(),
                    access: contract.access,
                });
                continue;
            }
            Rule::Link.require(
                authority.writable(function.identity().module()),
                "unauthorized function owner",
            )?;
            let local = original.len();
            map.push(FunctionRef::new(local));
            original.push(index);
            match function {
                Function::Reference(_) => unreachable!(),
                Function::Replace(body) => {
                    let old = old.ok_or(Rule::Update.invalid("unknown replacement"))?;
                    Rule::Update.require(
                        body.role == BodyRole::Ordinary && body.signature == old.signature,
                        "replacement contract",
                    )?;
                    body.access = old.access;
                    slots[local] = Some(old.slot);
                }
                Function::Add(body) => {
                    if body.role == BodyRole::Ordinary {
                        Rule::Update.require(old.is_none(), "installed function collision")?;
                        let next = base
                            .installed
                            .functions
                            .len()
                            .checked_add(records.functions.len())
                            .ok_or(CAPACITY)?;
                        u32::try_from(next).map_err(|_| CAPACITY)?;
                        let slot = FunctionRef::new(next);
                        slots[local] = Some(slot);
                        records.functions.try_reserve(1).map_err(|_| CAPACITY)?;
                        records.functions.insert(
                            body.identity.clone(),
                            Contract {
                                slot,
                                signature: body.signature.clone(),
                                access: body.access,
                            },
                        );
                    }
                }
            }
        }
        Ok(Self {
            map,
            slots,
            original,
            references,
            decoded,
        })
    }

    fn remap(
        &mut self,
        patch: &mut Patch,
        facts: &Operands,
        cancel: &CancellationToken,
    ) -> Result<(), VerifyError> {
        let f = |id: &mut FunctionRef| -> Result<(), VerifyError> {
            *id = *self
                .map
                .get(id.index())
                .ok_or(Rule::Link.invalid("patch function index"))?;
            Ok(())
        };
        let target = |item: &mut CompactTarget| -> Result<(), VerifyError> {
            if let CompactTarget::Function(id) = item {
                f(id)?;
            }
            Ok(())
        };
        let mut body = 0;
        for (i, entry) in patch.functions.iter().enumerate() {
            check(cancel)?;
            if entry.body().is_none() {
                continue;
            }
            self.decoded.swap(body, i);
            for op in &mut self.decoded[body] {
                check(cancel)?;
                if let Fields::CallDirect { target, .. }
                | Fields::MakeClosure { target, .. }
                | Fields::MakeFuture { target, .. } = &mut op.operands
                {
                    *target = self
                        .map
                        .get(*target as usize)
                        .ok_or_else(|| {
                            Rule::Link
                                .invalid("patch call target")
                                .at(Record::Function(i))
                                .at_pc(op.start_pc)
                        })?
                        .index() as u32;
                }
            }
            body += 1;
        }
        self.decoded.truncate(body);
        for (owner, part) in patch.modules.iter_mut().enumerate() {
            let module = &mut part.module;
            for (i, cell) in module.statics.iter_mut().enumerate() {
                check(cancel)?;
                if !facts.cells.contains(&Row::new(ModuleRef::new(owner), i)) {
                    f(&mut cell.initializer)?;
                }
                for id in cell.permitted.iter_mut().flatten() {
                    check(cancel)?;
                    f(id)?;
                }
            }
            for table in &mut module.vtables {
                if let CompactVTable::Definition(table) = table {
                    for binding in &mut table.targets {
                        check(cancel)?;
                        target(binding)?;
                    }
                }
            }
            for import in &mut module.native_imports {
                for callback in &mut import.callbacks {
                    check(cancel)?;
                    target(callback)?;
                }
            }
            for export in &mut module.exports {
                check(cancel)?;
                match &mut export.target {
                    ExportTarget::Function(id) => f(id)?,
                    ExportTarget::Member {
                        target: binding, ..
                    } => target(binding)?,
                    _ => {}
                }
            }
        }
        for item in patch.reflection.iter_mut().flatten() {
            check(cancel)?;
            if let Subject::Function(id) | Subject::Parameter(id, _) = &mut item.subject
                && f(id).is_err()
            {
                patch.reflection = None;
                break;
            }
        }
        Ok(())
    }
}

impl Directory {
    pub(super) fn resolve(
        &self,
        mut patch: Patch,
        next: [u8; 32],
        decoded: Vec<Vec<DecodedInstruction>>,
        authority: &impl Authority,
        has_buffer: bool,
        cancel: &CancellationToken,
    ) -> Result<VerifiedPatch, Error> {
        check(cancel)?;
        codec::check_source(&mut patch, cancel)?;
        let mut records = Records::default();
        let mut facts = Operands::default();
        let mut owners = scope::owners(self, &patch, authority, &mut facts, cancel)?;
        let mut functions = Functions::bind(
            self,
            &mut patch,
            decoded,
            &owners,
            &mut records,
            authority,
            cancel,
        )?;
        let grants = grants::resolve(
            &patch,
            &functions.decoded,
            |row| {
                let key = patch.modules[row.owner.index()]
                    .cell_refs
                    .get(row.index as usize)?;
                self.installed.grants.get(key).map(|g| g.installed())
            },
            |row, permitted| authority.lexical(&patch, row, permitted),
            cancel,
        )?;
        tables::resolve(self, &mut patch, &mut facts, &mut owners, authority, cancel)?;
        scope::operands(
            &self.installed,
            &mut patch,
            &mut facts,
            &mut records,
            grants,
            cancel,
        )?;
        functions.remap(&mut patch, &facts, cancel)?;
        scope::types(self, &mut patch, &mut owners, &mut facts, cancel)?;
        let program = CompactProgram {
            overflow: self.overflow,
            root: ModuleRef::default(),
            modules: patch.modules.into_iter().map(|p| p.module).collect(),
            functions: patch
                .functions
                .into_iter()
                .filter_map(|function| match function {
                    Function::Reference(_) => None,
                    Function::Add(body) | Function::Replace(body) => Some(body),
                })
                .collect(),
            entry: None,
            source_manifest: patch.source_manifest,
            reflection: patch.reflection,
            reload: Some(Reload {
                recipes: patch.recipes,
                demands: patch
                    .extra_layouts
                    .into_iter()
                    .map(Demand::Layout)
                    .collect(),
            }),
        };
        let verify::CheckedBodies { parts, local_roots } = verify::verify_patch(
            program,
            &functions.references,
            &facts,
            functions.decoded,
            has_buffer,
            cancel,
        )
        .map_err(|mut error| {
            if let VerifyError::InvalidProduct { site, .. } = &mut error
                && let Record::Function(index) = &mut site.record
                && let Some(original) = functions.original.get(*index)
            {
                *index = *original;
            }
            error
        })?;
        records.capture(
            &parts.program,
            &functions.references,
            &facts,
            Some(&self.installed),
            cancel,
        )?;
        let source_text = parts
            .program
            .source_manifest
            .as_ref()
            .and(patch.source_text);
        Ok(VerifiedPatch {
            local_roots,
            parts,
            slots: functions.slots,
            extension: Extension {
                base: self.predecessor,
                next,
                records,
            },
            source_text,
        })
    }
}
