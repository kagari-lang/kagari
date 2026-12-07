use super::Links;
use crate::bytecode::compact_emit::{EmitError, check_cancel, check_limit};
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_bytecode::compact::program::{CompactTarget, CompactVTable};
use kagari_exec::{
    call_contracts::interface::InterfaceCallContract,
    declarations::callable::CallableImplementation,
    decode_limits::MAX_NESTED_RECORDS,
    exec_types::{
        ConcreteFunctionIdentity, InterfaceTable, InterfaceTableApplication, PublicItem,
        trait_contract,
    },
    updates::CallRequirement,
};
use kagari_mir::verify::VerifiedMirModule;
use kagari_types::{
    language::constructors::NativeTypeConstructor,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::collections::HashMap;

impl Links<'_> {
    pub(in crate::bytecode::compact_emit) fn vtable_index(
        &self,
        module: usize,
        app: &InterfaceTableApplication,
    ) -> Option<usize> {
        self.vtables[module]
            .iter()
            .position(|entry| &entry.application == app)
    }

    pub(in crate::bytecode::compact_emit) fn interface_call_index(
        &self,
        body: &ConcreteFunctionIdentity,
        call: &InterfaceCallContract,
        cancel: &CancellationToken,
    ) -> Result<Option<usize>, EmitError> {
        for (index, edge) in self
            .body_calls
            .get(body)
            .copied()
            .unwrap_or_default()
            .iter()
            .enumerate()
        {
            check_cancel(cancel)?;
            if matches!(edge, CallRequirement::Interface(contract) if contract.as_ref() == call) {
                return Ok(Some(index));
            }
        }
        Ok(None)
    }

    pub(super) fn project_vtables(
        &self,
        module: &VerifiedMirModule,
        cancel: &CancellationToken,
    ) -> Result<Vec<CompactVTable>, EmitError> {
        check_limit(
            module.interface_instances.len(),
            u16::MAX as usize,
            "compact vtables",
        )?;
        if module.interface_instances.is_empty() {
            return Ok(vec![]);
        }
        let unsupported = || {
            EmitError::UnsupportedMetadata(
                "compact vtables require closed local script implementations",
            )
        };
        let mut declarations = HashMap::new();
        for item in &module.abi.public_items {
            check_cancel(cancel)?;
            if let PublicItem::InterfaceTable(table) = item {
                declarations.insert(&table.key, table);
            }
        }
        let mut tables = Vec::new();
        for app in &module.interface_instances {
            check_cancel(cancel)?;
            let owner = app
                .key
                .authored()
                .filter(|id| id.module() == &module.identity)
                .ok_or_else(unsupported)?;
            let abi = declarations.get(&app.key).ok_or_else(unsupported)?;
            if app.arguments.is_empty() && static_string_default(abi) {
                continue;
            }
            if !app.arguments.is_empty()
                || !abi.generic_params.is_empty()
                || !abi.bounds.is_empty()
                || !abi.method_origins.is_empty()
            {
                return Err(unsupported());
            }
            let TyKind::Trait(interface) = abi.trait_type.kind() else {
                return Err(unsupported());
            };
            let contract = trait_contract(
                &module.identity,
                &module.abi.public_items,
                &module.abi.trait_contracts,
                &interface.declaration,
            )
            .ok_or_else(unsupported)?;
            check_limit(
                contract.methods.len(),
                MAX_NESTED_RECORDS,
                "compact vtable targets",
            )?;
            if contract.methods.is_empty() || abi.methods.len() != contract.methods.len() {
                return Err(unsupported());
            }
            for method in &abi.methods {
                check_cancel(cancel)?;
                if method.implementation != CallableImplementation::Script
                    || !method.signature.generic_params.is_empty()
                    || !method.signature.bounds.is_empty()
                {
                    return Err(unsupported());
                }
            }
            let mut targets = Vec::with_capacity(contract.methods.len());
            // The checked trait order, not the implementation order, defines method slots.
            for method in &contract.methods {
                check_cancel(cancel)?;
                let declaration = owner
                    .child(DefinitionKind::Method, &method.signature.name, 0)
                    .map_err(|_| unsupported())?;
                let identity = ConcreteFunctionIdentity {
                    declaration,
                    arguments: app.arguments.clone(),
                    generated: None,
                };
                let function = self.mir.function(&identity).ok_or_else(unsupported)?;
                targets.push(CompactTarget::Function(
                    self.function_ref(function.module, function.function),
                ));
            }
            tables.push(CompactVTable {
                application: app.clone(),
                targets,
            });
        }
        Ok(tables)
    }
}

// The authored String dependency eagerly lists its monomorphic Default impl.
// Keep the ABI and native records, but a receiver-less method has no boxed
// dispatch site. Static Native calls remain rejected by compact lowering.
fn static_string_default(table: &InterfaceTable) -> bool {
    let TyKind::Trait(interface) = table.trait_type.kind() else {
        return false;
    };
    let id = &interface.declaration;
    let string = Ty::builtin(BuiltinType::String);
    let [method] = table.methods.as_slice() else {
        return false;
    };
    table.key.module() == NativeTypeConstructor::String.declaration().module()
        && table.for_type == string
        && id.module().package() == "kagari-core"
        && id.module().path_eq(&["default"])
        && id.depth() == 1
        && id.kind() == Some(DefinitionKind::Trait)
        && id.name() == Some("Default")
        && id.occurrence() == Some(0)
        && interface.arguments.is_empty()
        && interface.associated_types.is_empty()
        && table.generic_params.is_empty()
        && table.bounds.is_empty()
        && table.method_origins.is_empty()
        && method.signature.name == "default"
        && method.signature.params.is_empty()
        && method.signature.generic_params.is_empty()
        && method.signature.bounds.is_empty()
        && method.signature.return_type == string
        && matches!(&method.implementation, CallableImplementation::Native(binding) if binding.module() == table.key.module())
}
