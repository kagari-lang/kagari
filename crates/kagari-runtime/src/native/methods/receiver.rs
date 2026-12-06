use crate::{
    Runtime,
    error::RuntimeError,
    frame::types::arguments::TypeArgument,
    module::{ExecutableModule, retention::ProgramLease},
    native::{
        binding::NativeResult,
        catalog::DeclarationCatalog,
        conversion::{IntoKagari, KagariType, context::ConversionContext},
        types::Type,
    },
    value::{carriers::RootedValue, view::ValueView},
};
use kagari_types::ty::TyKind;

#[derive(Debug, Clone)]
pub(crate) struct AppliedReceiver {
    owner: ExecutableModule,
    argument: TypeArgument,
    _program: ProgramLease,
}

impl AppliedReceiver {
    pub(crate) fn new(
        owner: ExecutableModule,
        argument: TypeArgument,
        program: ProgramLease,
    ) -> Self {
        Self {
            owner,
            argument,
            _program: program,
        }
    }

    pub(crate) fn owner(&self) -> &ExecutableModule {
        &self.owner
    }

    pub(crate) fn type_argument(&self) -> &TypeArgument {
        &self.argument
    }

    pub(crate) fn validate(&self, runtime: &Runtime) -> NativeResult<()> {
        runtime.validate_executable_module(&self.owner)?;
        self.argument.validate(runtime)
    }

    pub(crate) fn matches(&self, other: &Self) -> bool {
        self.owner.installation_id() == other.owner.installation_id()
            && self
                .argument
                .view(&self.owner)
                .compatible(other.argument.view(&other.owner))
    }
}

#[derive(Debug)]
pub(super) struct RetainedReceiver {
    pub(super) root: RootedValue,
    pub(super) applied: AppliedReceiver,
}

impl KagariType for RetainedReceiver {
    fn kagari_type(_: &DeclarationCatalog) -> NativeResult<Type> {
        Err(RuntimeError::module_validation(
            "method receiver needs an installed type",
        ))
    }

    fn check_type(cx: &ConversionContext<'_>, expected: &TypeArgument) -> NativeResult<()> {
        expected.validate(cx.runtime())?;
        if matches!(
            (expected.ty()).kind(),
            TyKind::Struct(_) | TyKind::NativeObject(_)
        ) {
            Ok(())
        } else {
            Err(RuntimeError::module_validation("method receiver type"))
        }
    }
}

impl IntoKagari for RetainedReceiver {
    fn into_kagari<'call>(
        self,
        cx: &mut ConversionContext<'call>,
        expected: &TypeArgument,
    ) -> NativeResult<ValueView<'call>> {
        self.applied.validate(cx.runtime())?;
        if !self
            .applied
            .argument
            .view(&self.applied.owner)
            .compatible(expected.view(cx.owner()))
        {
            return Err(RuntimeError::module_validation("method receiver scope"));
        }
        let value = cx.import(&self.root)?;
        cx.check_value(expected, &value)?;
        Ok(value)
    }
}
