//! Retained scope capabilities for typed calls; only the separate owner controls lifetime.
use crate::{
    error::RuntimeError,
    frame::types::arguments::TypeArgument,
    native::{
        binding::NativeResult,
        catalog::DeclarationCatalog,
        conversion::{FromKagari, IntoKagari, KagariType, context::ConversionContext},
        types::Type,
    },
    task::control::TaskScopeOwner,
    value::{carriers::RootedValue, view::ValueView},
};
use kagari_exec::declarations::native::NativeStorageLayout;
use kagari_types::ty::TyKind;

/// A cloneable script capability. Retaining it does not keep a scope open after
/// its TaskScopeOwner closes or drops, and does not grant scheduling authority.
#[derive(Debug, Clone)]
pub struct TaskScope(RootedValue);

impl TaskScopeOwner {
    pub fn handle(&self) -> TaskScope {
        TaskScope(self.capability.clone())
    }
}

impl KagariType for TaskScope {
    fn kagari_type(_: &DeclarationCatalog) -> NativeResult<Type> {
        Err(RuntimeError::module_validation(
            "TaskScope requires an installed signature",
        ))
    }

    fn check_type(cx: &ConversionContext<'_>, expected: &TypeArgument) -> NativeResult<()> {
        let declaration = cx.runtime().task_role(NativeStorageLayout::TaskScope)?;
        if matches!((expected.ty()).kind(), TyKind::NativeObject(nominal) if nominal.declaration == declaration && nominal.arguments.is_empty() && nominal.associated_types.is_empty())
        {
            Ok(())
        } else {
            Err(RuntimeError::module_validation("TaskScope type mismatch"))
        }
    }
}

impl IntoKagari for TaskScope {
    fn into_kagari<'call>(
        self,
        cx: &mut ConversionContext<'call>,
        expected: &TypeArgument,
    ) -> NativeResult<ValueView<'call>> {
        Self::check_type(cx, expected)?;
        let value = cx.import(&self.0)?;
        cx.check_value(expected, &value)?;
        Ok(value)
    }
}

impl FromKagari for TaskScope {
    const PRESERVES_IDENTITY: bool = true;

    fn from_kagari(
        cx: &mut ConversionContext<'_>,
        expected: &TypeArgument,
        value: &ValueView<'_>,
    ) -> NativeResult<Self> {
        Self::check_type(cx, expected)?;
        cx.check_value(expected, value)?;
        cx.retain(value).map(Self)
    }
}
