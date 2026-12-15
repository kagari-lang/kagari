//! Sealed argument preparation for calls and Future factories. Ordinary roots and
//! scalars keep their exact direct representation, even in a mixed tuple.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    fmt,
    marker::PhantomData,
};

use kagari_base::cancellation::CancellationToken;
use kagari_types::ty::{Ty, TyKind};

use crate::{
    api::value::{
        ArrayRoot, DtoRoot, FutureRoot, HostRoot, NativeRoot, Parameter, StringRoot, TaskScopeRoot,
        ValueType, sealed,
    },
    code::ProgramImage,
    native::{
        binding::host::HostDeclaration,
        managed::NativeIdentity,
        shared::{Shared, SharedType},
    },
    vm::{
        Argument, ExecutionError, Fault, TypedRoot, Value, Vm,
        driver::future_output,
        dto::{
            DtoValue,
            derive::DtoDefinition,
            element::{Read, Types, Write},
            types::{DtoReference, reference},
        },
    },
};

use super::{Runtime, diagnostics::ConversionStage};

pub(in crate::api) enum Prepared<'a> {
    Direct(Argument<'a>),
    Owned(TypedRoot),
}

impl Prepared<'_> {
    #[inline]
    pub(in crate::api) fn argument(&self) -> Argument<'_> {
        match self {
            Self::Direct(value) => *value,
            Self::Owned(root) => Argument::Ref(root),
        }
    }
}

/// One sealed mapping to a public argument, with no VM carrier exposed.
#[allow(private_bounds, reason = "only Runtime can construct arguments")]
pub trait CallArgument: for<'a> Input<Arg<'a> = Self::Given<'a>> {
    type Given<'a>;
}

/// A tuple of directly carried, owned or borrowed arguments. The argument
/// bank is scoped to the call, including when the call creates a Future.
#[allow(private_bounds, reason = "execution and argument banks stay private")]
pub trait CallParameters: for<'a> Invoke<Args<'a> = Self::Arguments<'a>> {
    type Arguments<'a>;
}

/// A directly carried or converted result of a call or Future.
#[allow(private_bounds, reason = "only Runtime can decode script values")]
pub trait CallResult: Output + Sized + 'static {}

pub(in crate::api) trait Input {
    type Arg<'a>;

    fn accepts_input(ty: &Ty, image: &ProgramImage) -> bool;

    fn prepare<'a>(
        input: Self::Arg<'a>,
        vm: &mut Vm,
        cancel: &CancellationToken,
        index: usize,
    ) -> Result<Prepared<'a>, Fault>;
}

pub(in crate::api) trait Output: Sized {
    fn accepts_result(ty: &Ty, image: &ProgramImage) -> bool;

    fn finish(value: Value, vm: &mut Vm, cancel: &CancellationToken) -> Result<Self, Fault>;
}

pub(in crate::api) trait Invoke {
    type Args<'a>;

    fn accepts(types: &[Ty], image: &ProgramImage) -> bool;

    fn execute(
        inputs: Self::Args<'_>,
        vm: &mut Vm,
        cancel: &CancellationToken,
        leading: Option<&TypedRoot>,
        run: impl FnOnce(&mut Vm, &[Argument<'_>]) -> Result<Value, ExecutionError>,
    ) -> Result<Value, ExecutionError>;
}

impl CallParameters for () {
    type Arguments<'a> = ();
}

impl Invoke for () {
    type Args<'a> = ();

    fn accepts(types: &[Ty], _: &ProgramImage) -> bool {
        types.is_empty()
    }

    fn execute(
        (): (),
        vm: &mut Vm,
        _: &CancellationToken,
        leading: Option<&TypedRoot>,
        run: impl FnOnce(&mut Vm, &[Argument<'_>]) -> Result<Value, ExecutionError>,
    ) -> Result<Value, ExecutionError> {
        match leading {
            Some(root) => run(vm, &[Argument::Ref(root)]),
            None => run(vm, &[]),
        }
    }
}

macro_rules! tuple {
    ($($idx:literal $arg:ident: $ty:ident),+) => {
        impl<$($ty: CallArgument),+> CallParameters for ($($ty,)+) {
            type Arguments<'a> = ($($ty::Given<'a>,)+);
        }

        impl<$($ty: CallArgument),+> Invoke for ($($ty,)+) {
            type Args<'a> = <Self as CallParameters>::Arguments<'a>;

            fn accepts(types: &[Ty], image: &ProgramImage) -> bool {
                matches!(types, [$($arg,)+] if $($ty::accepts_input($arg, image))&&+)
            }

            fn execute(
                ($($arg,)+): Self::Args<'_>,
                vm: &mut Vm,
                cancel: &CancellationToken,
                leading: Option<&TypedRoot>,
                run: impl FnOnce(&mut Vm, &[Argument<'_>]) -> Result<Value, ExecutionError>,
            ) -> Result<Value, ExecutionError> {
                let prepared = [$($ty::prepare($arg, vm, cancel, $idx)?,)+];
                match leading {
                    Some(root) => run(vm, &[Argument::Ref(root), $(prepared[$idx].argument()),+]),
                    None => run(vm, &[$(prepared[$idx].argument()),+]),
                }
            }
        }
    };
}

tuple!(0 a: A);
tuple!(0 a: A, 1 b: B);
tuple!(0 a: A, 1 b: B, 2 c: C);
tuple!(0 a: A, 1 b: B, 2 c: C, 3 d: D);

macro_rules! direct_input {
    ($ty:ty $(, $param:ident: $bound:ident)?) => {
        impl $(<$param: $bound>)? CallArgument for $ty {
            type Given<'a> = <Self as Parameter>::Input<'a>;
        }

        impl $(<$param: $bound>)? Input for $ty {
            type Arg<'a> = <Self as Parameter>::Input<'a>;

            fn accepts_input(ty: &Ty, _: &ProgramImage) -> bool {
                *ty == <Self as Parameter>::ty()
            }

            // Expose the infallible direct carrier to downstream tuple monomorphizations.
            #[inline]
            fn prepare<'a>(input: Self::Arg<'a>, _: &mut Vm, _: &CancellationToken, _: usize)
                -> Result<Prepared<'a>, Fault> {
                Ok(Prepared::Direct(<Self as sealed::Parameter>::argument(input)))
            }
        }
    };
}

macro_rules! direct {
    ($($ty:ty $([$param:ident: $bound:ident])?),+ $(,)?) => {$(
        direct_input!($ty $(, $param: $bound)?);

        impl $(<$param: $bound>)? CallResult for $ty {}

        impl $(<$param: $bound>)? Output for $ty {
            fn accepts_result(ty: &Ty, _: &ProgramImage) -> bool {
                *ty == <Self as Parameter>::ty()
            }

            #[inline]
            fn finish(value: Value, _: &mut Vm, _: &CancellationToken) -> Result<Self, Fault> {
                Ok(<Self as sealed::ValueType>::read(value))
            }
        }
    )+};
}

direct_input!(TaskScopeRoot);
direct!(
    (), bool, char, i8, i16, i32, i64, u8, u16, u32, u64, f32, f64, StringRoot,
    ArrayRoot<T> [T: ValueType], DtoRoot<T> [T: DtoReference],
    HostRoot<T> [T: HostDeclaration],
);

// Only the output type needs the image's codec. The Future itself crosses
// the factory boundary as a direct root, without polling or decoding it.
impl<R: CallResult> CallArgument for FutureRoot<R> {
    type Given<'a> = &'a Self;
}

impl<R: CallResult> Input for FutureRoot<R> {
    type Arg<'a> = &'a Self;

    fn accepts_input(ty: &Ty, image: &ProgramImage) -> bool {
        Self::accepts_result(ty, image)
    }

    #[inline]
    fn prepare<'a>(
        input: Self::Arg<'a>,
        _: &mut Vm,
        _: &CancellationToken,
        _: usize,
    ) -> Result<Prepared<'a>, Fault> {
        Ok(Prepared::Direct(Argument::Ref(&input.root)))
    }
}

impl<R: CallResult> CallResult for FutureRoot<R> {}

impl<R: CallResult> Output for FutureRoot<R> {
    fn accepts_result(ty: &Ty, image: &ProgramImage) -> bool {
        future_output(ty).is_some_and(|output| R::accepts_result(output, image))
    }

    #[inline]
    fn finish(value: Value, _: &mut Vm, _: &CancellationToken) -> Result<Self, Fault> {
        let Value::Ref(root) = value else {
            return Err(Fault::InvalidEntry);
        };
        debug_assert!(future_output(root.ty()).is_some());
        Ok(Self::new(root))
    }
}

// Static low-level Parameter carriers require an exact target. The SDK
// can also bind a module-relative payload against this particular image.
impl<T: NativeIdentity> CallArgument for NativeRoot<T> {
    type Given<'a> = &'a Self;
}

impl<T: NativeIdentity> Input for NativeRoot<T> {
    type Arg<'a> = &'a Self;

    fn accepts_input(ty: &Ty, image: &ProgramImage) -> bool {
        let TyKind::NativeObject(target) = ty.kind() else {
            return false;
        };
        let storage = image.native_storage();
        if let Some(installed) = storage.payload_type::<T>() {
            return installed == *ty;
        }
        // An exact marker cannot alias another carrier's installed payload.
        !storage.contains(&target.declaration) && T::exact_type().as_ref() == Some(ty)
    }

    fn prepare<'a>(
        input: Self::Arg<'a>,
        _: &mut Vm,
        _: &CancellationToken,
        _: usize,
    ) -> Result<Prepared<'a>, Fault> {
        Ok(Prepared::Direct(Argument::Ref(&input.root)))
    }
}

impl<T: NativeIdentity> CallResult for NativeRoot<T> {}

impl<T: NativeIdentity> Output for NativeRoot<T> {
    fn accepts_result(ty: &Ty, image: &ProgramImage) -> bool {
        Self::accepts_input(ty, image)
    }

    fn finish(value: Value, _: &mut Vm, _: &CancellationToken) -> Result<Self, Fault> {
        let Value::Ref(root) = value else {
            return Err(Fault::InvalidEntry);
        };
        Ok(Self::new(root))
    }
}

pub(in crate::api) trait Owned: Read + Write + 'static {}

// Structural results need the installed aggregate codec at consumption.
// String has its own replayable representation for independent waiters.
pub(in crate::api) trait Aggregate: Read + Write + 'static {}

impl<T: DtoDefinition + Read + Write> Aggregate for T {}

impl<T: SharedType> Aggregate for Shared<T> {}

impl<T: Aggregate> Owned for T {}

impl Owned for String {}

macro_rules! structural {
    ($ty:ty $(, $param:ident)*) => {
        impl<$($param: 'static),*> Aggregate for $ty where Self: Read + Write {}
    };
}

structural!(Vec<T>, T);
structural!(VecDeque<T>, T);
structural!(Box<[T]>, T);
structural!(HashSet<T, S>, T, S);
structural!(BTreeSet<T>, T);
structural!(HashMap<K, V, S>, K, V, S);
structural!(BTreeMap<K, V>, K, V);
structural!(Option<T>, T);
structural!(Result<T, E>, T, E);
structural!((A,), A);
structural!((A, B), A, B);
structural!((A, B, C), A, B, C);
structural!((A, B, C, D), A, B, C, D);

impl<T: Owned> CallArgument for T {
    type Given<'a> = Self;
}

impl<T: Owned> Input for T {
    type Arg<'a> = T;

    fn accepts_input(ty: &Ty, image: &ProgramImage) -> bool {
        T::element_type(Types::image(image)).as_ref() == Some(ty)
    }

    fn prepare<'a>(
        input: T,
        vm: &mut Vm,
        cancel: &CancellationToken,
        index: usize,
    ) -> Result<Prepared<'a>, Fault> {
        encode(vm, input, cancel, index).map(Prepared::Owned)
    }
}

impl<T: Owned> CallResult for T {}

impl<T: Owned> Output for T {
    fn accepts_result(ty: &Ty, image: &ProgramImage) -> bool {
        T::accepts_input(ty, image)
    }

    fn finish(value: Value, vm: &mut Vm, cancel: &CancellationToken) -> Result<Self, Fault> {
        let Value::Ref(root) = value else {
            return Err(Fault::InvalidEntry);
        };
        decode(vm, root, cancel)
    }
}

fn encode<T: Owned>(
    vm: &mut Vm,
    value: T,
    cancel: &CancellationToken,
    index: usize,
) -> Result<TypedRoot, Fault> {
    vm.convert(cancel, |scope| reference(value.write(scope, 0)?))
        .map_err(|e| ConversionStage::Input { index }.failure(e))
}

fn decode<T: Owned>(vm: &mut Vm, root: TypedRoot, cancel: &CancellationToken) -> Result<T, Fault> {
    vm.convert(cancel, |scope| T::read(DtoValue::from_root(root), scope, 0))
        .map_err(|e| ConversionStage::Output.failure(e))
}

/// An actor-local lease on a value with an owned conversion. Pass by shared
/// reference to reuse the same script object, or copy via Runtime::read_root.
pub struct Root<T> {
    value: TypedRoot,
    data: PhantomData<fn() -> T>,
}

impl<T> Root<T> {
    fn new(value: TypedRoot) -> Self {
        Self {
            value,
            data: PhantomData,
        }
    }
}

impl<T> fmt::Debug for Root<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Root")
            .field("ty", self.value.ty())
            .finish_non_exhaustive()
    }
}

impl<T: Owned> CallArgument for Root<T> {
    type Given<'a> = &'a Self;
}

impl<T: Owned> Input for Root<T> {
    type Arg<'a> = &'a Self;

    fn accepts_input(ty: &Ty, image: &ProgramImage) -> bool {
        T::accepts_input(ty, image)
    }

    fn prepare<'a>(
        input: Self::Arg<'a>,
        vm: &mut Vm,
        _: &CancellationToken,
        _: usize,
    ) -> Result<Prepared<'a>, Fault> {
        check_root(vm, input)?;
        Ok(Prepared::Direct(Argument::Ref(&input.value)))
    }
}

fn check_root<T: Owned>(vm: &Vm, root: &Root<T>) -> Result<(), Fault> {
    // Root slab validation checks the owning actor and live slot generation.
    // An actor cannot change lineages, even when adopting a new publication.
    vm.heap.root_slot(root.value.root())?;
    if T::element_type(vm.dto_types()).as_ref() != Some(root.value.ty()) {
        return Err(Fault::InvalidAggregateLayout);
    }
    Ok(())
}

impl<T: Owned> CallResult for Root<T> {}

impl<T: Owned> Output for Root<T> {
    fn accepts_result(ty: &Ty, image: &ProgramImage) -> bool {
        T::accepts_input(ty, image)
    }

    fn finish(value: Value, _: &mut Vm, _: &CancellationToken) -> Result<Self, Fault> {
        let Value::Ref(root) = value else {
            return Err(Fault::InvalidEntry);
        };
        Ok(Self::new(root))
    }
}

#[allow(
    private_bounds,
    reason = "root operations are restricted to Runtime's sealed reference codecs"
)]
impl Runtime {
    /// Convert once and keep the resulting object alive on this actor.
    pub fn root<T: Owned>(&mut self, value: T) -> Result<Root<T>, ExecutionError> {
        self.root_with_cancel(value, &CancellationToken::default())
    }

    /// Convert and root a value under the supplied cancellation token.
    pub fn root_with_cancel<T: Owned>(
        &mut self,
        value: T,
        cancel: &CancellationToken,
    ) -> Result<Root<T>, ExecutionError> {
        self.with_execution_cancel(cancel, |vm, cancel| {
            vm.admit(cancel)?;
            Ok(Root::new(encode(vm, value, cancel, 0)?))
        })
    }

    /// Copy the current contents of a live root into an owned Rust value.
    pub fn read_root<T: Owned>(&mut self, value: &Root<T>) -> Result<T, ExecutionError> {
        self.read_root_with_cancel(value, &CancellationToken::default())
    }

    /// Validate and copy a root under the supplied cancellation token.
    pub fn read_root_with_cancel<T: Owned>(
        &mut self,
        value: &Root<T>,
        cancel: &CancellationToken,
    ) -> Result<T, ExecutionError> {
        self.with_execution_cancel(cancel, |vm, cancel| {
            vm.admit(cancel)?;
            check_root(vm, value)?;
            Ok(decode(vm, value.value.clone(), cancel)?)
        })
    }
}
