//! Lease-relative constants for the VM and native entries.

use super::{LinkError, PreparedFunc, poll};
use crate::heap::{
    GcSlot,
    strings::{Literal, StringLiteralPool},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::program::{CompactModule, ConstantOperand};
use std::{collections::HashMap, sync::Arc};

#[derive(Debug)]
pub(super) struct Constants {
    owner: u32,
    entries: Box<[LinkedConstant]>,
    // Keep only this module's leaves in a retained body. The cumulative
    // interning table belongs to the current ProgramImage.
    _leases: Box<[Literal]>,
}

#[derive(Debug)]
#[repr(C, u8)]
enum LinkedConstant {
    Scalar(u64),
    String(LiteralSlot),
}

/// Only minted for an immutable string owned by the executing code lease.
/// Storing the actual slot keeps the load independent of Arc's representation.
#[derive(Debug)]
#[repr(transparent)]
struct LiteralSlot(GcSlot);

// SAFETY: the private linker constructs this exclusively from interned
// immortal leaves. Their bytes and headers never change, even when traced
// by different actors. The containing table leases each referenced leaf.
unsafe impl Sync for LiteralSlot {}

impl Constants {
    pub(super) fn link(
        owner: u32,
        module: &CompactModule,
        literals: &mut StringLiteralPool,
        inputs: &mut HashMap<*const u8, Literal>,
        cancel: &CancellationToken,
    ) -> Result<Arc<Self>, LinkError> {
        let mut leases = Vec::new();
        let mut constants = Vec::with_capacity(module.constants.len());
        for value in &module.constants {
            poll(cancel)?;
            let constant = match &value.value {
                ConstantOperand::Str(text) => {
                    let key = text.as_ptr();
                    let literal = match inputs.get(&key) {
                        Some(literal) => literal.clone(),
                        None => {
                            let literal = literals.intern(text)?;
                            inputs
                                .try_reserve(1)
                                .map_err(|_| LinkError::Allocation("literal index"))?;
                            inputs.insert(key, literal.clone());
                            literal
                        }
                    };
                    let slot = LiteralSlot(literal.slot());
                    leases.push(literal);
                    LinkedConstant::String(slot)
                }
                _ => LinkedConstant::Scalar(value.scalar_bits().expect("verified scalar constant")),
            };
            constants.push(constant);
        }

        Ok(Arc::new(Self {
            owner,
            entries: constants.into(),
            _leases: leases.into(),
        }))
    }
}

impl PreparedFunc {
    pub(crate) fn constant_owner(&self) -> u32 {
        self.constants.owner
    }

    /// The executing lease owns the table and every referenced leaf.
    pub(crate) fn constants_ptr(&self) -> *const u8 {
        #[cfg(target_pointer_width = "64")]
        const _: () = {
            // repr(C,u8) places the payload union after the aligned tag.
            assert!(size_of::<LinkedConstant>() == 16);
            assert!(align_of::<LinkedConstant>() == 8);
            assert!(size_of::<LiteralSlot>() == 8);
        };
        self.constants.entries.as_ptr().cast()
    }

    /// Scalar bits in the function's owning module's constant table.
    pub(crate) fn constant_bits(&self, index: u32) -> Option<u64> {
        match self.constants.entries.get(index as usize)? {
            LinkedConstant::Scalar(bits) => Some(*bits),
            LinkedConstant::String(_) => None,
        }
    }

    /// The caller keeps the active image's literal leases while this slot is live.
    pub(crate) fn literal_slot(&self, index: u32) -> GcSlot {
        let LinkedConstant::String(literal) = &self.constants.entries[index as usize] else {
            unreachable!("verified string literal");
        };
        literal.0
    }
}
