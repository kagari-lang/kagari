//! Closed interface conversions linked in their supplying member.
use crate::{
    Runtime,
    error::RuntimeError,
    frame::types::arguments::TypeArgument,
    module::{ExecutableModule, execution::interfaces::PreparedUpcast},
};
use kagari_types::ty::{NominalTy, TyKind};
use std::sync::Arc;

#[derive(Debug)]
pub(crate) struct ClosedUpcast {
    source: TypeArgument,
    target: TypeArgument,
}

impl ClosedUpcast {
    pub(crate) fn source(&self) -> &NominalTy {
        let TyKind::Trait(nominal) = self.source.ty().kind() else {
            unreachable!("checked upcast source")
        };
        nominal
    }

    pub(crate) fn target(&self) -> &NominalTy {
        let TyKind::Trait(nominal) = self.target.ty().kind() else {
            unreachable!("checked upcast target")
        };
        nominal
    }
}

#[derive(Debug)]
pub(crate) struct FunctionUpcasts {
    entries: Box<[ClosedUpcast]>,
}

impl FunctionUpcasts {
    pub(super) fn link(
        runtime: &Runtime,
        owner: &ExecutableModule,
        operands: &[PreparedUpcast],
    ) -> Result<Option<Arc<Self>>, RuntimeError> {
        if operands.is_empty() {
            return Ok(None);
        }
        let entries = operands
            .iter()
            .map(|operand| prepare(runtime, owner, operand))
            .collect::<Result<_, _>>()?;
        Ok(Some(Arc::new(Self { entries })))
    }

    pub(crate) fn get(&self, index: usize) -> Option<&ClosedUpcast> {
        self.entries.get(index)
    }
}

fn prepare(
    runtime: &Runtime,
    owner: &ExecutableModule,
    operand: &PreparedUpcast,
) -> Result<ClosedUpcast, RuntimeError> {
    let mut types =
        runtime.resolve_type_arguments(owner, &[operand.source.clone(), operand.target.clone()])?;
    let target = types.pop().expect("two checked upcast types");
    let source = types.pop().expect("two checked upcast types");
    if !matches!(
        ((source.ty()).kind(), (target.ty()).kind()),
        (TyKind::Trait(_), TyKind::Trait(_))
    ) {
        return Err(RuntimeError::module_validation("invalid upcast type facts"));
    }
    Ok(ClosedUpcast { source, target })
}
