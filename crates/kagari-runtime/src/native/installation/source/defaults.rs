//! A checked authored default and its private Rust preparation template.

use crate::native::{
    assembly::authoring::PendingBinding,
    binding::NativeResult,
    builder::default_lowering::{
        DefaultTemplateSpec, default_template_name, lower_default, trait_default_assumptions,
    },
    catalog::{DeclarationCatalog, source::conflict},
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, table::DefinitionId},
};
use kagari_types::{
    declaration::NativeDeclaration,
    ty::{GenericParam, Ty},
};

pub(super) enum TargetOwner {
    Module,
    Trait(DefinitionId),
    Impl(DefinitionId),
}

pub(super) struct PreparedTarget {
    pub(super) authored: NativeDeclaration,
    pub(super) preparation: NativeDeclaration,
    pub(super) binding: PendingBinding,
    pub(super) owner: TargetOwner,
}

impl PreparedTarget {
    pub(super) fn new(
        catalog: &DeclarationCatalog,
        authored: NativeDeclaration,
        binding: PendingBinding,
        owner: TargetOwner,
        cancel: &CancellationToken,
    ) -> NativeResult<Self> {
        let TargetOwner::Trait(trait_owner) = owner else {
            return Ok(Self {
                preparation: authored.clone(),
                authored,
                binding,
                owner,
            });
        };
        if authored.path_operation.is_some() {
            return Err(conflict(
                "authored Native defaults cannot bind a Host path service",
            ));
        }
        let contract = catalog
            .traits
            .get_id(trait_owner)
            .expect("checked authored default owner");
        let definitions = catalog.definitions();
        let module = definitions.resolve(trait_owner).map_err(conflict)?.module();
        let context = catalog.definition_context();
        let root = context.intern_root(module).map_err(conflict)?;
        let name = default_template_name(&contract.name, &authored.function.name);
        let template = context
            .intern_child(root, DefinitionKind::Function, &name, 0)
            .map_err(conflict)?;
        let arguments = [Ty::SelfType(trait_owner)]
            .into_iter()
            .chain(
                authored
                    .function
                    .generic_params
                    .iter()
                    .map(GenericParam::as_type),
            )
            .collect::<Vec<_>>();
        let lowered = lower_default(
            DefaultTemplateSpec {
                template,
                method: &authored.function,
                arguments: &arguments,
                assumptions: &trait_default_assumptions(trait_owner, contract),
                requirements: &authored.callable_requirements,
                concrete_result: authored.concrete_result.as_ref(),
            },
            &context.snapshot(),
            cancel,
        )
        .map_err(conflict)?;
        let binding = binding.for_default(
            authored.declaration,
            authored.function.clone(),
            template,
            lowered.binding_signature(),
        );
        Ok(Self {
            authored,
            preparation: NativeDeclaration {
                declaration: template,
                function: lowered.template,
                path_operation: None,
                concrete_result: lowered.concrete_result,
                callable_requirements: lowered.requirements,
            },
            binding,
            owner,
        })
    }
}
