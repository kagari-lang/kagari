//! Execute a checked native callback with its prepared signature.
use crate::{
    error::RuntimeError,
    native::{
        binding::NativeResult,
        context::{LinkedCallable, ScriptCall, ScriptInvoker, SelectedCall},
        conversion::{arguments::ArgumentValues, context::ConversionContext},
    },
    value::view::ValueView,
};

impl LinkedCallable {
    /// Execute an already selected relationship using caller-protected inputs.
    /// The conversion owns the destination before callee scratch is admitted.
    pub(in crate::native) fn call_source<'call>(
        &self,
        cx: &mut ConversionContext<'call>,
        invoke: ScriptInvoker,
        values: ArgumentValues<'_>,
    ) -> NativeResult<ValueView<'call>> {
        let owner = self.owner(cx.owner())?;
        cx.runtime().validate_executable_module(&owner)?;
        if cx.owner().program_identity() != owner.program_identity()
            || cx.owner().slot() != owner.slot()
        {
            return Err(RuntimeError::module_validation("selected conversion owner"));
        }
        let signature = self.scoped_signature.get().ok_or_else(|| {
            RuntimeError::module_validation("selected call signature is not prepared")
        })?;
        cx.validate_arguments(values)?;
        if values.len() != signature.params.len() {
            return Err(RuntimeError::module_validation("native callback arguments"));
        }
        for (index, expected) in signature.params.iter().enumerate() {
            let value = cx.argument_value(values, index)?;
            if !cx.matches_value(expected, &value)? {
                return Err(RuntimeError::module_validation("native callback arguments"));
            }
        }
        let (location, destination) = cx.result_place()?;
        let published = match self.primitive {
            Some(primitive) => cx
                .runtime_mut()
                .invoke_standard_builtin(&owner, primitive, values, destination)
                .map_err(|error| error.into_runtime_error())?,
            None => {
                let selected =
                    SelectedCall::new(&owner, self, cx.owner_origin(), cx.owner_metadata());
                invoke(
                    cx.runtime_mut(),
                    &owner,
                    ScriptCall::Selected(&selected),
                    values,
                    destination,
                )?
            }
        };
        let value = cx.published_result(published, location)?;
        if !cx.matches_value(&signature.result, &value)? {
            return Err(RuntimeError::module_validation("native callback result"));
        }
        Ok(value)
    }
}
