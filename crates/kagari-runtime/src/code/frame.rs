//! VM component homes follow the Compact banks and their outgoing windows.
use super::{ExecPc, PreparedFunc};
use kagari_bytecode::verify::frame::Access;

impl PreparedFunc {
    #[inline]
    pub(crate) fn component_banks(&self) -> [bool; 2] {
        [
            self.vm_extents[0] > self.bank_extents[0],
            self.vm_extents[1] > self.bank_extents[1],
        ]
    }

    #[inline]
    pub(crate) fn access(&self, pc: ExecPc) -> Option<&Access> {
        self.values.as_ref()?.access(pc.0 as usize)
    }

    #[inline]
    pub(crate) fn frame_extent(&self, native: bool) -> [usize; 2] {
        if native {
            [self.bank_extents[0], self.native_extent()]
        } else {
            self.vm_extents
        }
    }
}
