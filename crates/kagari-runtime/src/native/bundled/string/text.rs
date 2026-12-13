//! Retain checked byte coordinates, never a String loan, across output admission.

use std::ops::Range;

use crate::{
    heap::storage::NativeString,
    native::binding::{NativeFault, NativeRef},
    vm::{Fault, native::NativeCtx},
};

pub(super) type Output = NativeString;

pub(super) fn get_slice(source: &str, start: u64, end: u64) -> Option<Range<usize>> {
    let range = usize::try_from(start).ok()?..usize::try_from(end).ok()?;
    source.get(range.clone()).map(|_| range)
}

pub(super) fn slice(source: &str, start: u64, end: u64) -> Result<Range<usize>, Fault> {
    get_slice(source, start, end).ok_or(Fault::StringSliceOutOfBounds { start, end })
}

pub(super) fn copy<'call>(
    cx: &mut NativeCtx<'call, '_>,
    source: &NativeRef<'call, str>,
    range: Range<usize>,
) -> Result<Output, NativeFault> {
    if range.len() <= 1
        && let Some(leaf) = cx.shared_string(&cx.string(source)?[range.clone()])
    {
        cx.check_cancel()?;
        return Ok(leaf);
    }
    cx.build_string(range.len(), |cx, output| {
        output.push(&cx.string(source)?[range]);
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::{Fault, get_slice, slice};

    #[test]
    fn slice_reports_original_offsets_without_clamping_or_utf8_rounding() {
        let source = "aé🙂z";
        assert_eq!(&source[slice(source, 1, 7).unwrap()], "é🙂");
        assert_eq!(get_slice(source, 1, 7), Some(1..7));
        assert_eq!(&source[slice(source, 8, 8).unwrap()], "");
        for (start, end) in [(2, 3), (7, 3), (0, u64::MAX)] {
            assert_eq!(get_slice(source, start, end), None);
            let error = slice(source, start, end).unwrap_err();
            assert!(matches!(
                error,
                Fault::StringSliceOutOfBounds { start: actual_start, end: actual_end }
                    if (actual_start, actual_end) == (start, end)
            ));
        }
    }
}
