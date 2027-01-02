//! Compatibility of complete native replacements. Keep the installation ABI
//! independent of function wire order and of mutable implementation literals.
use super::{Directory, Error, Extension, VerifiedPatch, VerifiedPatchBodies, directory::CAPACITY};
use crate::{
    catalog::check,
    evidence::code,
    program::{
        CompactModule, CompactTarget, CompactVTable, ModuleRef,
        contract::{BodyRole, ExportTarget},
        sections::Reload,
    },
    verify::{Rule, VerifiedCompactProgram, VerifyError},
    wire::patch as codec,
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    exec_types::ConcreteFunctionIdentity, ids::FunctionRef, native_bundle::ReloadScope,
    updates::UpdateError,
};
use std::{collections::HashMap, sync::Arc};

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Contract {
    root: ModuleRef,
    modules: Vec<CompactModule>,
    targets: Vec<ConcreteFunctionIdentity>,
    reload: Reload,
    // A private trap carries the emitting image's word PC. Keep its
    // instruction boundaries as well as the resolved operands identical.
    fixed: HashMap<ConcreteFunctionIdentity, (code::Body, Vec<usize>)>,
}

impl Contract {
    fn capture(
        verified: &VerifiedCompactProgram,
        scope: &ReloadScope,
        cancel: &CancellationToken,
    ) -> Result<Self, Error> {
        let program = verified.program();
        let reload = program
            .reload
            .as_ref()
            .ok_or(Rule::Update.invalid("missing native reload evidence"))?
            .clone();
        let mut targets = Vec::new();
        let mut reference = |id: &mut FunctionRef| -> Result<(), VerifyError> {
            check(cancel)?;
            targets.try_reserve(1).map_err(|_| CAPACITY)?;
            targets.push(program.functions[id.index()].identity.clone());
            *id = FunctionRef::new(0);
            Ok(())
        };
        if let Some(mut id) = program.entry {
            reference(&mut id)?;
        }
        let mut modules = Vec::new();
        modules
            .try_reserve_exact(program.modules.len())
            .map_err(|_| CAPACITY)?;
        for original in &program.modules {
            check(cancel)?;
            let mut module = original.clone();
            // The verified module row order remains part of this contract.
            // Record function identities at each occurrence, never wire IDs.
            for cell in &mut module.statics {
                reference(&mut cell.initializer)?;
                for id in cell.permitted.iter_mut().flatten() {
                    reference(id)?;
                }
            }
            let mut public = Vec::new();
            for export in &mut module.exports {
                check(cancel)?;
                match &mut export.target {
                    ExportTarget::Function(id)
                    | ExportTarget::Member {
                        target: CompactTarget::Function(id),
                        ..
                    } => reference(id)?,
                    ExportTarget::Constant(row) => {
                        let value =
                            &program.modules[row.owner.index()].constants[row.index as usize];
                        row.index = u32::try_from(public.len()).map_err(|_| CAPACITY)?;
                        public.push(value.clone());
                    }
                    _ => {}
                }
            }
            module.constants = public;
            let methods = module.vtables.iter_mut().filter_map(|table| match table {
                CompactVTable::Definition(def) => Some(&mut def.targets),
                CompactVTable::Alias(_) => None,
            });
            for target in methods
                .chain(module.native_imports.iter_mut().map(|n| &mut n.callbacks))
                .flatten()
            {
                if let CompactTarget::Function(id) = target {
                    reference(id)?;
                }
            }
            modules.push(module);
        }
        let mut fixed = HashMap::new();
        for (wire, body) in program.functions.iter().enumerate() {
            check(cancel)?;
            if scope.writable(body.identity.module().package()) {
                continue;
            }
            let id = FunctionRef::new(wire);
            let evidence = code::body(verified, id, cancel).map_err(|err| match err {
                UpdateError::Cancelled => VerifyError::Cancelled,
                _ => Rule::Update.invalid("invalid sealed implementation"),
            })?;
            let words = verified
                .instructions(id)
                .expect("verified body")
                .iter()
                .map(|op| op.start_pc)
                .collect();
            fixed.try_reserve(1).map_err(|_| CAPACITY)?;
            Rule::Update.require(
                fixed
                    .insert(body.identity.clone(), (evidence, words))
                    .is_none(),
                "duplicate sealed identity",
            )?;
        }
        Ok(Self {
            root: program.root,
            modules,
            targets,
            reload,
            fixed,
        })
    }
}

impl Directory {
    /// Capture once at reloadable native installation. No executable lease
    /// or source is kept in the contract.
    pub fn mount(
        mut self,
        verified: &VerifiedCompactProgram,
        scope: ReloadScope,
        cancel: &CancellationToken,
    ) -> Result<Self, Error> {
        self.image = Some(Arc::new(Contract::capture(verified, &scope, cancel)?));
        Ok(self.with_scope(scope))
    }

    /// Resolve every ordinary application against the installed directory.
    /// Exact generated definitions instead belong to the new body graph.
    pub fn successor(
        &self,
        verified: VerifiedCompactProgram,
        scope: &ReloadScope,
        has_buffer: bool,
        cancel: &CancellationToken,
    ) -> Result<VerifiedPatch, Error> {
        check(cancel)?;
        Rule::Update.require(
            self.scope.as_ref() == Some(scope) && self.overflow == verified.program().overflow,
            "native scope or arithmetic policy changed",
        )?;
        let installed = self
            .image
            .as_deref()
            .ok_or(Rule::Update.invalid("no matching full image contract"))?;
        let mut slots = Vec::new();
        slots
            .try_reserve_exact(verified.program().functions.len())
            .map_err(|_| CAPACITY)?;
        let mut ordinary = 0;
        for body in &verified.program().functions {
            check(cancel)?;
            if body.role != BodyRole::Ordinary {
                slots.push(None);
                continue;
            }
            let old = self
                .installed
                .contract(&body.identity)
                .ok_or(Rule::Update.invalid("unknown native application"))?;
            Rule::Update.require(
                old.signature == body.signature && old.access == body.access,
                "native function contract changed",
            )?;
            slots.push(Some(old.slot));
            ordinary += 1;
        }
        Rule::Update.require(
            ordinary == self.installed.slot_count(),
            "missing installed application",
        )?;
        let candidate = Contract::capture(&verified, scope, cancel)?;
        Rule::Update.require(
            *installed == candidate,
            "native installation contract or sealed implementation changed",
        )?;
        let extension = Extension {
            base: self.predecessor,
            next: codec::replacement(self.predecessor, &verified, cancel)?,
            records: self.installed.clone(),
            storage: verified.storage_layouts().clone(),
            preserve_image: true,
        };
        Ok(VerifiedPatch {
            bodies: VerifiedPatchBodies {
                verified,
                has_buffer,
            },
            slots,
            extension,
            source_text: None,
        })
    }
}
