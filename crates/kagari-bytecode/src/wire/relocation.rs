//! F5 dictionaries. Encountering the next local index advances the cursor.
//! Revisiting a previous index leaves it unchanged. A gap is always invalid.

use super::{
    COUNT, Error, check_cancel,
    io::{Input, Output, reserve},
    require,
};
use crate::word::{self, CompactOp, MAX_INDEX24, Operands};
use kagari_base::cancellation::CancellationToken;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, Default)]
pub(super) struct Maps {
    pub(super) strings: Vec<u32>,
    pub(super) modules: Vec<u32>,
    pub(super) types: Vec<u32>,
    pub(super) functions: Vec<u32>,
}

impl Maps {
    pub(super) fn read(input: &mut Input<'_, '_>) -> Result<Self, Error> {
        fn entries(input: &mut Input<'_, '_>) -> Result<Vec<u32>, Error> {
            let mut seen = HashSet::new();
            input.list(COUNT, |input| {
                let id = input.u()?;
                require(seen.insert(id), "duplicate relocation target")?;
                Ok(id)
            })
        }
        Ok(Self {
            strings: entries(input)?,
            modules: entries(input)?,
            types: entries(input)?,
            functions: entries(input)?,
        })
    }

    pub(super) fn write(&self, out: &mut Output<'_>) -> Result<(), Error> {
        for values in [&self.strings, &self.modules, &self.types, &self.functions] {
            out.count(values.len())?;
            for &id in values {
                out.u(id)?;
            }
        }
        Ok(())
    }
}

enum Dictionary<'a> {
    Global,
    Local(&'a mut Vec<u32>, HashMap<u32, u32>),
    Resolve(&'a [u32], usize),
}

impl Dictionary<'_> {
    fn apply(&mut self, id: u32) -> Result<u32, Error> {
        match self {
            Self::Global => Ok(id),
            Self::Local(ids, map) => {
                if let Some(&index) = map.get(&id) {
                    return Ok(index);
                }
                let index =
                    u32::try_from(ids.len()).map_err(|_| Error::Limit("relocation index"))?;
                reserve(ids, 1)?;
                map.try_reserve(1).map_err(|_| Error::Limit("allocation"))?;
                ids.push(id);
                map.insert(id, index);
                Ok(index)
            }
            Self::Resolve(ids, used) => {
                let index = id as usize;
                require(index <= *used, "noncanonical relocation order")?;
                let &slot = ids
                    .get(index)
                    .ok_or(Error::Invalid("missing relocation index"))?;
                *used = (*used).max(index + 1);
                Ok(slot)
            }
        }
    }
}

pub(super) struct Relocation<'a> {
    strings: Dictionary<'a>,
    modules: Dictionary<'a>,
    types: Dictionary<'a>,
    functions: Dictionary<'a>,
}

impl<'a> Relocation<'a> {
    pub(super) fn global() -> Self {
        Self {
            strings: Dictionary::Global,
            modules: Dictionary::Global,
            types: Dictionary::Global,
            functions: Dictionary::Global,
        }
    }

    pub(super) fn local(maps: &'a mut Maps) -> Self {
        Self {
            strings: Dictionary::Local(&mut maps.strings, HashMap::new()),
            modules: Dictionary::Local(&mut maps.modules, HashMap::new()),
            types: Dictionary::Local(&mut maps.types, HashMap::new()),
            functions: Dictionary::Local(&mut maps.functions, HashMap::new()),
        }
    }

    pub(super) fn resolve(maps: &'a Maps) -> Self {
        Self {
            strings: Dictionary::Resolve(&maps.strings, 0),
            modules: Dictionary::Resolve(&maps.modules, 0),
            types: Dictionary::Resolve(&maps.types, 0),
            functions: Dictionary::Resolve(&maps.functions, 0),
        }
    }

    pub(super) fn finish(self) -> Result<(), Error> {
        for table in [self.strings, self.modules, self.types, self.functions] {
            if let Dictionary::Resolve(ids, used) = table {
                require(used == ids.len(), "unused relocation index")?;
            }
        }
        Ok(())
    }

    pub(super) fn string(&mut self, id: u32) -> Result<u32, Error> {
        self.strings.apply(id)
    }

    pub(super) fn module(&mut self, id: u32) -> Result<u32, Error> {
        self.modules.apply(id)
    }

    pub(super) fn ty(&mut self, id: u32) -> Result<u32, Error> {
        self.types.apply(id)
    }

    pub(super) fn function(&mut self, id: u32) -> Result<u32, Error> {
        self.functions.apply(id)
    }

    /// Write translated extensions in order without cloning the entire body.
    pub(super) fn write_words(
        &mut self,
        words: &[CompactOp],
        output: &mut Output<'_>,
    ) -> Result<(), Error> {
        let mut pc = 0;
        while pc < words.len() {
            check_cancel(output.cancel)?;
            let Ok(op) = word::decode_at(words, pc) else {
                break;
            };
            let last = op.next_pc - 1;
            for word in &words[pc..last] {
                output.w(word.0)?;
            }
            output.w(self.extension(op.operands, words[last])?.0)?;
            pc = op.next_pc;
        }
        // An editable graph may still contain malformed code. Its independent
        // verifier owns opcode rejection.
        for chunk in words[pc..].chunks(4096) {
            check_cancel(output.cancel)?;
            for word in chunk {
                output.w(word.0)?;
            }
        }
        Ok(())
    }

    pub(super) fn words(
        &mut self,
        words: &mut [CompactOp],
        cancel: &CancellationToken,
    ) -> Result<(), Error> {
        let mut pc = 0;
        while pc < words.len() {
            check_cancel(cancel)?;
            let Ok(op) = word::decode_at(words, pc) else {
                break;
            };
            pc = op.next_pc;
            words[pc - 1] = self.extension(op.operands, words[pc - 1])?;
        }
        Ok(())
    }

    fn extension(&mut self, operands: Operands, word: CompactOp) -> Result<CompactOp, Error> {
        if let Operands::CallDirect { target, .. }
        | Operands::MakeClosure { target, .. }
        | Operands::MakeFuture { target, .. } = operands
        {
            let id = self.function(target)?;
            require(id <= MAX_INDEX24, "relocated function index")?;
            return Ok(CompactOp((word.0 & !MAX_INDEX24) | id));
        }
        Ok(word)
    }
}
