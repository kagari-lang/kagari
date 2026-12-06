//! Function-owned layout operands are closed at link time.
#[cfg(feature = "execution-diagnostics")]
use crate::diagnostics::{self, Event};
use crate::{
    Runtime,
    error::RuntimeError,
    module::{
        EnumVariantRef, ExecutableModule, StructLayoutRef,
        execution::{
            ExecutionFunction,
            aggregates::{AggregateKind, AggregateOperand, LayoutSite},
        },
        linked_execution::LinkedFunction,
    },
};
use kagari_bytecode::module::BytecodeFunction;
use kagari_types::ty::Ty;
use std::{collections::HashMap, sync::Arc};

#[derive(Debug, Clone)]
pub(crate) enum AggregateLayout {
    Struct(StructLayoutRef),
    Enum(EnumVariantRef),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct LayoutOperand {
    aggregate: AggregateKind,
    arguments: Box<[Ty]>,
}

#[derive(Debug)]
pub(crate) struct FunctionLayouts {
    sites: Box<[(usize, usize)]>,
    operands: Box<[AggregateLayout]>,
}

impl LinkedFunction {
    pub(crate) fn ready_field_layout(&self, site: LayoutSite) -> Option<&StructLayoutRef> {
        let AggregateLayout::Struct(layout) = self.layouts.as_ref()?.get(site)? else {
            return None;
        };
        Some(layout)
    }
}

impl FunctionLayouts {
    pub(super) fn link(
        runtime: &Runtime,
        owner: &ExecutableModule,
        function: &BytecodeFunction,
        prepared: &ExecutionFunction,
    ) -> Result<Option<Arc<Self>>, RuntimeError> {
        if !prepared.has_layout_operands {
            return Ok(None);
        }
        let mut sites = Vec::new();
        let mut operands = Vec::new();
        let mut identities = HashMap::new();
        for (pc, instruction) in function.instructions.iter().enumerate() {
            let Some(input) = AggregateOperand::from_instruction(instruction) else {
                continue;
            };
            let operand = LayoutOperand {
                aggregate: input.kind,
                arguments: input.arguments.into(),
            };
            let index = if let Some(&index) = identities.get(&operand) {
                index
            } else {
                let index = operands.len();
                operands.push(operand.prepare(runtime, owner)?);
                identities.insert(operand, index);
                index
            };
            sites.push((pc, index));
        }
        Ok((!sites.is_empty()).then(|| {
            Arc::new(Self {
                sites: sites.into_boxed_slice(),
                operands: operands.into_boxed_slice(),
            })
        }))
    }

    pub(crate) fn site(&self, pc: usize) -> Option<LayoutSite> {
        self.sites
            .binary_search_by_key(&pc, |&(pc, _)| pc)
            .ok()
            .map(LayoutSite)
    }

    pub(crate) fn get(&self, site: LayoutSite) -> Option<&AggregateLayout> {
        self.operands.get(self.sites.get(site.0)?.1)
    }
}

impl LayoutOperand {
    fn prepare(
        &self,
        runtime: &Runtime,
        owner: &ExecutableModule,
    ) -> Result<AggregateLayout, RuntimeError> {
        #[cfg(feature = "execution-diagnostics")]
        diagnostics::record(Event::LayoutOperandPreparation);
        let arguments = self.arguments.as_ref();
        let invalid = || RuntimeError::module_validation("invalid closed layout operand");
        if !arguments.iter().all(Ty::is_concrete) {
            return Err(invalid());
        }
        match self.aggregate {
            AggregateKind::Struct(id) => runtime
                .modules
                .applied_struct_layout(owner, id, arguments, None)
                .map(AggregateLayout::Struct),
            AggregateKind::Enum(id, variant) => {
                // Declaration layouts are applied only through scoped Native/Host arguments.
                let layout = owner
                    .bytecode
                    .enumerations
                    .get(id.index())
                    .ok_or_else(invalid)?;
                if layout.arguments != arguments {
                    return Err(invalid());
                }
                runtime
                    .modules
                    .applied_enum_variant(owner, id, arguments, variant, None)
                    .map(AggregateLayout::Enum)
            }
        }
        .ok_or_else(invalid)
    }
}
