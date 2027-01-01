//! Only plain synchronous functions can opt into array loans. Other adapters
//! use Input directly, including the owned-only async snapshot path.

use std::any::TypeId;

use kagari_exec::declarations::{host::HostPassingStyle, reference::ReferenceAccess};
use kagari_types::ty::Ty;

use crate::{
    heap::GcSlot,
    host::{HostBorrow, HostFault, HostType, store::batch::Loan},
    native::binding::{arguments::ArgumentCursor, storage::StorageUse},
    scalar::ArrayElement,
    vm::{
        Fault,
        native::{InputWindow, NativeCtx},
    },
};

use super::{HostResult, Input, NativeFault, ProviderIndex};

pub(super) trait AllowsReturn<RK> {}

impl<K, RK> AllowsReturn<RK> for (K,) {}

impl<RK> AllowsReturn<RK> for ReadArray {}

impl<RK> AllowsReturn<RK> for WriteArray {}

impl<RK: HostResult> AllowsReturn<RK> for ReadHost {}

impl<RK: HostResult> AllowsReturn<RK> for WriteHost {}

pub enum ReadHost {}

pub enum WriteHost {}

pub enum ReadArray {}

pub enum WriteArray {}

// ACCESS and loan must describe exactly the array used by project.
// Ordinary inputs cannot borrow arrays from the heap.
pub(super) trait PlainArg<K> {
    const ACCESS: Option<ReferenceAccess> = None;
    const PASSING: HostPassingStyle = HostPassingStyle::Owned;
    const HOST: Option<TypeId> = None;

    fn request(_: &Self::Staged) -> Option<(usize, HostBorrow)> {
        None
    }

    type Staged;
    type View<'a>;

    fn parameter(resolve: &ProviderIndex, storage: &mut Vec<StorageUse>) -> Option<Ty>;

    fn stage(
        cx: &mut NativeCtx<'_, '_>,
        cursor: &mut ArgumentCursor,
    ) -> Result<Self::Staged, NativeFault>;

    fn loan(_: InputWindow<'_>, _: &Self::Staged) -> Option<(GcSlot, bool)> {
        None
    }

    /// # Safety
    /// Use each staged value once with its exclusively borrowed argument
    /// window, after checking all writable loans against the other arrays.
    unsafe fn project<'a>(
        window: InputWindow<'a>,
        value: Self::Staged,
        _: &mut dyn Iterator<Item = Loan<'a>>,
    ) -> Result<Self::View<'a>, NativeFault>;
}

impl<T: Input<K>, K> PlainArg<(K,)> for T {
    const PASSING: HostPassingStyle = T::PASSING;
    type Staged = T::Staged;
    type View<'a> = T::View<'a>;

    fn parameter(resolve: &ProviderIndex, storage: &mut Vec<StorageUse>) -> Option<Ty> {
        T::ty(resolve, storage)
    }

    fn stage(
        cx: &mut NativeCtx<'_, '_>,
        cursor: &mut ArgumentCursor,
    ) -> Result<Self::Staged, NativeFault> {
        T::decode(cx, cursor)
    }

    unsafe fn project<'a>(
        window: InputWindow<'a>,
        value: Self::Staged,
        _: &mut dyn Iterator<Item = Loan<'a>>,
    ) -> Result<Self::View<'a>, NativeFault> {
        T::view(window, value)
    }
}

macro_rules! array {
    (@access) => { ReferenceAccess::Shared };
    (@access mut) => { ReferenceAccess::Mutable };
    ($kind:ident $(, $mut:tt)?) => {
        impl<T: ArrayElement> PlainArg<$kind> for &'static $($mut)? [T] {
            const ACCESS: Option<ReferenceAccess> = Some(array!(@access $($mut)?));

            type Staged = usize;
            type View<'a> = &'a $($mut)? [T];

            fn parameter(_: &ProviderIndex, _: &mut Vec<StorageUse>) -> Option<Ty> {
                Some(Ty::array(Box::new(Ty::builtin(T::TYPE))))
            }

            fn stage(_: &mut NativeCtx<'_, '_>, cursor: &mut ArgumentCursor) -> Result<usize, NativeFault> {
                Ok(cursor.next_reference())
            }

            fn loan(window: InputWindow<'_>, index: &usize) -> Option<(GcSlot, bool)> {
                Some((window.slot(*index), matches!(Self::ACCESS, Some(ReferenceAccess::Mutable))))
            }

            unsafe fn project<'a>(window: InputWindow<'a>, index: usize, _: &mut dyn Iterator<Item = Loan<'a>>) -> Result<Self::View<'a>, NativeFault> {
                // SAFETY: the linked parameter is a complete array of T.
                // Its slot stays rooted and no writer aliases another view.
                Ok(unsafe { &$($mut)? *window.slot(index).numeric_tail::<T>()? })
            }
        }
    };
}

array!(ReadArray);
array!(WriteArray, mut);

macro_rules! host {
    ($kind:ident, $passing:ident, $borrow:ident, $view:ident, $downcast:ident $(, $mut:tt)?) => {
        impl<T: HostType> PlainArg<$kind> for &'static $($mut)? T {
            const PASSING: HostPassingStyle = HostPassingStyle::$passing;
            const HOST: Option<TypeId> = Some(TypeId::of::<T>());
            type Staged = usize;
            type View<'a> = &'a $($mut)? T;

            fn parameter(resolve: &ProviderIndex, _: &mut Vec<StorageUse>) -> Option<Ty> {
                resolve.host::<T>()
            }

            fn stage(_: &mut NativeCtx<'_, '_>, cursor: &mut ArgumentCursor) -> Result<usize, NativeFault> {
                Ok(cursor.next_reference())
            }

            fn request(index: &usize) -> Option<(usize, HostBorrow)> {
                Some((*index, HostBorrow::$borrow))
            }

            unsafe fn project<'a>(
                _: InputWindow<'a>,
                _: usize,
                views: &mut dyn Iterator<Item = Loan<'a>>,
            ) -> Result<Self::View<'a>, NativeFault> {
                let Some(Loan::$view(value)) = views.next() else {
                    return Err(Fault::InvalidEntry.into());
                };
                value.$downcast::<T>().ok_or_else(|| Fault::Host(HostFault::WrongRustType).into())
            }
        }
    };
}

host!(ReadHost, SharedBorrow, Shared, Read, downcast_ref);
host!(WriteHost, UniqueBorrow, Unique, Write, downcast_mut, mut);

// Evaluate once per monomorphization. No per-call loan list is needed
// for a read-only signature or a single writer without other arrays.
pub(super) const fn needs_check(mut args: &[Option<ReferenceAccess>]) -> bool {
    let mut arrays = 0;
    let mut writer = false;
    while let [head, rest @ ..] = args {
        if let Some(access) = head {
            arrays += 1;
            writer |= matches!(access, ReferenceAccess::Mutable);
        }
        args = rest;
    }
    writer && arrays > 1
}

pub(super) fn check_aliases(args: &[Option<(GcSlot, bool)>]) -> Result<(), NativeFault> {
    for (index, &arg) in args.iter().enumerate() {
        let Some((slot, write)) = arg else { continue };
        for &(other, other_write) in args[..index].iter().flatten() {
            if (write || other_write) && slot == other {
                return Err(Fault::Host(HostFault::BorrowConflict).into());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use kagari_exec::heap::ArrayKind;

    use crate::{heap::GcHeap, vm::native::InputWindow};

    use super::{PlainArg, ReadArray, WriteArray, check_aliases};

    #[test]
    fn simultaneous_array_loans_use_disjoint_live_tails() {
        type Read = &'static [u32];
        type Write = &'static mut [u32];

        let mut heap = GcHeap::new();
        let mut allocate = || {
            heap.alloc_array(ArrayKind::U32, 3, |heap, size| heap.check_allocation(size))
                .unwrap()
        };
        let refs = [allocate(), allocate(), allocate()];
        // SAFETY: all slots are complete u32 arrays kept live without GC.
        let inputs = unsafe { InputWindow::plain(&mut heap, &refs) };
        check_aliases(&[
            <Write as PlainArg<WriteArray>>::loan(inputs, &0),
            <Read as PlainArg<ReadArray>>::loan(inputs, &1),
            <Write as PlainArg<WriteArray>>::loan(inputs, &2),
        ])
        .unwrap();
        // SAFETY: each checked slot is projected once in the same window.
        unsafe {
            let a = <Write as PlainArg<WriteArray>>::project(inputs, 0, &mut std::iter::empty())
                .unwrap();
            let b =
                <Read as PlainArg<ReadArray>>::project(inputs, 1, &mut std::iter::empty()).unwrap();
            let c = <Write as PlainArg<WriteArray>>::project(inputs, 2, &mut std::iter::empty())
                .unwrap();
            a[1] = 42;
            c.copy_from_slice(a);
            a.copy_from_slice(b);
            assert_eq!(a, &[0; 3]);
            assert_eq!(c, &[0, 42, 0]);
        }
    }
}
