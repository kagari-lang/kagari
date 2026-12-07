//! Bounds on compact-owned records, without interpreting instruction words.

use super::{Error, check_cancel, function, module};
use crate::{
    compact::program::{
        CompactFunction, CompactModule, CompactProgram, CompactTarget, Origin, SlotBank,
        SwitchCase, TypedConstant,
    },
    program::ModuleRef,
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    decode_limits::{
        MAX_FUNCTIONS, MAX_INSTRUCTIONS, MAX_MODULES, MAX_NESTED_RECORDS, MAX_TABLE_RECORDS,
    },
    source::manifest::SourceManifest,
    updates::UpdateEvidence,
};
use kagari_types::scalar::BuiltinType;
use std::collections::HashSet;

pub(super) const MAX_BANK: usize = u16::MAX as usize;
pub(super) const MAX_SHORT_TABLE: usize = u16::MAX as usize;
pub(super) const MAX_WORDS: usize = MAX_INSTRUCTIONS;

pub(super) struct Bounds {
    pub(super) modules: usize,
    pub(super) functions: usize,
    records_left: usize,
    words_left: usize,
}

impl Bounds {
    pub(super) fn new(root: ModuleRef, modules: usize, functions: usize) -> Result<Self, Error> {
        limit(modules, MAX_MODULES, "modules")?;
        limit(functions, MAX_FUNCTIONS, "functions")?;
        require(root.index() < modules, "root module index")?;
        Ok(Self {
            modules,
            functions,
            records_left: MAX_TABLE_RECORDS - modules - functions,
            words_left: MAX_WORDS,
        })
    }

    pub(super) fn records(
        &mut self,
        count: usize,
        max: usize,
        label: &'static str,
    ) -> Result<(), Error> {
        limit(count, max, label)?;
        charge(&mut self.records_left, count, "total compact records")
    }

    pub(super) fn words(&mut self, count: usize) -> Result<(), Error> {
        charge(&mut self.words_left, count, "total function words")
    }

    pub(super) fn preflight(
        program: &CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<(), Error> {
        check_cancel(cancel)?;
        let mut bounds = Self::new(program.root, program.modules.len(), program.functions.len())?;
        for module in &program.modules {
            check_cancel(cancel)?;
            for (count, max, label) in [
                (
                    module.contract.native_declarations.len(),
                    MAX_TABLE_RECORDS,
                    "native declarations",
                ),
                (
                    module.contract.named_declarations.len(),
                    MAX_TABLE_RECORDS,
                    "named declarations",
                ),
                (
                    module.contract.function_origins.len(),
                    MAX_TABLE_RECORDS,
                    "function origins",
                ),
                (
                    module.contract.public_items.len(),
                    MAX_TABLE_RECORDS,
                    "public items",
                ),
                (
                    module.contract.private_types.len(),
                    MAX_TABLE_RECORDS,
                    "private types",
                ),
                (
                    module.contract.trait_references.len(),
                    MAX_NESTED_RECORDS,
                    "trait references",
                ),
                (
                    module.contract.trait_contracts.len(),
                    MAX_NESTED_RECORDS,
                    "trait contracts",
                ),
            ] {
                limit(count, max, label)?;
            }
            for table in &module.vtables {
                check_cancel(cancel)?;
                limit(
                    table.application.arguments.len(),
                    MAX_NESTED_RECORDS,
                    "interface arguments",
                )?;
            }
        }
        // Charge all compact-owned lengths before traversing types or collecting identities.
        module::measure(program, &mut bounds, cancel)?;
        function::measure(program, &mut bounds, cancel)?;
        bounds.evidence(&program.update_evidence, cancel)?;
        bounds.identities(program, cancel)?;
        for module in &program.modules {
            bounds.module(module, cancel)?;
        }
        for function in &program.functions {
            function_metadata(
                function,
                program.update_evidence.source_manifest.as_ref(),
                cancel,
            )?;
        }
        Ok(())
    }

    pub(super) fn identities(
        &self,
        program: &CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<(), Error> {
        let mut modules = HashSet::new();
        for module in &program.modules {
            check_cancel(cancel)?;
            require(module.identity.within_path_limit(), "module identity path")?;
            require(
                modules.insert(&module.identity),
                "duplicate module identity",
            )?;
        }
        for function in &program.functions {
            check_cancel(cancel)?;
            require(
                modules.contains(function.identity.declaration.module()),
                "function owner module",
            )?;
        }
        Ok(())
    }

    pub(super) fn evidence(
        &self,
        evidence: &UpdateEvidence,
        cancel: &CancellationToken,
    ) -> Result<(), Error> {
        limit(evidence.targets.len(), MAX_FUNCTIONS, "update targets")?;
        for target in &evidence.targets {
            check_cancel(cancel)?;
            require(
                (target.module as usize) < self.modules,
                "update target module index",
            )?;
            require(
                target.function.index() < self.functions,
                "update target function index",
            )?;
        }
        if let Some(manifest) = &evidence.source_manifest {
            manifest.validate_limits(cancel)?;
        }
        Ok(())
    }

    pub(super) fn module(
        &self,
        module: &CompactModule,
        cancel: &CancellationToken,
    ) -> Result<(), Error> {
        for dependency in &module.dependencies {
            check_cancel(cancel)?;
            require(dependency.index() < self.modules, "dependency module index")?;
        }
        for entry in &module.statics {
            check_cancel(cancel)?;
            require(
                entry.initializer.index() < self.functions,
                "static initializer index",
            )?;
        }
        for table in &module.vtables {
            for target in &table.targets {
                check_cancel(cancel)?;
                match target {
                    CompactTarget::Function(id) => {
                        require(id.index() < self.functions, "vtable function index")?
                    }
                    CompactTarget::Native(id) => require(
                        usize::from(*id) < module.native_imports.len(),
                        "vtable native index",
                    )?,
                }
            }
        }
        for value in &module.constants {
            check_cancel(cancel)?;
            constant(value)?;
        }
        Ok(())
    }
}

pub(super) fn limit(count: usize, max: usize, label: &'static str) -> Result<(), Error> {
    if count > max {
        Err(Error::Limit(label))
    } else {
        Ok(())
    }
}

pub(super) fn require(valid: bool, label: &'static str) -> Result<(), Error> {
    if valid {
        Ok(())
    } else {
        Err(Error::Invalid(label))
    }
}

fn charge(left: &mut usize, count: usize, label: &'static str) -> Result<(), Error> {
    *left = left.checked_sub(count).ok_or(Error::Limit(label))?;
    Ok(())
}

pub(super) fn constant(value: &TypedConstant) -> Result<(), Error> {
    require(value.is_canonical(), "typed constant payload")
}

pub(super) fn switch_case(case: &SwitchCase) -> Result<(), Error> {
    constant(&case.choice)?;
    require(
        case.choice.ty != BuiltinType::String,
        "non-scalar switch choice",
    )
}

pub(super) fn function_metadata(
    function: &CompactFunction,
    manifest: Option<&SourceManifest>,
    cancel: &CancellationToken,
) -> Result<(), Error> {
    let word_count = function.words.len();
    let mut previous = None;
    for entry in &function.debug.origins {
        check_cancel(cancel)?;
        require((entry.pc as usize) < word_count, "origin PC")?;
        require(previous.is_none_or(|pc| pc < entry.pc), "origin PC order")?;
        previous = Some(entry.pc);
        if let Origin::Source { file, span } = &entry.origin {
            let document = manifest
                .and_then(|manifest| manifest.documents.get(*file as usize))
                .ok_or(Error::Invalid("origin file index"))?;
            require(
                span.start <= span.end && u64::from(span.end) <= document.byte_length,
                "origin span",
            )?;
        }
    }
    for local in &function.debug.locals {
        check_cancel(cancel)?;
        let bank_len = match local.bank {
            SlotBank::Ref => function.refs.len(),
            SlotBank::Scalar => function.scalars.len(),
        };
        require(usize::from(local.slot) < bank_len, "debug local slot index")?;
        require(
            local.pcs.start < local.pcs.end && (local.pcs.end as usize) <= word_count,
            "debug local PC interval",
        )?;
    }
    for table in &function.switches {
        for case in &table.cases {
            check_cancel(cancel)?;
            switch_case(case)?;
        }
    }
    Ok(())
}
