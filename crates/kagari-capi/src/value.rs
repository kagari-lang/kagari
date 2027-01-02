//! Checked C carriers. Tags describe storage only; SDK leases retain type authority.

use crate::abi::{Failure, KAGARI_ERR_INVALID_STATE, KAGARI_ERR_UNSUPPORTED, KagariSlice, Result};
use kagari::{
    Error, ValType, Value,
    advanced::{CancellationToken, StringRoot, StructRoot},
};

pub type KagariValTag = u32;
pub const KAGARI_VAL_UNIT: u32 = 0;
pub const KAGARI_VAL_BOOL: u32 = 1;
pub const KAGARI_VAL_I8: u32 = 2;
pub const KAGARI_VAL_I16: u32 = 3;
pub const KAGARI_VAL_I32: u32 = 4;
pub const KAGARI_VAL_I64: u32 = 5;
pub const KAGARI_VAL_U8: u32 = 6;
pub const KAGARI_VAL_U16: u32 = 7;
pub const KAGARI_VAL_U32: u32 = 8;
pub const KAGARI_VAL_U64: u32 = 9;
pub const KAGARI_VAL_F32: u32 = 10;
pub const KAGARI_VAL_F64: u32 = 11;
pub const KAGARI_VAL_CHAR: u32 = 12;
pub const KAGARI_VAL_ROOT: u32 = 13;
pub const KAGARI_VAL_HOST_OBJ: u32 = 14;
pub const KAGARI_VAL_CALLBACK: u32 = 15;
/// Signature only. String and struct values both travel as KAGARI_VAL_ROOT.
pub const KAGARI_TYPE_STRING: u32 = 16;
pub const KAGARI_TYPE_STRUCT: u32 = 17;
pub const KAGARI_TYPE_ARRAY: u32 = 18;
/// Async provider argument only: borrowed UTF-8 bytes, valid until callback return.
pub const KAGARI_VAL_BYTES: u32 = 19;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct KagariRoot {
    pub actor_id: u64,
    pub slot: u32,
    pub generation: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union KagariPayload {
    pub i64: i64,
    pub u64: u64,
    pub f32: f32,
    pub f64: f64,
    pub root: KagariRoot,
    pub bytes: KagariSlice,
}

impl Default for KagariPayload {
    fn default() -> Self {
        Self {
            root: KagariRoot::default(),
        }
    }
}

/// Initialize only the tagged member: i64 for signed integers, u64 for unsigned,
/// bool and char, f32/f64 for floats, root for handles. Reserved must be zero.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct KagariVal {
    pub tag: KagariValTag,
    pub reserved: u32,
    pub r#as: KagariPayload,
}

const _: () = assert!(size_of::<KagariRoot>() == 16 && size_of::<KagariVal>() == 24);

pub(crate) fn provider_type(code: u32) -> Result<ValType> {
    Ok(match code {
        KAGARI_VAL_UNIT => ValType::Unit,
        KAGARI_VAL_BOOL => ValType::Bool,
        KAGARI_VAL_I8 => ValType::I8,
        KAGARI_VAL_I16 => ValType::I16,
        KAGARI_VAL_I32 => ValType::I32,
        KAGARI_VAL_I64 => ValType::I64,
        KAGARI_VAL_U8 => ValType::U8,
        KAGARI_VAL_U16 => ValType::U16,
        KAGARI_VAL_U32 => ValType::U32,
        KAGARI_VAL_U64 => ValType::U64,
        KAGARI_VAL_F32 => ValType::F32,
        KAGARI_VAL_F64 => ValType::F64,
        KAGARI_VAL_CHAR => ValType::Char,
        KAGARI_TYPE_STRING => ValType::String,
        KAGARI_TYPE_STRUCT | KAGARI_TYPE_ARRAY | KAGARI_VAL_HOST_OBJ | KAGARI_VAL_CALLBACK => {
            return Err(Failure::new(
                KAGARI_ERR_UNSUPPORTED,
                "unsupported provider carrier",
            ));
        }
        _ => return Err(Failure::invalid("unknown provider type")),
    })
}

pub(crate) fn type_code(ty: &ValType) -> u32 {
    match ty {
        ValType::Unit => KAGARI_VAL_UNIT,
        ValType::Bool => KAGARI_VAL_BOOL,
        ValType::I8 => KAGARI_VAL_I8,
        ValType::I16 => KAGARI_VAL_I16,
        ValType::I32 => KAGARI_VAL_I32,
        ValType::I64 => KAGARI_VAL_I64,
        ValType::U8 => KAGARI_VAL_U8,
        ValType::U16 => KAGARI_VAL_U16,
        ValType::U32 => KAGARI_VAL_U32,
        ValType::U64 => KAGARI_VAL_U64,
        ValType::F32 => KAGARI_VAL_F32,
        ValType::F64 => KAGARI_VAL_F64,
        ValType::Char => KAGARI_VAL_CHAR,
        ValType::String => KAGARI_TYPE_STRING,
        ValType::Struct(_) => KAGARI_TYPE_STRUCT,
        ValType::Host(_) => KAGARI_VAL_HOST_OBJ,
        ValType::Callback(_) => KAGARI_VAL_CALLBACK,
        ValType::Array(_) => KAGARI_TYPE_ARRAY,
    }
}

#[derive(Clone)]
pub(crate) enum Lease {
    String(StringRoot),
    Struct(StructRoot),
    Host(Value),
    Callback(Value),
    Array(Value),
}

struct Slot {
    generation: u32,
    lease: Option<Lease>,
    next_free: Option<u32>,
}

pub(crate) struct Roots {
    actor_id: u64,
    slots: Vec<Slot>,
    free: Option<u32>,
}

fn stale() -> Failure {
    Failure::new(KAGARI_ERR_INVALID_STATE, "foreign or expired root")
}

impl Roots {
    pub(crate) fn new(actor_id: u64) -> Self {
        Self {
            actor_id,
            slots: Vec::new(),
            free: None,
        }
    }

    pub(crate) fn insert(&mut self, lease: Lease) -> Result<KagariRoot> {
        let slot = if let Some(index) = self.free {
            self.free = self.slots[index as usize].next_free.take();
            index
        } else {
            let full = || Failure::new(KAGARI_ERR_INVALID_STATE, "root table exhausted");
            let index = u32::try_from(self.slots.len()).map_err(|_| full())?;
            self.slots.try_reserve(1).map_err(|_| full())?;
            self.slots.push(Slot {
                generation: 1,
                lease: None,
                next_free: None,
            });
            index
        };
        let entry = &mut self.slots[slot as usize];
        entry.lease = Some(lease);
        Ok(KagariRoot {
            actor_id: self.actor_id,
            slot,
            generation: entry.generation,
        })
    }

    pub(crate) fn get(&self, root: KagariRoot) -> Result<&Lease> {
        if root.actor_id != self.actor_id {
            return Err(stale());
        }
        self.slots
            .get(root.slot as usize)
            .filter(|entry| root.generation == entry.generation)
            .and_then(|entry| entry.lease.as_ref())
            .ok_or_else(stale)
    }

    pub(crate) fn remove(&mut self, root: KagariRoot) -> Result<()> {
        self.get(root)?;
        let entry = &mut self.slots[root.slot as usize];
        entry.lease = None;
        if let Some(next) = entry.generation.checked_add(1) {
            entry.generation = next;
            entry.next_free = self.free.replace(root.slot);
        }
        Ok(())
    }

    pub(crate) unsafe fn arguments(
        &self,
        inputs: &[KagariVal],
        cancel: &CancellationToken,
    ) -> Result<Vec<Value>> {
        let mut values = Vec::new();
        values
            .try_reserve_exact(inputs.len())
            .map_err(|_| Failure::invalid("too many arguments"))?;
        for arg in inputs {
            cancel.check().map_err(Error::from)?;
            // SAFETY: each input is initialized according to its tag.
            values.push(unsafe { self.decode(arg)? });
        }
        Ok(values)
    }

    pub(crate) unsafe fn decode(&self, input: &KagariVal) -> Result<Value> {
        if input.reserved != 0 {
            return Err(Failure::invalid("nonzero reserved bits"));
        }
        let data = &input.r#as;
        let range = |_| Failure::invalid("integer outside tagged width");
        // SAFETY: the C caller initializes the member selected by tag. Never read
        // an inactive member, including any payload of a unit or unknown tag.
        Ok(unsafe {
            match input.tag {
                KAGARI_VAL_UNIT => Value::Unit,
                KAGARI_VAL_BOOL => Value::Bool(match data.u64 {
                    0 => false,
                    1 => true,
                    _ => return Err(Failure::invalid("invalid boolean")),
                }),
                KAGARI_VAL_I8 => Value::I8(data.i64.try_into().map_err(range)?),
                KAGARI_VAL_I16 => Value::I16(data.i64.try_into().map_err(range)?),
                KAGARI_VAL_I32 => Value::I32(data.i64.try_into().map_err(range)?),
                KAGARI_VAL_I64 => Value::I64(data.i64),
                KAGARI_VAL_U8 => Value::U8(data.u64.try_into().map_err(range)?),
                KAGARI_VAL_U16 => Value::U16(data.u64.try_into().map_err(range)?),
                KAGARI_VAL_U32 => Value::U32(data.u64.try_into().map_err(range)?),
                KAGARI_VAL_U64 => Value::U64(data.u64),
                KAGARI_VAL_F32 => Value::F32(data.f32),
                KAGARI_VAL_F64 => Value::F64(data.f64),
                KAGARI_VAL_CHAR => Value::Char(
                    u32::try_from(data.u64)
                        .ok()
                        .and_then(char::from_u32)
                        .ok_or_else(|| Failure::invalid("invalid Unicode scalar"))?,
                ),
                KAGARI_VAL_ROOT | KAGARI_VAL_HOST_OBJ | KAGARI_VAL_CALLBACK => {
                    match (input.tag, self.get(data.root)?) {
                        (KAGARI_VAL_ROOT, Lease::String(root)) => Value::StringRoot(root.clone()),
                        (KAGARI_VAL_ROOT, Lease::Struct(root)) => Value::Struct(root.clone()),
                        (KAGARI_VAL_ROOT, Lease::Array(v))
                        | (KAGARI_VAL_HOST_OBJ, Lease::Host(v))
                        | (KAGARI_VAL_CALLBACK, Lease::Callback(v)) => v.clone(),
                        _ => return Err(Failure::invalid("root kind does not match tag")),
                    }
                }
                _ => return Err(Failure::invalid("unknown value tag")),
            }
        })
    }

    pub(crate) fn encode(&mut self, value: Value) -> Result<KagariVal> {
        let mut out = KagariVal {
            tag: type_code(&value.ty()),
            ..Default::default()
        };
        match value {
            Value::Unit => (),
            Value::Bool(v) => out.r#as.u64 = v.into(),
            Value::I8(v) => out.r#as.i64 = v.into(),
            Value::I16(v) => out.r#as.i64 = v.into(),
            Value::I32(v) => out.r#as.i64 = v.into(),
            Value::I64(v) => out.r#as.i64 = v,
            Value::U8(v) => out.r#as.u64 = v.into(),
            Value::U16(v) => out.r#as.u64 = v.into(),
            Value::U32(v) => out.r#as.u64 = v.into(),
            Value::U64(v) => out.r#as.u64 = v,
            Value::F32(v) => out.r#as.f32 = v,
            Value::F64(v) => out.r#as.f64 = v,
            Value::Char(v) => out.r#as.u64 = v.into(),
            Value::String(_) => {
                return Err(Failure::new(
                    KAGARI_ERR_INVALID_STATE,
                    "expected a rooted string result",
                ));
            }
            Value::StringRoot(root) => return self.root_value(Lease::String(root)),
            Value::Struct(root) => return self.root_value(Lease::Struct(root)),
            Value::Array(_) => return self.root_value(Lease::Array(value)),
            Value::Host(_) => out.r#as.root = self.insert(Lease::Host(value))?,
            Value::Callback(_) => out.r#as.root = self.insert(Lease::Callback(value))?,
        }
        Ok(out)
    }

    fn root_value(&mut self, lease: Lease) -> Result<KagariVal> {
        Ok(KagariVal {
            tag: KAGARI_VAL_ROOT,
            reserved: 0,
            r#as: KagariPayload {
                root: self.insert(lease)?,
            },
        })
    }
}

#[cfg(all(test, feature = "source"))]
mod tests {
    use super::*;
    use kagari::Engine;

    #[test]
    fn generation_exhaustion_retires_the_slot() -> kagari::Result<()> {
        let mut actor = Engine::builder()
            .build()?
            .compile(include_str!("../tests/fixtures/values.kgr"))?
            .actor();
        let lease = Lease::String(actor.root_string("value")?);
        let mut roots = Roots::new(1);
        let mut last = roots.insert(lease.clone()).unwrap();
        roots.slots[last.slot as usize].generation = u32::MAX;
        last.generation = u32::MAX;
        assert!(roots.remove(last).is_ok());
        let next = roots.insert(lease).unwrap();
        assert_ne!(next.slot, last.slot);
        assert_eq!(next.generation, 1);
        assert!(roots.get(last).is_err());
        assert!(roots.get(next).is_ok());
        Ok(())
    }
}
