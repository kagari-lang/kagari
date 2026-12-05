use super::{AbiDeclarations, validate_membership};
use crate::declarations::{
    FnDecl, NativeDeclaration, TraitDef, callable::CallableImplementation,
    verify::validate_native_declarations,
};
use crate::exec_types::{ModuleContract, PublicItem, TraitContract};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity, definition::DefinitionId,
        references::DefinitionReferenceError,
    },
};
use kagari_types::declaration::FnSignatureCore;
use kagari_types::{scalar::BuiltinType, ty::Ty};
use std::{collections::HashSet, slice};

fn entry(name: &str, implementation: CallableImplementation) -> FnDecl {
    FnDecl {
        implementation,
        host_policy: None,
        method_policy: Default::default(),
        signature: FnSignatureCore {
            name: name.into(),
            generic_params: vec![],
            bounds: vec![],
            params: vec![],
            return_type: Ty::Builtin(BuiltinType::Unit),
        },
    }
}

#[test]
fn only_declaration_records_grant_membership_to_exact_references() {
    let cancel = CancellationToken::default();
    let module = ModuleIdentity::new("test", ["caller"]).unwrap();
    let provider = ModuleIdentity::new("test", ["provider"]).unwrap();
    let root = DefinitionId::root(provider.clone()).unwrap();
    let declaration = root.child(DefinitionKind::Function, "native", 0).unwrap();
    let binding = root
        .child(DefinitionKind::Function, "rust_native", 0)
        .unwrap();
    let interface = root.child(DefinitionKind::Trait, "Protocol", 0).unwrap();
    let protocol = TraitDef {
        name: "Protocol".into(),
        generic_params: vec![],
        bounds: vec![],
        supertraits: vec![],
        methods: vec![entry("run", CallableImplementation::Required)],
        associated_consts: vec![],
        associated_types: vec![],
        conversion_adapter: None,
    };
    let dependencies = ModuleContract {
        trait_contracts: vec![TraitContract {
            declaration: interface.clone(),
            abi: protocol.clone(),
        }],
        native_declarations: vec![NativeDeclaration {
            declaration: declaration.clone(),
            function: entry("native", CallableImplementation::Native(binding.clone())),
            path_operation: None,
            concrete_result: None,
            callable_requirements: vec![],
        }],
        ..Default::default()
    };
    assert_eq!(
        validate_native_declarations(&dependencies.native_declarations, &provider, &cancel),
        Ok(())
    );
    let call = entry("call", CallableImplementation::Native(binding.clone()));
    let caller = ModuleContract {
        public_items: vec![PublicItem::Function(call.clone())],
        native_declarations: vec![NativeDeclaration {
            declaration: DefinitionId::root(module.clone())
                .unwrap()
                .child(DefinitionKind::Function, "call", 0)
                .unwrap(),
            function: call,
            path_operation: None,
            concrete_result: None,
            callable_requirements: vec![],
        }],
        trait_references: vec![TraitContract {
            declaration: interface.clone(),
            abi: protocol,
        }],
        ..Default::default()
    };
    let declared = AbiDeclarations::from(&caller)
        .collect(&module, &cancel)
        .unwrap();
    let imported = AbiDeclarations::from(&dependencies)
        .collect(&provider, &cancel)
        .unwrap();
    let method = interface.child(DefinitionKind::Method, "run", 0).unwrap();
    assert!(imported.contains(&declaration));
    assert!(imported.contains(&binding));
    assert_eq!(
        validate_membership(&dependencies, &imported, &HashSet::new(), &cancel),
        Ok(())
    );
    assert!(imported.contains(&method));
    assert!(!declared.contains(&binding));
    assert!(!declared.contains(&method));
    assert_eq!(
        validate_membership(&caller, &declared, &HashSet::new(), &cancel),
        Err(DefinitionReferenceError::InvalidContract)
    );
    assert_eq!(
        validate_membership(&caller, &declared, &imported, &cancel),
        Ok(())
    );

    let reference = PublicItem::Function(dependencies.native_declarations[0].function.clone());
    let use_only = AbiDeclarations {
        public_items: slice::from_ref(&reference),
        native_declarations: &[],
        ..AbiDeclarations::from(&dependencies)
    }
    .collect(&provider, &cancel)
    .unwrap();
    assert!(use_only.contains(&declaration));
    assert_eq!(
        validate_membership(&reference, &use_only, &HashSet::new(), &cancel),
        Err(DefinitionReferenceError::InvalidContract)
    );

    let wrong_kind = interface.child(DefinitionKind::Function, "run", 0).unwrap();
    let wrong_parent = root.child(DefinitionKind::Method, "run", 0).unwrap();
    for missing in [wrong_kind, wrong_parent] {
        let reference = entry("call", CallableImplementation::Native(missing));
        assert_eq!(
            validate_membership(&reference, &declared, &imported, &cancel),
            Err(DefinitionReferenceError::InvalidContract)
        );
    }
    cancel.cancel();
    assert_eq!(
        AbiDeclarations::from(&caller).collect(&module, &cancel),
        Err(DefinitionReferenceError::Cancelled)
    );
    assert_eq!(
        validate_membership(&caller, &declared, &imported, &cancel),
        Err(DefinitionReferenceError::Cancelled)
    );
}
