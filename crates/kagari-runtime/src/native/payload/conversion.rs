use crate::{
    error::RuntimeError,
    frame::types::arguments::TypeArgument,
    native::{
        binding::NativeResult,
        catalog::DeclarationCatalog,
        conversion::{FromKagari, IntoKagari, KagariType, context::ConversionContext},
        payload::Opaque,
        rust_type::mapped_storage,
        schema::TypeRegistration,
        storage::NativePayload,
        types::Type,
    },
    value::view::ValueView,
};
use kagari_types::ty::TyKind;

impl<T: NativePayload> KagariType for Opaque<T> {
    fn kagari_type(catalog: &DeclarationCatalog) -> NativeResult<Type> {
        catalog.rust_type::<Self>()
    }

    fn register_type(registration: &mut TypeRegistration<'_>) -> NativeResult<Type> {
        registration.opaque::<T>()
    }

    fn check_type(cx: &ConversionContext<'_>, expected: &TypeArgument) -> NativeResult<()> {
        if !matches!((expected.ty()).kind(), TyKind::NativeObject(_)) {
            return Err(RuntimeError::module_validation(
                "native object requires an opaque storage type",
            ));
        }
        mapped_storage::<T>(cx.runtime(), cx.owner(), expected).map(|_| ())
    }
}

impl<T: NativePayload> FromKagari for Opaque<T> {
    const PRESERVES_IDENTITY: bool = true;

    fn from_kagari(
        cx: &mut ConversionContext<'_>,
        expected: &TypeArgument,
        value: &ValueView<'_>,
    ) -> NativeResult<Self> {
        Self::from_checked(cx, expected, value)
    }
}

impl<T: NativePayload> IntoKagari for Opaque<T> {
    fn into_kagari<'call>(
        self,
        cx: &mut ConversionContext<'call>,
        expected: &TypeArgument,
    ) -> NativeResult<ValueView<'call>> {
        Self::check_type(cx, expected)?;
        let value = self.conversion(cx, expected)?;
        cx.check_value(expected, &value)?;
        Ok(value)
    }
}

impl<T: Send + 'static> Opaque<T> {
    pub(crate) fn from_checked(
        cx: &mut ConversionContext<'_>,
        expected: &TypeArgument,
        value: &ValueView<'_>,
    ) -> NativeResult<Self> {
        mapped_storage::<T>(cx.runtime(), cx.owner(), expected)?;
        cx.check_value(expected, value)?;
        let owner = cx.owner();
        let origin = cx.owner_origin();
        let native_type = cx
            .runtime_mut()
            .prepare_native_type(owner, expected.clone(), origin)?;
        cx.check_native_view::<T>(value, native_type.contract())?;
        let root = cx.retain(value)?;
        Ok(Self { root, native_type })
    }
}
