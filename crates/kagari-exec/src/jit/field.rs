//! Validate logical field carriers before deriving target byte offsets.
use super::{FieldLayout, FieldShape, Transfer};
use crate::{heap, layout::TargetLayout};

impl FieldLayout {
    /// References start after the header. The first scalar is aligned
    /// independently of the number and width of preceding references.
    pub fn offset(self, target: TargetLayout, transfer: Transfer) -> Option<i32> {
        self.word(transfer)?;
        let stride = target.pointer_bytes();
        let index = u32::from(self.ordinal);
        let bytes = if transfer.is_root() {
            index.checked_mul(stride)?
        } else {
            let refs = u32::from(self.refs).checked_mul(stride)?;
            refs.checked_next_multiple_of(8)?
                .checked_add(index.checked_mul(8)?)?
        };
        heap::HEADER.checked_add(i32::try_from(bytes).ok()?)
    }

    /// Physical word after the header. References precede scalars.
    /// Variant receivers still need the active discriminator check.
    pub fn word(self, transfer: Transfer) -> Option<i32> {
        if let Transfer::ReadGroup(words) | Transfer::WriteGroup(words) = transfer {
            return match self.shape {
                FieldShape::Cell
                    if self.refs == 0
                        && self.ordinal == 0
                        && words.width() == usize::from(self.scalars) =>
                {
                    Some(0)
                }
                FieldShape::Struct { mutable }
                    if (mutable || matches!(transfer, Transfer::ReadGroup(_)))
                        && usize::from(self.ordinal) + words.width()
                            <= usize::from(self.scalars) =>
                {
                    Some(i32::from(self.refs) + i32::from(self.ordinal))
                }
                _ => None,
            };
        }
        let reference = transfer.is_root();
        let (start, count) = if reference {
            (0, self.refs)
        } else {
            (self.refs, self.scalars)
        };
        let write = matches!(transfer, Transfer::WriteScalar(_) | Transfer::WriteRoot(_));
        let writable = matches!(self.shape, FieldShape::Struct { mutable: true })
            || (self.shape == FieldShape::Cell && !reference);
        (self.ordinal < count && (!write || writable))
            .then(|| i32::from(start) + i32::from(self.ordinal))
    }
}
