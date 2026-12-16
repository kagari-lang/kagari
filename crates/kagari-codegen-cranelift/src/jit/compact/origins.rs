//! Carry typed call origins through machine layout. Only the finalized
//! call's post tag is a return address. Pre tags may describe argument moves.
use crate::internal_error;
use cranelift_codegen::{
    CompiledCode, MachDebugTagPos,
    ir::{self, DebugTag},
};
use cranelift_module::FuncId;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::jit::origins::{Function, Part, ReturnSite, Transition};

#[derive(Default)]
pub(super) struct Maps {
    pub(super) body: u32,
    tags: Vec<Transition>,
    functions: Vec<(FuncId, Function)>,
}

impl Maps {
    pub(super) fn tag(&mut self, f: &mut ir::Function, call: ir::Inst, site: Transition) {
        let index = self.tags.len() as u32;
        self.tags.push(site);
        f.debug_tags.set(call, [DebugTag::User(index)]);
    }

    fn record(
        &mut self,
        id: FuncId,
        code: &CompiledCode,
        part: Part,
    ) -> Result<(), BackendCompileError> {
        let bytes = code.code_info().total_size;
        let mut returns = Vec::new();
        for item in code.buffer.debug_tags() {
            if item.pos != MachDebugTagPos::Post {
                continue;
            }
            let [DebugTag::User(index)] = item.tags else {
                return Err(internal_error("unexpected Compact call origin"));
            };
            let transition = *self
                .tags
                .get(*index as usize)
                .ok_or_else(|| internal_error("unknown Compact call origin"))?;
            returns.push(ReturnSite {
                offset: item.offset,
                transition,
            });
        }
        // Compare with the ISA emitter's independent return offsets.
        // Stateless libcalls and private workers need no transition tag.
        #[cfg(test)]
        {
            let mut calls = code.buffer.call_sites();
            for site in &returns {
                assert!(calls.any(|call| call.ret_addr == site.offset));
            }
        }
        self.tags.clear();
        self.functions.push((
            id,
            Function {
                start: 0,
                bytes,
                body: self.body,
                part,
                returns: returns.into_boxed_slice(),
            },
        ));
        Ok(())
    }

    pub(super) fn resolve(self, address: impl Fn(FuncId) -> usize) -> Vec<Function> {
        self.functions
            .into_iter()
            .map(|(id, mut f)| {
                f.start = address(id);
                f
            })
            .collect()
    }
}

/// Only an in-process image knows all final addresses at JIT finalization.
pub(super) enum Output<'a> {
    Standalone(Option<&'a str>),
    Image(&'a mut Maps),
}

impl<'a> Output<'a> {
    pub(super) fn symbol(&self) -> Option<&'a str> {
        match self {
            Self::Standalone(symbol) => *symbol,
            Self::Image(_) => None,
        }
    }

    pub(super) fn maps(&mut self) -> Option<&mut Maps> {
        match self {
            Self::Standalone(_) => None,
            Self::Image(maps) => Some(maps),
        }
    }

    pub(super) fn record(
        &mut self,
        id: FuncId,
        code: &CompiledCode,
        part: Part,
    ) -> Result<(), BackendCompileError> {
        if let Some(maps) = self.maps() {
            maps.record(id, code, part)?;
        }
        Ok(())
    }
}
