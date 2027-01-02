//! Exact fixed numeric arrays at the dynamic SDK boundary.

use std::fmt;

use kagari_types::ty::{Ty, TyKind};

use crate::{
    api::{
        runtime::Runtime,
        value::{ArrayRoot, Parameter, sealed::ValueType},
    },
    scalar::ArrayElement,
    vm::{ExecutionError, Fault, TypedRoot, Value as Returned, Vm},
};

use super::{ValType, Value};

pub(super) fn is_numeric_array(ty: &Ty) -> bool {
    matches!(ty.array_element().map(Ty::kind), Some(TyKind::Builtin(kind)) if kind.number_type().is_some())
}

/// A fixed numeric array retained by its issuing actor. Clones share the lease.
#[derive(Clone)]
pub struct DynamicArrayRoot(TypedRoot);

impl fmt::Debug for DynamicArrayRoot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DynamicArrayRoot")
            .field("ty", self.ty())
            .finish_non_exhaustive()
    }
}

impl DynamicArrayRoot {
    pub(super) fn new(vm: &mut Vm, ty: &Ty, root: TypedRoot) -> Result<Self, Fault> {
        if root.ty() != ty || !is_numeric_array(ty) {
            return Err(Fault::InvalidEntry);
        }
        let array = Self(root);
        array.checked_root(vm)?;
        Ok(array)
    }

    pub(super) fn ty(&self) -> &Ty {
        self.0.ty()
    }

    pub(super) fn checked_root(&self, vm: &mut Vm) -> Result<&TypedRoot, Fault> {
        vm.heap.root_slot(self.0.root())?;
        Ok(&self.0)
    }
}

fn typed_array<T: ArrayElement>(value: &Value) -> Result<ArrayRoot<T>, Fault> {
    if let Value::Array(array) = value
        && array.ty().array_element() == Some(&Ty::builtin(T::TYPE))
    {
        // Recover the exact typed lease, not a reinterpretation by element size.
        // The typed borrow resolves its actor and generation at the point of use.
        return Ok(ArrayRoot::read(Returned::Ref(array.0.clone())));
    }
    Err(Fault::ArgumentTypeMismatch {
        index: 0,
        expected: ValType::Array(ArrayRoot::<T>::ty()),
        actual: value.ty(),
    })
}

impl Runtime {
    /// Borrow an exact numeric array without copying. Shared loans may coexist.
    pub fn borrow_dynamic_array<T: ArrayElement>(
        &self,
        value: &Value,
    ) -> Result<&[T], ExecutionError> {
        self.borrow(&typed_array::<T>(value)?)
    }

    /// Borrow an exact numeric array exclusively, including when it is empty.
    /// Writes are visible to all aliases after the loan ends.
    pub fn borrow_dynamic_array_mut<T: ArrayElement>(
        &mut self,
        value: &Value,
    ) -> Result<&mut [T], ExecutionError> {
        self.borrow_mut(&typed_array::<T>(value)?)
    }
}

#[cfg(test)]
mod tests {
    use std::ptr;

    use kagari_base::cancellation::CancellationToken;
    use kagari_source::source::SourceFile;

    use super::*;
    use crate::{
        api::{
            compact_fixture::compile_fixture,
            program::{BindError, Program},
            runtime::conversion::Source,
            tests::stripped,
        },
        error::RuntimeErrorKind,
        native::bundled::CompactProviders,
        vm::RuntimeLimits,
    };

    fn program() -> Program {
        let cancel = CancellationToken::default();
        let source = include_str!("../../../../tests/fixtures/dynamic-array.kgr");
        let draft = compile_fixture(
            SourceFile::new("dynamic-array.kgr", source),
            None,
            &[],
            &cancel,
        );
        CompactProviders::core(&cancel)
            .unwrap()
            .into_engine()
            .link(stripped(draft, &cancel), &cancel)
            .unwrap()
    }

    #[test]
    fn exact_loans_share_storage_with_all_numeric_widths() {
        let mut actor = program().runtime(RuntimeLimits::default());
        macro_rules! round_trip {
            ($($ty:ty),+) => {$(
                let owned = actor.root(vec![<$ty>::MIN, <$ty>::MAX]).unwrap();
                let root = DynamicArrayRoot::new(
                    &mut actor.vm,
                    &ArrayRoot::<$ty>::ty(),
                    owned.source().clone(),
                ).unwrap();
                let value = Value::Array(root);
                assert_eq!(actor.borrow_dynamic_array::<$ty>(&value).unwrap(), &[<$ty>::MIN, <$ty>::MAX]);
                actor.borrow_dynamic_array_mut::<$ty>(&value).unwrap().swap(0, 1);
                assert_eq!(actor.snapshot(&owned).unwrap(), [<$ty>::MAX, <$ty>::MIN]);
            )+};
        }
        round_trip!(i8, i16, i32, i64, u8, u16, u32, u64, f32, f64);
    }

    #[test]
    fn dynamic_aliases_survive_collection_but_not_actor_transfer() {
        let program = program();
        let mut actor = program.runtime(RuntimeLimits::default());
        let mut other = program.runtime(RuntimeLimits::default());
        let samples = program.function("samples").unwrap();
        let read = program.function("read_pair").unwrap();
        let value = actor.call_dynamic(&samples, &[]).unwrap();
        assert_eq!(value.ty(), ValType::Array(ArrayRoot::<f32>::ty()));
        let alias = value.clone();
        let first = actor.borrow_dynamic_array::<f32>(&value).unwrap();
        let second = actor.borrow_dynamic_array::<f32>(&alias).unwrap();
        assert!(ptr::eq(first, second));
        actor.borrow_dynamic_array_mut::<f32>(&alias).unwrap()[1] = 3.25;
        drop(value);
        actor.collect_idle().unwrap();
        let args = [alias.clone(), alias];
        assert!(matches!(
            actor.call_dynamic(&read, &args),
            Ok(Value::F32(4.75))
        ));
        let entry = actor.run_entry().unwrap();
        for error in [
            other.borrow_dynamic_array::<f32>(&args[0]).unwrap_err(),
            other.borrow_dynamic_array_mut::<f32>(&args[0]).unwrap_err(),
            other.call_dynamic(&read, &args).unwrap_err(),
            other
                .entry_dynamic_rooted(&entry, &CancellationToken::default())
                .unwrap_err(),
        ] {
            assert_eq!(error.kind(), RuntimeErrorKind::StaleHandle);
        }
    }

    #[test]
    fn empty_arrays_still_require_the_exact_element_type() {
        let program = program();
        assert!(matches!(
            program.function("flags"),
            Err(BindError::Signature)
        ));
        let mut actor = program.runtime(RuntimeLimits::default());
        let value = actor
            .call_dynamic(&program.function("empty").unwrap(), &[])
            .unwrap();
        assert!(
            actor
                .borrow_dynamic_array_mut::<i32>(&value)
                .unwrap()
                .is_empty()
        );
        for error in [
            actor.borrow_dynamic_array::<u32>(&value).unwrap_err(),
            actor.borrow_dynamic_array_mut::<f32>(&value).unwrap_err(),
            actor
                .borrow_dynamic_array::<i32>(&Value::I32(0))
                .unwrap_err(),
        ] {
            assert!(matches!(
                error.kind(),
                RuntimeErrorKind::ArgumentTypeMismatch { index: 0, .. }
            ));
        }
        let Value::Array(array) = value else {
            panic!("expected array")
        };
        assert!(matches!(
            DynamicArrayRoot::new(&mut actor.vm, &ArrayRoot::<u32>::ty(), array.0),
            Err(Fault::InvalidEntry)
        ));
    }
}
