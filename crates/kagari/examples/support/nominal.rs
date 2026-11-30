//! Adapt derived codecs to ordinary authored records instead of generating declarations.
use kagari_common::identity::{
    DefinitionKind, DefinitionPath, DefinitionPathSegment, ModuleIdentity, PackageId,
};
use kagari_runtime::{
    error::RuntimeError,
    frame::types::arguments::TypeArgument,
    native::{
        binding::NativeResult,
        catalog::DeclarationCatalog,
        conversion::{FromKagari, IntoKagari, KagariType, context::ConversionContext},
        types::Type,
    },
    value::view::ValueView,
};
use kagari_types::ty::Ty;

pub trait AuthoredNominal {
    const MODULE: &'static str;
    const NAME: &'static str;
    const KIND: DefinitionKind;

    fn path() -> DefinitionPath {
        DefinitionPath {
            module: ModuleIdentity {
                package: PackageId("game".into()),
                path: vec![Self::MODULE.into()],
            },
            path: vec![DefinitionPathSegment {
                kind: Self::KIND,
                name: Self::NAME.into(),
                occurrence: 0,
            }],
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct Authored<T>(pub T);

impl<T: AuthoredNominal> KagariType for Authored<T> {
    fn kagari_type(catalog: &DeclarationCatalog) -> NativeResult<Type> {
        catalog.type_reference(&T::path())?.apply([])
    }

    fn check_type(_: &ConversionContext<'_>, expected: &TypeArgument) -> NativeResult<()> {
        // The installed conversion catalog is not a registry of Script DTOs.
        // Compare the exact nominal in the verified call signature instead.
        let nominal = match (T::KIND, expected.ty()) {
            (DefinitionKind::Struct, Ty::Struct(nominal))
            | (DefinitionKind::Enum, Ty::Enum(nominal)) => Some(nominal),
            _ => None,
        };
        if nominal.is_some_and(|nominal| {
            nominal.arguments.is_empty()
                && nominal.associated_types.is_empty()
                && expected.definitions().lookup(&T::path()) == Some(nominal.declaration)
        }) {
            Ok(())
        } else {
            Err(RuntimeError::module_validation(format!(
                "Rust codec requires the authored type {}::{}",
                T::MODULE,
                T::NAME
            )))
        }
    }
}

impl<T: AuthoredNominal + IntoKagari> IntoKagari for Authored<T> {
    fn into_kagari<'call>(
        self,
        cx: &mut ConversionContext<'call>,
        expected: &TypeArgument,
    ) -> NativeResult<ValueView<'call>> {
        self.0.into_kagari(cx, expected)
    }
}

impl<T: AuthoredNominal + FromKagari> FromKagari for Authored<T> {
    const PRESERVES_IDENTITY: bool = T::PRESERVES_IDENTITY;

    fn from_kagari(
        cx: &mut ConversionContext<'_>,
        expected: &TypeArgument,
        value: &ValueView<'_>,
    ) -> NativeResult<Self> {
        T::from_kagari(cx, expected, value).map(Self)
    }
}
