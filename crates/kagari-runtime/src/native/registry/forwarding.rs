//! Admit only the installed forwarding implementation or the exact source-owned blanket.
use super::{NativeRegistry, dependencies::implementation_matches};
use crate::{error::RuntimeError, native::binding::NativeResult};
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_bytecode::module::BytecodeModule;
use kagari_exec::{
    declarations::callable::{CallableImplementation, MethodPolicy},
    exec_types::{InterfaceTable, PublicItem, named::NamedContract},
};
use kagari_types::{
    language::{
        Protocol,
        conversion::{is_library_forwarding_trait, library_forwarding_header_valid},
    },
    ty::{Ty, TyKind},
};
use std::collections::HashSet;

/// Bytecode verification ties the member signature to the trait and the table to
/// its named header. Additionally require the library domain and a direct script body.
pub(super) fn source_member(table: &InterfaceTable) -> Option<DefinitionId> {
    let TyKind::Trait(interface) = table.trait_type.kind() else {
        return None;
    };
    let [method] = table.methods.as_slice() else {
        return None;
    };
    let name = if interface.associated_types.is_empty() {
        "into"
    } else {
        "try_into"
    };
    let declaration = table.key.authored()?;
    if !table.associated_consts.is_empty()
        || !table.associated_type_families.is_empty()
        || !table.method_origins.is_empty()
        || method.signature.name != name
        || !matches!(method.signature.params.as_slice(), [receiver] if receiver.name == "self" && !receiver.mutable && receiver.ty == table.for_type)
        || method.implementation != CallableImplementation::Script
        || method.host_policy.is_some()
        || method.method_policy != MethodPolicy::default()
        || !method.signature.bounds.is_empty()
        || !method.signature.generic_params.is_empty()
        || !library_forwarding_header_valid(
            declaration,
            &table.generic_params,
            &table.for_type,
            interface,
            &table.bounds,
        )
    {
        return None;
    }
    declaration.child(DefinitionKind::Method, name, 0).ok()
}

impl NativeRegistry {
    pub(super) fn validate_forwarding(&self, module: &BytecodeModule) -> NativeResult<()> {
        let invalid = || {
            RuntimeError::module_validation(
                "conversion blanket differs from its installed implementation",
            )
        };
        let source_owner = !self.catalog.contains_module(&Protocol::From.module());
        let mut tables = HashSet::new();
        let mut interfaces = HashSet::new();
        for item in &module.public_items {
            let PublicItem::InterfaceTable(table) = item else {
                continue;
            };
            let TyKind::Trait(interface) = table.trait_type.kind() else {
                continue;
            };
            if !is_library_forwarding_trait(&interface.declaration) {
                continue;
            }
            let declaration = table.key.authored().ok_or_else(invalid)?;
            if !tables.insert(declaration.clone())
                || !interfaces.insert(interface.declaration.clone())
            {
                return Err(invalid());
            }
            if source_owner {
                if module.identity != Protocol::From.module() || source_member(table).is_none() {
                    return Err(invalid());
                }
                continue;
            }
            let expected = self
                .catalog
                .implementations
                .get(declaration)
                .ok_or_else(invalid)?;
            let [method] = expected.methods.as_slice() else {
                return Err(invalid());
            };
            let member = declaration
                .child(DefinitionKind::Method, &method.signature.name, 0)
                .map_err(|_| invalid())?;
            if !implementation_matches(declaration, expected, table)
                || !self.owned_traits.contains(&interface.declaration)
                || table.methods.len() != 1
                || !table.method_origins.is_empty()
                || method.implementation != CallableImplementation::Script
                || !self.scripts.contains_key(&member)
            {
                return Err(invalid());
            }
        }
        // Header-only declarations cannot authorize a second domain. Linked verification
        // already requires a corresponding exact named header for every non-bridge table.
        for record in &module.named_declarations {
            if let NamedContract::Implementation(header) = &record.contract
                && let Some(TyKind::Trait(interface)) = (header.trait_type).as_ref().map(Ty::kind)
                && is_library_forwarding_trait(&interface.declaration)
                && !tables.contains(&record.declaration)
            {
                return Err(invalid());
            }
        }
        if module.identity == Protocol::From.module() {
            if source_owner {
                return (interfaces.len() == 2).then_some(()).ok_or_else(invalid);
            }
            for (id, contract) in self
                .catalog
                .traits
                .iter()
                .filter(|(id, _)| is_library_forwarding_trait(id))
            {
                let public = module.public_items.iter().any(|item| {
                    matches!(item, PublicItem::Trait(actual) if actual.name == contract.name)
                });
                if !public || !interfaces.contains(id) {
                    return Err(invalid());
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        Runtime,
        interpreter_tests::common::round_trip_bytecode,
        module::entry::ProgramEntry,
        test_support::{authored, bytecode::load_bytecode},
    };

    use kagari_bytecode::{
        instruction::{BytecodeInstruction, CallTarget},
        program::updates::{self, EvidenceInputs},
    };
    use kagari_types::language::Protocol;

    #[test]
    fn authored_blanket_rejects_a_linked_call_to_a_same_signature_wrapper() {
        let input = round_trip_bytecode(
            authored::compile(
                "installed-conversion.kgr",
                include_str!("../../../tests/fixtures/native/installed-conversion.kgr"),
                &[],
            )
            .into_unverified(),
        );
        let mut runtime = Runtime::default();
        let loaded = load_bytecode(&mut runtime, "forward", input.clone()).unwrap();
        let result: i64 = runtime
            .execute_typed(&loaded, ProgramEntry::Main, (), &Default::default())
            .unwrap();
        assert_eq!(result, 42);
        // Redirect the closed i32 -> Token call, not its signature. The wrapper
        // even calls the same implementation, but it is not the selected member.
        let mut forged = input;
        let root = forged.root;
        let functions = &forged.modules[root.index()].functions;
        let target = |name: &str| functions.iter().find(|f| f.name == name).unwrap().id;
        let (from, wrapper) = (target("from"), target("wrapper"));
        let convert = forged
            .modules
            .iter_mut()
            .find(|m| m.identity == Protocol::From.module())
            .unwrap();
        let call = convert
            .functions
            .iter_mut()
            .flat_map(|f| &mut f.instructions)
            .find_map(|insn| match insn {
                BytecodeInstruction::Call {
                    callee: CallTarget::ModuleFunction { module, function },
                    ..
                } if *module == root && *function == from => Some(function),
                _ => None,
            })
            .expect("concrete blanket calls the selected From implementation");
        *call = wrapper;
        // Present a self-consistent bytecode product; stale update evidence must
        // not stand in for authenticating the qualified forwarding operation.
        let evidence = forged.update_evidence;
        forged.update_evidence = updates::build(
            &forged.modules,
            EvidenceInputs {
                sources: evidence.sources,
                initializers: evidence.initializers,
                selections: evidence.selections,
                classifications: evidence
                    .bodies
                    .into_iter()
                    .map(|body| (body.requirement.origin, body.classification))
                    .collect(),
            },
            &Default::default(),
        )
        .unwrap();

        let error = load_bytecode(&mut Runtime::default(), "forged", forged).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("differs from the required qualified forward call"),
            "{error}"
        );
    }
}
