//! Normalize all graph-scoped slots before recording a module or body.
//! Import order is first use within one record. Source indices belong to the
//! graph manifest, so they also travel separately from reusable body bytes.

use crate::wire::{Error, check_cancel};
use crate::{
    program::{CompactFunction, CompactModule, CompactTarget, ModuleRef, Origin},
    word::{self, MAX_INDEX24, Operands},
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::ids::FunctionRef;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Imports {
    pub(super) modules: Vec<u32>,
    pub(super) functions: Vec<u32>,
    pub(super) files: Vec<u32>,
}

enum Table<'a> {
    Emit(&'a mut Vec<u32>, HashMap<u32, u32>),
    Resolve(&'a [u32], usize),
}

impl Table<'_> {
    fn apply(&mut self, slot: u32) -> Result<u32, Error> {
        match self {
            Self::Emit(indices, slots) => Ok(*slots.entry(slot).or_insert_with(|| {
                indices.push(slot);
                (indices.len() - 1) as u32
            })),
            Self::Resolve(indices, used) => {
                let index = slot as usize;
                if index > *used {
                    return Err(Error::Invalid("noncanonical import slot"));
                }
                let id = indices
                    .get(index)
                    .ok_or(Error::Invalid("missing import slot"))?;
                *used = (*used).max(index + 1);
                Ok(*id)
            }
        }
    }

    fn finish(self) -> Result<(), Error> {
        if let Self::Resolve(indices, used) = self
            && indices.len() != used
        {
            return Err(Error::Invalid("unused import slot"));
        }
        Ok(())
    }
}

pub(super) struct Relocation<'a> {
    modules: Table<'a>,
    functions: Table<'a>,
    files: Table<'a>,
}

impl<'a> Relocation<'a> {
    pub(super) fn emit(imports: &'a mut Imports) -> Self {
        Self {
            modules: Table::Emit(&mut imports.modules, HashMap::new()),
            functions: Table::Emit(&mut imports.functions, HashMap::new()),
            files: Table::Emit(&mut imports.files, HashMap::new()),
        }
    }

    pub(super) fn resolve(imports: &'a Imports) -> Self {
        Self {
            modules: Table::Resolve(&imports.modules, 0),
            functions: Table::Resolve(&imports.functions, 0),
            files: Table::Resolve(&imports.files, 0),
        }
    }

    fn finish(self) -> Result<(), Error> {
        self.modules.finish()?;
        self.functions.finish()?;
        self.files.finish()
    }

    pub(super) fn module(
        mut self,
        module: &mut CompactModule,
        cancel: &CancellationToken,
    ) -> Result<(), Error> {
        for id in &mut module.dependencies {
            check_cancel(cancel)?;
            *id = ModuleRef::new(self.modules.apply(id.index() as u32)? as usize);
        }
        let mut map = |id: &mut FunctionRef| -> Result<(), Error> {
            check_cancel(cancel)?;
            *id = FunctionRef::new(self.functions.apply(id.index() as u32)? as usize);
            Ok(())
        };
        for item in &mut module.statics {
            map(&mut item.initializer)?;
        }
        for table in &mut module.vtables {
            for target in &mut table.targets {
                if let CompactTarget::Function(id) = target {
                    map(id)?;
                }
            }
        }
        self.finish()
    }

    pub(super) fn body(
        mut self,
        body: &mut CompactFunction,
        cancel: &CancellationToken,
    ) -> Result<(), Error> {
        let mut pc = 0;
        while pc < body.words.len() {
            check_cancel(cancel)?;
            // Malformed opcodes have no well-defined continuation. Leave the
            // suffix for the independent verifier, which must reject the body.
            let Ok(instruction) = word::decode_at(&body.words, pc) else {
                break;
            };
            pc = instruction.next_pc;
            if let Operands::CallDirect { target, .. }
            | Operands::MakeClosure { target, .. }
            | Operands::MakeFuture { target, .. } = instruction.operands
            {
                let slot = self.functions.apply(target)?;
                if slot > MAX_INDEX24 {
                    return Err(Error::Limit("relocated function index"));
                }
                let extension = &mut body.words[pc - 1].0;
                *extension = (*extension & !MAX_INDEX24) | slot;
            }
        }
        for entry in &mut body.debug.origins {
            check_cancel(cancel)?;
            if let Origin::Source { file, .. } = &mut entry.origin {
                *file = self.files.apply(*file)?;
            }
        }
        self.finish()
    }
}
