//! Relocatable Compact code and address-free body metadata.

#[derive(Debug)]
pub struct NativeObjectProduct {
    pub bytes: Vec<u8>,
    /// Indexed by the exact input Compact function index; `None` has no entry.
    pub bodies: Vec<Option<ObjectBody>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjectBody {
    /// Native stack bound before entering a Runtime helper.
    pub stack_bytes: u32,
    /// Emitted machine text bytes, including the prologue.
    pub code_bytes: u32,
}
