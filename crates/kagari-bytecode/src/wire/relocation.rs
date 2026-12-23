//! F5 dictionaries. Encountering the next local index advances the cursor.
//! Revisiting a previous index leaves it unchanged. A gap is always invalid.

use super::{
    COUNT, Error, check_cancel,
    io::{Input, Output, reserve},
    require,
};
use crate::word::{self, CompactOp, DecodedInstruction, MAX_INDEX24, Operands};
use kagari_base::cancellation::CancellationToken;
use std::collections::HashMap;

#[derive(Clone, Debug, Default)]
pub(super) struct Maps {
    pub(super) strings: Vec<u32>,
    pub(super) modules: Vec<u32>,
    pub(super) types: Vec<u32>,
    pub(super) functions: Vec<u32>,
}

impl Maps {
    pub(super) fn clear(&mut self) {
        self.strings.clear();
        self.modules.clear();
        self.types.clear();
        self.functions.clear();
    }

    pub(super) fn entries(input: &mut Input<'_, '_>, bound: usize) -> Result<Vec<u32>, Error> {
        let count = input.count(COUNT)?;
        let mut ids = Vec::new();
        let mut local = Dictionary::Local(&mut ids, HashMap::new());
        for index in 0..count {
            if index % 256 == 0 {
                check_cancel(input.cancel)?;
            }
            let id = input.u()?;
            require((id as usize) < bound, "relocation target index")?;
            // Reuse first-use numbering. A duplicate returns its earlier slot.
            require(
                local.apply(id)? as usize == index,
                "duplicate relocation target",
            )?;
        }
        Ok(ids)
    }

    pub(super) fn read(input: &mut Input<'_, '_>) -> Result<Self, Error> {
        Ok(Self {
            strings: Self::entries(input, COUNT)?,
            modules: Self::entries(input, COUNT)?,
            types: Self::entries(input, COUNT)?,
            functions: Self::entries(input, COUNT)?,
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
                // Small first-use lists are already their own reverse index.
                // Build the lookup only once, when a longer list needs it.
                const LINEAR: usize = 8;
                if ids.len() <= LINEAR {
                    if let Some(i) = ids.iter().position(|&slot| slot == id) {
                        return Ok(i as u32);
                    }
                    if ids.len() < LINEAR {
                        reserve(ids, 1)?;
                        ids.push(id);
                        return Ok((ids.len() - 1) as u32);
                    }
                    map.try_reserve(LINEAR)
                        .map_err(|_| Error::Limit("allocation"))?;
                    map.extend(ids.iter().enumerate().map(|(i, &slot)| (slot, i as u32)));
                } else if let Some(&index) = map.get(&id) {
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

    pub(super) fn edit(ids: &'a mut Vec<u32>) -> Self {
        Self {
            functions: Dictionary::Local(ids, HashMap::new()),
            ..Self::global()
        }
    }

    /// Only the Edit-local ordinal occupies the low 24 bits. The full Core F
    /// lives in the decoded instruction and never passes through a word.
    pub(super) fn resolve_edit(
        ids: &'a [u32],
        decoded: &mut [DecodedInstruction],
        cancel: &CancellationToken,
    ) -> Result<(), Error> {
        let mut map = Self {
            functions: Dictionary::Resolve(ids, 0),
            ..Self::global()
        };
        for op in decoded {
            check_cancel(cancel)?;
            if let Some(target) = op.operands.script_target_mut() {
                *target = map.function(*target)?;
            }
        }
        map.finish()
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

    /// Visit translated extensions in first-use order. Only the last
    /// word of a direct function operand can change under F5.
    pub(super) fn extensions(
        &mut self,
        words: &[CompactOp],
        decoded: &[DecodedInstruction],
        cancel: &CancellationToken,
        mut emit: impl FnMut(usize, CompactOp) -> Result<(), Error>,
    ) -> Result<(), Error> {
        for chunk in decoded.chunks(1024) {
            check_cancel(cancel)?;
            for op in chunk {
                if let Some(target) = op.operands.script_target() {
                    let last = op.next_pc - 1;
                    let extension = self.relocated(target, words[last])?;
                    if extension != words[last] {
                        emit(last, extension)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Write translated extensions in order without cloning the entire body.
    pub(super) fn write_words(
        &mut self,
        words: &[CompactOp],
        decoded: Option<&[DecodedInstruction]>,
        output: &mut Output<'_>,
    ) -> Result<(), Error> {
        if let Some(decoded) = decoded {
            // Reserve the complete word range once. Only function operands
            // can change during F5 relocation, in encounter order.
            let size = words
                .len()
                .checked_mul(4)
                .ok_or(Error::Limit("word bytes"))?;
            reserve(&mut output.bytes, size)?;
            let start = output.bytes.len();
            for chunk in words.chunks(4096) {
                check_cancel(output.cancel)?;
                output
                    .bytes
                    .extend(chunk.iter().flat_map(|word| word.0.to_le_bytes()));
            }
            let bytes = &mut output.bytes[start..];
            return self.extensions(words, decoded, output.cancel, |last, extension| {
                bytes[last * 4..][..4].copy_from_slice(&extension.0.to_le_bytes());
                Ok(())
            });
        }
        let mut pc = 0;
        while pc < words.len() {
            check_cancel(output.cancel)?;
            let Ok(op) = word::decode_at(words, pc) else {
                break;
            };
            self.write_instruction(op, words, output)?;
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

    fn write_instruction(
        &mut self,
        op: DecodedInstruction,
        words: &[CompactOp],
        output: &mut Output<'_>,
    ) -> Result<(), Error> {
        let last = op.next_pc - 1;
        for word in &words[op.start_pc..last] {
            output.w(word.0)?;
        }
        output.w(self.extension(op.operands, words[last])?.0)
    }

    pub(super) fn words(
        &mut self,
        words: &mut [CompactOp],
        cancel: &CancellationToken,
    ) -> Result<(), Error> {
        if matches!(self.functions, Dictionary::Global) {
            return Ok(());
        }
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
        if let Some(target) = operands.script_target() {
            return self.relocated(target, word);
        }
        Ok(word)
    }

    fn relocated(&mut self, target: u32, word: CompactOp) -> Result<CompactOp, Error> {
        let id = self.function(target)?;
        require(id <= MAX_INDEX24, "relocated function index")?;
        Ok(CompactOp((word.0 & !MAX_INDEX24) | id))
    }
}
