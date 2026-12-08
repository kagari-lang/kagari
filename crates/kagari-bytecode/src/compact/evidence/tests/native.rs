use super::{add_body, emit, module, program};
use crate::{
    compact::{
        evidence::project_evidence,
        program::{CompactModule, CompactProgram, SlotType},
        verify::{VerifiedCompactProgram, VerifyError},
        wire,
        word::{Opcode, Operands, ResultSlot},
    },
    program::ModuleRef,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_exec::{
    declarations::{FnDecl, NativeDeclaration, TraitDef, callable::CallableImplementation},
    effects::EffectSet,
    exec_types::{
        ConcreteFunctionIdentity, InterfaceTable, PublicItem,
        named::{ImplementationContract, NamedContract, NamedDeclaration},
    },
    native_import::{
        NativeImport,
        callables::{NativeCallableApplication, NativeCallableOrigin},
    },
    updates::{CallRequirement, NativeWitness, SourceRecord},
};
use kagari_types::{
    callable::Signature,
    declaration::{FnSignatureCore, Param},
    language::operation::NativeCallableRequirement,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
    visibility::Visibility,
};

fn fixture() -> CompactProgram {
    let mut program = program();
    let apply_owner = DefinitionId::root(program.modules[0].identity.clone()).unwrap();
    let apply_id = apply_owner
        .child(DefinitionKind::Function, "apply", 0)
        .unwrap();
    let mut provider = module("provider");
    let root = DefinitionId::root(provider.identity.clone()).unwrap();
    let interface_id = root.child(DefinitionKind::Trait, "Transform", 0).unwrap();
    let implementation_id = root.child(DefinitionKind::Impl, "", 0).unwrap();
    let method_id = implementation_id
        .child(DefinitionKind::Method, "step", 0)
        .unwrap();
    let i32_ty = Ty::builtin(BuiltinType::I32);
    let param = |ty| Param {
        name: "self".into(),
        ty,
        mutable: false,
    };
    let interface = NominalTy {
        declaration: interface_id.clone(),
        arguments: vec![],
        associated_types: Default::default(),
    };
    let trait_ty = Ty::interface(interface.clone());
    let mut method = function_decl(&method_id, vec![param(Ty::self_type(interface_id.clone()))]);
    method.implementation = CallableImplementation::Required;
    provider
        .contract
        .public_items
        .push(PublicItem::Trait(TraitDef {
            name: "Transform".into(),
            conversion_adapter: None,
            generic_params: vec![],
            bounds: vec![],
            supertraits: vec![],
            associated_types: vec![],
            associated_consts: vec![],
            methods: vec![method],
        }));
    provider.contract.named_declarations.push(named(
        implementation_id.clone(),
        NamedContract::Implementation(ImplementationContract {
            generic_params: vec![],
            bounds: vec![],
            receiver: i32_ty.clone(),
            trait_type: Some(trait_ty.clone()),
        }),
    ));
    provider
        .contract
        .public_items
        .push(PublicItem::InterfaceTable(Box::new(InterfaceTable {
            key: implementation_id.into(),
            name: "Transform".into(),
            generic_params: vec![],
            bounds: vec![],
            trait_type: trait_ty,
            for_type: i32_ty.clone(),
            associated_type_families: vec![],
            associated_consts: vec![],
            method_origins: vec![],
            methods: vec![function_decl(&method_id, vec![param(i32_ty.clone())])],
        })));
    let target = declare_native(&mut provider, method_id, vec![param(i32_ty)], vec![]);
    let requirement = NativeCallableRequirement {
        member: interface_id
            .child(DefinitionKind::Method, "step", 0)
            .unwrap(),
        receiver: target.signature.params[0].clone(),
        interface,
        arguments: vec![],
    };
    let mut apply = declare_native(
        &mut program.modules[0],
        apply_id,
        vec![],
        vec![requirement.clone()],
    );
    apply.callables.push(NativeCallableApplication {
        origin: NativeCallableOrigin::Implementation,
        requirement,
        instance: target.instance.clone(),
        implementation: CallableImplementation::Native(target.binding.clone()),
        signature: target.signature.clone(),
        effects: EffectSet::native_call(),
    });
    program.modules[0].native_imports.push(apply);
    provider.native_imports.push(target);
    program.modules[0].dependencies.push(ModuleRef::new(1));
    program.modules.push(provider);
    for declaration in program
        .modules
        .iter()
        .flat_map(|m| &m.contract.named_declarations)
    {
        program.update_evidence.sources.push(SourceRecord {
            declaration: declaration.declaration.clone(),
            tokens: vec![],
            inputs: vec![],
            calls: vec![],
            bodies: vec![],
        });
    }
    add_body(&mut program, 0, "run", BuiltinType::I32);
    let body = &mut program.functions[0];
    body.scalars
        .push(SlotType::Value(Ty::builtin(BuiltinType::I32)));
    emit(
        body,
        Opcode::CallNative,
        Operands::CallNative {
            ref_base: 0,
            scalar_base: 0,
            result: ResultSlot::Scalar(0),
            import: 0,
        },
    );
    emit(body, Opcode::ReturnScalar, Operands::A { a: 0 });
    program
}

fn named(declaration: DefinitionId, contract: NamedContract) -> NamedDeclaration {
    NamedDeclaration {
        declaration,
        contract,
        visibility: Visibility::Private,
        ambiguous_local_body: None,
    }
}

fn function_decl(id: &DefinitionId, params: Vec<Param>) -> FnDecl {
    FnDecl {
        signature: FnSignatureCore {
            name: id.name().unwrap().into(),
            generic_params: vec![],
            bounds: vec![],
            params,
            return_type: Ty::builtin(BuiltinType::I32),
        },
        implementation: CallableImplementation::Native(id.clone()),
        host_policy: None,
        method_policy: Default::default(),
    }
}

fn declare_native(
    owner: &mut CompactModule,
    declaration: DefinitionId,
    params: Vec<Param>,
    callable_requirements: Vec<NativeCallableRequirement>,
) -> NativeImport {
    let function = function_decl(&declaration, params);
    let signature = Signature {
        params: function
            .signature
            .params
            .iter()
            .map(|p| p.ty.clone())
            .collect(),
        result: function.signature.return_type.clone(),
    };
    owner.contract.named_declarations.push(named(
        declaration.clone(),
        NamedContract::Function(function.clone()),
    ));
    owner.contract.native_declarations.push(NativeDeclaration {
        declaration: declaration.clone(),
        function,
        callable_requirements,
        concrete_result: None,
    });
    NativeImport {
        instance: ConcreteFunctionIdentity {
            declaration: declaration.clone(),
            arguments: vec![],
            generated: None,
        },
        binding: declaration,
        signature,
        receiver_access: None,
        result_adapter: None,
        requirements: vec![],
        callables: vec![],
    }
}

fn verify(
    program: CompactProgram,
    cancel: &CancellationToken,
) -> Result<VerifiedCompactProgram, VerifyError> {
    let bytes = wire::encode(&program, cancel).unwrap();
    VerifiedCompactProgram::new(wire::decode(&bytes, cancel).unwrap(), cancel)
}

#[test]
fn native_callback_requires_an_exact_owner_local_import() {
    let cancel = CancellationToken::default();
    let mut product = fixture();
    project_evidence(&mut product, &cancel).unwrap();
    verify(product.clone(), &cancel).unwrap();
    let selected = product.modules[1].native_imports.pop().unwrap();
    // A valid import of that same application in the caller is not the provider's target.
    product.modules[0].native_imports.push(selected);
    assert_eq!(
        verify(product, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("native callback executable target")
    );
}

#[test]
fn native_callback_selection_is_rederived_even_with_matching_retained_evidence() {
    let cancel = CancellationToken::default();
    for change in [
        |import: &mut NativeImport| import.callables.clear(),
        |import: &mut NativeImport| import.callables[0].instance = import.instance.clone(),
    ] {
        let mut product = fixture();
        change(&mut product.modules[0].native_imports[0]);
        // Reproject so evidence carries the same omission or forgery as the table.
        project_evidence(&mut product, &cancel).unwrap();
        assert_eq!(
            verify(product, &cancel).unwrap_err(),
            VerifyError::InvalidProduct("native import differs from declaration")
        );
    }
}

#[test]
fn native_callback_is_part_of_the_exact_retained_call_edge() {
    let cancel = CancellationToken::default();
    let mut product = fixture();
    project_evidence(&mut product, &cancel).unwrap();
    let expect = CallRequirement::Native(Box::new(NativeWitness::new(
        &product.modules[0].identity,
        product.modules[0].native_imports[0].clone(),
    )));
    let calls = &mut product.update_evidence.bodies[0].requirement.calls;
    assert_eq!(calls.as_slice(), &[expect]);
    let CallRequirement::Native(witness) = &mut calls[0] else {
        unreachable!()
    };
    witness.import.callables.clear();
    assert_eq!(
        verify(product, &cancel).unwrap_err(),
        VerifyError::InvalidProduct("preserved native import differs from its owner's import")
    );
}
