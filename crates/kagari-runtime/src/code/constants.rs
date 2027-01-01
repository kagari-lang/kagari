//! Resolve constant loads once, keeping just the operands of each definition.
//! Mounted AOT images retain their original module ABI.
use super::{LinkError, PreparedFunc, poll};
use crate::heap::{
    GcError, GcHeap, GcSlot,
    storage::ShortLiteral,
    strings::{Literal, StringLiteralPool},
};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    program::{CompactModule, ConstantOperand},
    word::read::PreparedInstruction,
};
use kagari_exec::jit::text::LiteralSource;
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{
    collections::HashMap,
    ptr,
    sync::{Arc, LazyLock},
};

#[derive(Debug, Default)]
pub(super) struct Constants {
    module: Option<u32>,
    entries: Box<[LinkedConstant]>,
    leases: Option<Arc<[Literal]>>,
    #[cfg(test)]
    lease_checks: AtomicUsize,
}

#[derive(Debug, Clone)]
#[repr(C, u8)]
enum LinkedConstant {
    Scalar(u64),
    Short(&'static ShortLiteral),
    String(LiteralSlot),
}

#[derive(Debug, Clone)]
#[repr(transparent)]
struct LiteralSlot(GcSlot);

// SAFETY: the private linker constructs this exclusively from interned
// immutable leaves. The containing table leases each referenced leaf.
unsafe impl Sync for LiteralSlot {}

#[derive(Default)]
pub(super) struct Selection {
    entries: Vec<LinkedConstant>,
    leases: Vec<Literal>,
    rows: HashMap<u32, u32>,
}

enum Value {
    Scalar(u64),
    Short(&'static ShortLiteral),
    String(Literal),
}

pub(super) struct ModuleConstants {
    values: Vec<Value>,
    mounted: Option<Arc<Constants>>,
}

impl ModuleConstants {
    pub(super) fn link(
        owner: Option<u32>,
        module: &CompactModule,
        literals: &StringLiteralPool,
        inputs: &mut HashMap<*const u8, Literal>,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut values = Vec::new();
        if owner.is_none() {
            values
                .try_reserve_exact(module.constants.len())
                .map_err(|_| LinkError::Allocation("module constants"))?;
        }
        let mut mounted = Selection::default();
        for value in &module.constants {
            poll(cancel)?;
            let constant = match &value.value {
                ConstantOperand::Str(text) => {
                    if owner.is_none()
                        && let Some(literal) = ShortLiteral::lookup(text)
                    {
                        values.push(Value::Short(literal));
                        continue;
                    }
                    let key = text.as_ptr();
                    let literal = match inputs.get(&key) {
                        Some(literal) => literal.clone(),
                        None => {
                            let literal = literals.link(text)?;
                            inputs
                                .try_reserve(1)
                                .map_err(|_| LinkError::Allocation("literal index"))?;
                            inputs.insert(key, literal.clone());
                            literal
                        }
                    };
                    Value::String(literal)
                }
                _ => Value::Scalar(value.scalar_bits().expect("verified scalar constant")),
            };
            if owner.is_some() {
                mounted.push(&constant)?;
            } else {
                values.push(constant);
            }
        }
        Ok(Self {
            values,
            mounted: owner.map(|module| mounted.finish(Some(module))),
        })
    }

    pub(super) fn select(
        &self,
        local: &mut Selection,
        record: &mut PreparedInstruction,
    ) -> Result<(), LinkError> {
        if self.mounted.is_none() {
            let row = record.index();
            let index = if let Some(&index) = local.rows.get(&row) {
                index
            } else {
                // Each distinct module row occupies at most one local row.
                let index = local.entries.len() as u32;
                local
                    .rows
                    .try_reserve(1)
                    .map_err(|_| LinkError::Allocation("constant relocation"))?;
                local.rows.insert(row, index);
                local.push(&self.values[row as usize])?;
                index
            };
            record.replace_action(record.dispatch, [record.a(), 0, 0], index);
        }
        Ok(())
    }

    pub(super) fn finish(&self, local: Selection) -> Arc<Constants> {
        static EMPTY: LazyLock<Arc<Constants>> = LazyLock::new(Arc::default);
        if let Some(table) = &self.mounted {
            return table.clone();
        }
        if local.entries.is_empty() {
            return Arc::clone(&EMPTY);
        }
        local.finish(None)
    }
}

impl Selection {
    fn push(&mut self, value: &Value) -> Result<(), LinkError> {
        self.entries
            .try_reserve(1)
            .map_err(|_| LinkError::Allocation("constant entries"))?;
        self.entries.push(match value {
            Value::Scalar(bits) => LinkedConstant::Scalar(*bits),
            Value::Short(literal) => LinkedConstant::Short(literal),
            Value::String(literal) => {
                self.leases
                    .try_reserve(1)
                    .map_err(|_| LinkError::Allocation("literal leases"))?;
                self.leases.push(literal.clone());
                LinkedConstant::String(LiteralSlot(literal.slot()))
            }
        });
        Ok(())
    }

    fn finish(self, module: Option<u32>) -> Arc<Constants> {
        Arc::new(Constants {
            module,
            entries: self.entries.into(),
            leases: (!self.leases.is_empty()).then(|| self.leases.into()),
            #[cfg(test)]
            lease_checks: AtomicUsize::new(0),
        })
    }
}

impl PreparedFunc {
    pub(crate) fn constant_owner(&self) -> u64 {
        self.constants
            .module
            .map_or_else(|| Arc::as_ptr(&self.constants).addr() as u64, u64::from)
    }

    #[cfg(test)]
    pub(crate) fn literal_lease_checks(&self) -> usize {
        self.constants.lease_checks.load(Ordering::Relaxed)
    }

    pub(crate) fn lease_literals(&self, heap: &mut GcHeap) -> Result<(), GcError> {
        if let Some(literals) = &self.constants.leases {
            #[cfg(test)]
            self.constants.lease_checks.fetch_add(1, Ordering::Relaxed);
            heap.lease_literals(literals)?;
        }
        Ok(())
    }

    /// The executing lease owns the table and every referenced leaf.
    pub(crate) fn constants_ptr(&self) -> *const u8 {
        #[cfg(target_pointer_width = "64")]
        const _: () = {
            assert!(size_of::<LinkedConstant>() == 16);
            assert!(align_of::<LinkedConstant>() == 8);
            assert!(size_of::<LiteralSlot>() == 8);
        };
        self.constants.entries.as_ptr().cast()
    }

    pub(crate) fn constant_bits(&self, index: u32) -> Option<u64> {
        match self.constants.entries.get(index as usize)? {
            LinkedConstant::Scalar(bits) => Some(*bits),
            LinkedConstant::String(_) | LinkedConstant::Short(_) => None,
        }
    }

    pub(super) fn literal_owner(&self) -> Option<u64> {
        self.constants
            .leases
            .as_ref()
            .map(|_| self.constant_owner())
    }

    pub(super) fn literal_source(&self, index: u32) -> LiteralSource {
        match &self.constants.entries[index as usize] {
            LinkedConstant::Short(literal) => {
                LiteralSource::Static(ptr::from_ref(*literal).expose_provenance())
            }
            LinkedConstant::String(_) => LiteralSource::Table(index),
            LinkedConstant::Scalar(_) => unreachable!("verified string literal"),
        }
    }

    pub(crate) fn load_literal(
        &self,
        heap: &mut GcHeap,
        index: u32,
    ) -> Result<(GcSlot, *const u8), GcError> {
        self.load_literal_cached(heap, index, &mut false)
    }

    /// Reuse attachment only within the same executing frame and selection.
    /// The live definition keeps the attached table registered across GC.
    #[inline]
    pub(crate) fn load_literal_cached(
        &self,
        heap: &mut GcHeap,
        index: u32,
        attached: &mut bool,
    ) -> Result<(GcSlot, *const u8), GcError> {
        match &self.constants.entries[index as usize] {
            LinkedConstant::Short(literal) => Ok((literal.slot(), ptr::null())),
            LinkedConstant::String(literal) => {
                if !*attached {
                    self.lease_literals(heap)?;
                    *attached = true;
                }
                Ok((literal.0, self.constants_ptr()))
            }
            LinkedConstant::Scalar(_) => unreachable!("verified string literal"),
        }
    }
}
