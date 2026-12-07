//! Independent admission for compact executable products.

pub(super) mod closures;
mod flow;
mod liveness;
mod origins;
mod product;
mod structure;
mod tail;

#[cfg(test)]
mod tests;

use self::{product::Product, structure::verify_function};
use crate::compact::{
    catalog, evidence,
    program::{CompactFunction, CompactProgram, CompactVTable, Origin, SlotType, SwitchTable},
    word::DecodedInstruction,
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    call_contracts::interface::InterfaceCallContract,
    decode_limits::MAX_INSTRUCTIONS,
    exec_types::{InterfaceTable, PublicItem},
    ids::FunctionRef,
    layout::{EnumLayout, StructLayout},
    native_import::NativeImport,
    statics::StaticDescriptor,
    updates::CallRequirement,
};
use kagari_types::ty::Ty;
use thiserror::Error;

/// References to retain when parking at one `Await` in a verified function.
#[derive(Debug, PartialEq, Eq)]
pub struct ParkLiveness {
    /// Function-relative word PC of the instruction start (including a `Wide` prefix).
    pub pc: u32,
    refs: Box<[u64]>,
}

impl ParkLiveness {
    /// Bit `slot % 64` of word `slot / 64` identifies a live reference local.
    /// The snapshot is taken before the result is written. Pending awaitables
    /// are rooted separately; the operand slot is kept only if otherwise live.
    pub fn ref_mask(&self) -> &[u64] {
        &self.refs
    }
}

/// A compact product failed admission. No partial verification seal is returned.
#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum VerifyError {
    #[error("invalid compact product: {0}")]
    InvalidProduct(&'static str),
    #[error("compact verification limit exceeded: {0}")]
    Limit(&'static str),
    #[error("compact verification cancelled")]
    Cancelled,
}

/// A generated synchronous closure's verified incoming capture layout.
#[derive(Debug)]
pub struct ClosureEntry {
    entry_pc: usize,
    refs: usize,
    scalars: usize,
    captures: Box<[SlotType]>,
}

impl ClosureEntry {
    /// First executable word PC, after the capture declarations.
    pub fn entry_pc(&self) -> usize {
        self.entry_pc
    }

    /// Exact carriers in capture order, including `Cell` versus ordinary values.
    pub fn captures(&self) -> &[SlotType] {
        &self.captures
    }

    /// Incoming capture prefix lengths `(refs, scalars)`. Bind user parameters
    /// after these slots, using the body's user-only signature.
    pub fn capture_counts(&self) -> (usize, usize) {
        (self.refs, self.scalars)
    }
}

/// A verified scalar-only self-call followed by its ordinary fallback return.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelfTailCall {
    /// Word PC of the original call and its mandatory semantic origin.
    pub call_pc: usize,
    /// Word PC of the unchanged return, reached only by the call's fallthrough.
    pub return_pc: usize,
}

/// An immutable compact product with independently verified tables and code.
#[derive(Debug)]
pub struct VerifiedCompactProgram {
    program: CompactProgram,
    decoded: Vec<Vec<DecodedInstruction>>,
    owners: Vec<usize>,
    body_records: Vec<usize>,
    closures: Vec<Option<ClosureEntry>>,
    park_liveness: Vec<Option<Box<[ParkLiveness]>>>,
    self_tail_calls: Vec<Box<[SelfTailCall]>>,
}

impl VerifiedCompactProgram {
    /// Verify the complete product, its supported instructions, and its reload
    /// evidence. Returns an error for invalid or unsupported products, exhausted
    /// verification limits, or cancellation.
    pub fn new(program: CompactProgram, cancel: &CancellationToken) -> Result<Self, VerifyError> {
        let graph = catalog::verify_product(&program, cancel)?;
        let closures = closures::collect(&program, cancel)?;
        let mut budget = Budget::new(cancel);
        let mut product = Product::new(graph, &closures, &budget)?;
        let mut decoded = Vec::with_capacity(program.functions.len());
        let mut owners = Vec::with_capacity(program.functions.len());
        let mut park_liveness = Vec::with_capacity(program.functions.len());
        let mut self_tail_calls = Vec::with_capacity(program.functions.len());
        for index in 0..program.functions.len() {
            budget.check()?;
            let verified = verify_function(&mut product, index, &mut budget)?;
            decoded.push(verified.decoded);
            owners.push(verified.owner);
            park_liveness.push(verified.park_liveness);
            self_tail_calls.push(verified.self_tail_calls);
        }
        evidence::verify_evidence(&program, &decoded, &closures, cancel)?;
        let body_records = program
            .functions
            .iter()
            .map(|body| {
                budget.check()?;
                product
                    .graph()
                    .body_record_index(&body.identity)
                    .ok_or(VerifyError::InvalidProduct("missing compact body evidence"))
            })
            .collect::<Result<_, _>>()?;
        budget.check()?;
        Ok(Self {
            program,
            decoded,
            owners,
            body_records,
            closures,
            park_liveness,
            self_tail_calls,
        })
    }

    /// The exact, unmodifiable product that was admitted.
    pub fn program(&self) -> &CompactProgram {
        &self.program
    }

    /// Read a body by its program-wide function ID.
    pub fn function(&self, function: FunctionRef) -> Option<&CompactFunction> {
        self.program.functions.get(function.index())
    }

    /// Instructions in word-PC order, excluding prefix and extension words.
    pub fn instructions(&self, function: FunctionRef) -> Option<&[DecodedInstruction]> {
        self.decoded.get(function.index()).map(Vec::as_slice)
    }

    /// Derived candidates in increasing word-PC order. No hint is serialized,
    /// and `CallDirect` and its following return are unchanged. Frame reuse
    /// still requires the selected target to be this exact executing body, with
    /// no observer, active host reentry, or incompatible frame cleanup.
    pub fn self_tail_calls(&self, function: FunctionRef) -> Option<&[SelfTailCall]> {
        self.self_tail_calls
            .get(function.index())
            .map(AsRef::as_ref)
    }

    /// Look up the taken-poll origin by the logical start PC of a verified
    /// `ForLoop`. Report overflow at the ordinary start origin instead.
    /// Returns `None` for any other instruction or an unknown start PC.
    pub fn for_loop_back_edge_origin(
        &self,
        function: FunctionRef,
        start_pc: usize,
    ) -> Option<&Origin> {
        let code = self.instructions(function)?;
        let index = code
            .binary_search_by_key(&start_pc, |instruction| instruction.start_pc)
            .ok()?;
        let pc = code[index].for_loop_back_edge_origin_pc()? as u32;
        let origins = &self.function(function)?.debug.origins;
        let index = origins.binary_search_by_key(&pc, |entry| entry.pc).ok()?;
        Some(&origins[index].origin)
    }

    /// Resolve a `Switch` table in its executing function. Case and default
    /// offsets are relative to the `Switch` instruction's start PC.
    pub fn switch_table(&self, function: FunctionRef, index: u32) -> Option<&SwitchTable> {
        self.function(function)?.switches.get(index as usize)
    }

    /// Return the capture layout of a generated closure, including zero-capture
    /// closures. Named function values have no generated closure entry.
    pub fn closure_entry(&self, function: FunctionRef) -> Option<&ClosureEntry> {
        self.closures.get(function.index())?.as_ref()
    }

    /// Resolve the exact element type of an array value in a ref local.
    /// `MakeArray` and `ArrayRepeat` use the destination's contract; array accesses
    /// use the receiver's. For `ArrayRepeat`, this also determines the source bank.
    pub fn array_element_type(&self, function: FunctionRef, array: u32) -> Option<&Ty> {
        self.function(function)?
            .refs
            .get(array as usize)?
            .array_element()
    }

    /// Resolve UTF-8 literal text from the executing function's owning module.
    pub fn string_literal(&self, function: FunctionRef, index: u32) -> Option<&str> {
        let owner = *self.owners.get(function.index())?;
        self.program.modules[owner]
            .constants
            .get(index as usize)?
            .string()
    }

    /// Resolve a struct layout index in the module owning `function`.
    /// Indices are local to that module, not the nominal type's declaring module.
    /// Both field reads and writes index `fields` in declaration order.
    pub fn struct_layout(&self, function: FunctionRef, layout: u32) -> Option<&StructLayout> {
        let owner = *self.owners.get(function.index())?;
        self.program.modules[owner].structures.get(layout as usize)
    }

    /// Resolve an enum layout index in the module owning `function`.
    /// Variant and payload indices address the returned layout's declaration order.
    pub fn enum_layout(&self, function: FunctionRef, layout: u32) -> Option<&EnumLayout> {
        let owner = *self.owners.get(function.index())?;
        self.program.modules[owner]
            .enumerations
            .get(layout as usize)
    }

    /// Resolve a static operand in the module owning `function`.
    /// The initializer is a program-wide body ID, not an ordinary call target.
    pub fn static_descriptor(
        &self,
        function: FunctionRef,
        index: u32,
    ) -> Option<&StaticDescriptor<FunctionRef>> {
        let owner = *self.owners.get(function.index())?;
        self.program.modules[owner].statics.get(index as usize)
    }

    /// Resolve a verified native import in the module owning `function`.
    /// Result origin instructions authenticate this operand against their exact reserved binding.
    pub fn native_import(&self, function: FunctionRef, index: u32) -> Option<&NativeImport> {
        let owner = *self.owners.get(function.index())?;
        self.program.modules[owner]
            .native_imports
            .get(index as usize)
    }

    /// Resolve a `MakeInterface` table and its admitted declaration in the executing
    /// body's module. Use the application as stable witness identity, not the local index.
    pub fn interface_vtable(
        &self,
        function: FunctionRef,
        index: u32,
    ) -> Option<(&CompactVTable, &InterfaceTable)> {
        let module = &self.program.modules[*self.owners.get(function.index())?];
        let table = module.vtables.get(index as usize)?;
        let abi = module
            .contract
            .public_items
            .iter()
            .find_map(|item| match item {
                PublicItem::InterfaceTable(abi) if abi.key == table.application.key => {
                    Some(abi.as_ref())
                }
                _ => None,
            })?;
        Some((table, abi))
    }

    /// Resolve the checked contract addressed by a `CallInterface` operand.
    /// The index is local to the function's body record, not the module or vtable.
    pub fn interface_call(
        &self,
        function: FunctionRef,
        index: u32,
    ) -> Option<&InterfaceCallContract> {
        let body =
            &self.program.update_evidence.bodies[*self.body_records.get(function.index())?];
        match body.requirement.calls.get(index as usize)? {
            CallRequirement::Interface(call) => Some(call),
            _ => None,
        }
    }

    /// Derived masks in increasing word-PC order, one per `Await`.
    /// Unreachable sites have empty live sets. Returns `None` for synchronous
    /// bodies and unknown function IDs.
    pub fn park_liveness(&self, function: FunctionRef) -> Option<&[ParkLiveness]> {
        self.park_liveness.get(function.index())?.as_deref()
    }
}

struct Budget<'a> {
    cancel: &'a CancellationToken,
    words: usize,
    work: usize,
    operands: usize,
    park_bytes: usize,
}

impl<'a> Budget<'a> {
    fn new(cancel: &'a CancellationToken) -> Self {
        Self {
            cancel,
            words: MAX_INSTRUCTIONS,
            work: 32 * MAX_INSTRUCTIONS,
            operands: 2 * MAX_INSTRUCTIONS,
            park_bytes: 64 * 1024 * 1024,
        }
    }

    fn check(&self) -> Result<(), VerifyError> {
        self.cancel.check().map_err(|_| VerifyError::Cancelled)
    }

    fn words(&mut self, count: usize) -> Result<(), VerifyError> {
        charge(&mut self.words, count, "total function words")
    }

    fn work(&mut self, count: usize) -> Result<(), VerifyError> {
        self.check()?;
        charge(&mut self.work, count, "instruction verification work")
    }

    fn operands(&mut self, count: usize) -> Result<(), VerifyError> {
        charge(
            &mut self.operands,
            count,
            "expanded window arguments and switch edges",
        )
    }

    fn park_bytes(&mut self, count: usize) -> Result<(), VerifyError> {
        charge(&mut self.park_bytes, count, "total park liveness memory")
    }
}

fn charge(remaining: &mut usize, count: usize, limit: &'static str) -> Result<(), VerifyError> {
    *remaining = remaining
        .checked_sub(count)
        .ok_or(VerifyError::Limit(limit))?;
    Ok(())
}

fn require(valid: bool, reason: &'static str) -> Result<(), VerifyError> {
    if valid {
        Ok(())
    } else {
        Err(VerifyError::InvalidProduct(reason))
    }
}
