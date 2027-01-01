//! Function-local suspension tests, independent of the linked declaration inventory.
mod tests;

use crate::{
    analysis::FunctionAnalysis,
    function::MirModule,
    verify::{Context, MirVerificationError, layout::ModuleIndex, verify_function},
};

fn analyze_entry(module: &MirModule) -> Result<FunctionAnalysis, MirVerificationError> {
    let function = &module.functions[0];
    let context = Context {
        function: Some(function.id),
        block: None,
        instruction: None,
        span: None,
        cancel: &Default::default(),
    };
    let checked = ModuleIndex {
        module,
        named: Default::default(),
        methods: Default::default(),
        structures: Default::default(),
        enumerations: Default::default(),
    };
    verify_function(&checked, function, true, context)
}
