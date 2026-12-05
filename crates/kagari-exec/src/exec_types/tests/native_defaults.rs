//! Genuine Native defaults retain ordinary executable contracts without source analysis.
use crate::declarations::{
    FnDecl, NativeDeclaration, TraitDef,
    callable::{CallableImplementation, MethodPolicy},
};
use crate::exec_types::{InterfaceTable, PublicItem, proofs::ProofCatalog, verify};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_types::declaration::FnSignatureCore;
use kagari_types::{
    declaration::Param,
    language::operation::NativeCallableRequirement,
    scalar::BuiltinType,
    ty::{GenericBound, GenericParam, NominalTy, Ty, substitution::TypeTransformError},
};
use std::collections::BTreeMap;

fn module() -> ModuleIdentity {
    ModuleIdentity::new("game", ["defaults"]).unwrap()
}

fn identity(kind: DefinitionKind, name: &str) -> DefinitionId {
    let root = DefinitionId::root(module()).unwrap();
    root.child(kind, name, 0).unwrap()
}

fn scalar() -> Ty {
    Ty::Builtin(BuiltinType::I32)
}

fn interface(owner: &DefinitionId, arguments: Vec<Ty>) -> NominalTy {
    NominalTy {
        declaration: owner.clone(),
        arguments,
        associated_types: BTreeMap::new(),
    }
}

fn function(name: &str, implementation: CallableImplementation, parameter: Ty) -> FnDecl {
    FnDecl {
        host_policy: None,
        implementation,
        method_policy: MethodPolicy::default(),
        signature: FnSignatureCore {
            name: name.into(),
            generic_params: vec![],
            bounds: vec![],
            params: vec![Param {
                name: "value".into(),
                ty: parameter,
                mutable: false,
            }],
            return_type: scalar(),
        },
    }
}

struct Fixture {
    owner: DefinitionId,
    contract: TraitDef,
    template: NativeDeclaration,
    table: InterfaceTable,
}

impl Fixture {
    fn new() -> Self {
        let owner = identity(DefinitionKind::Trait, "Echo");
        let declaration = identity(DefinitionKind::Function, "default_echo");
        let parameter = GenericParam {
            owner: (&declaration).into(),
            position: 0,
        };
        let mut body = function(
            "default_echo",
            CallableImplementation::Native(identity(DefinitionKind::Function, "handler")),
            parameter.as_type(),
        );
        body.signature.generic_params.push(parameter.clone());
        body.signature.bounds.push(GenericBound {
            ty: parameter.as_type(),
            constraints: vec![interface(&owner, vec![])],
        });
        let binding = identity(DefinitionKind::Function, "handler");
        let method = function(
            "echo",
            CallableImplementation::Native(binding),
            Ty::SelfType(owner.clone()),
        );
        let mut derived = method.clone();
        derived.signature.params[0].ty = scalar();
        let implementation = identity(DefinitionKind::Impl, "");
        owner.child(DefinitionKind::Method, "echo", 0).unwrap();
        implementation
            .child(DefinitionKind::Method, "echo", 0)
            .unwrap();
        Self {
            owner: owner.clone(),
            contract: TraitDef {
                conversion_adapter: None,
                name: "Echo".into(),
                generic_params: vec![],
                bounds: vec![],
                supertraits: vec![],
                associated_types: vec![],
                associated_consts: vec![],
                methods: vec![method],
            },
            template: NativeDeclaration {
                path_operation: None,
                concrete_result: None,
                declaration,
                function: body,
                callable_requirements: vec![],
            },
            table: InterfaceTable {
                method_origins: vec![crate::exec_types::named::FunctionOrigin {
                    placement: implementation
                        .child(DefinitionKind::Method, "echo", 0)
                        .ok()
                        .unwrap(),
                    authored: owner.child(DefinitionKind::Method, "echo", 0).ok().unwrap(),
                }],
                key: implementation.into(),
                name: "script_default".into(),
                generic_params: vec![],
                bounds: vec![],
                trait_type: Ty::Trait(interface(&owner, vec![])),
                for_type: scalar(),
                methods: vec![derived],
                associated_consts: vec![],
                associated_type_families: vec![],
            },
        }
    }

    fn catalog(&self) -> Result<ProofCatalog<'_>, TypeTransformError> {
        ProofCatalog::new(
            vec![(&self.table).into()],
            [],
            [(self.owner.clone(), &self.contract)],
            [&self.template],
            &CancellationToken::default(),
        )
    }

    fn requirement(&self) -> NativeCallableRequirement {
        let member = self.owner.child(DefinitionKind::Method, "echo", 0).unwrap();
        NativeCallableRequirement {
            receiver: self.table.for_type.clone(),
            interface: match &self.table.trait_type {
                Ty::Trait(ty) => ty.clone(),
                _ => unreachable!(),
            },
            member,
            arguments: vec![],
        }
    }
}

#[test]
fn native_defaults_preserve_inherited_binding_and_signature() {
    let fixture = Fixture::new();
    let cancel = CancellationToken::default();
    verify::validate(
        &[
            PublicItem::Trait(fixture.contract.clone()),
            PublicItem::InterfaceTable(Box::new(fixture.table.clone())),
        ],
        &module(),
        &cancel,
    )
    .unwrap();
    let catalog = fixture.catalog().unwrap();
    assert!(verify::interface_methods_match(
        &fixture.table,
        &fixture.contract,
        &|ty| catalog.normalize(ty, &cancel),
        &cancel
    ));
    let selected = catalog
        .select_callable(&fixture.requirement(), &cancel)
        .unwrap()
        .unwrap();
    let method = fixture
        .table
        .key
        .authored()
        .unwrap()
        .child(DefinitionKind::Method, "echo", 0)
        .ok()
        .unwrap();
    assert_eq!(selected.instance.declaration, method);
    assert!(selected.instance.arguments.is_empty());
    assert_eq!(
        selected.implementation,
        fixture.contract.methods[0].implementation
    );
    assert_eq!(selected.signature.params, [scalar()]);
    assert_eq!(selected.signature.result, scalar());
    for mutation in 0..3 {
        let mut table = fixture.table.clone();
        match mutation {
            0 => {
                table.methods[0].implementation =
                    CallableImplementation::Native(fixture.template.declaration.clone());
            }
            1 => table.methods[0].signature.params[0].ty = Ty::Builtin(BuiltinType::Bool),
            _ => table.methods[0].signature.return_type = Ty::Builtin(BuiltinType::Bool),
        }
        assert!(!verify::interface_methods_match(
            &table,
            &fixture.contract,
            &|ty| catalog.normalize(ty, &cancel),
            &cancel
        ));
    }
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert_eq!(
        catalog.select_callable(&fixture.requirement(), &cancelled),
        Err(TypeTransformError::Cancelled)
    );
}

#[test]
fn required_methods_do_not_become_native_defaults() {
    let mut fixture = Fixture::new();
    fixture.contract.methods[0].implementation = CallableImplementation::Required;
    fixture.table.methods.clear();
    assert!(!verify::interface_methods_match(
        &fixture.table,
        &fixture.contract,
        &|ty| Ok(ty.clone()),
        &Default::default()
    ));
}

#[test]
fn inherited_script_defaults_require_the_canonical_ordinary_materialization() {
    let mut fixture = Fixture::new();
    fixture.contract.methods[0].implementation = CallableImplementation::Script;
    fixture.table.methods[0].implementation = CallableImplementation::Script;
    let valid = |table: &InterfaceTable| {
        verify::interface_methods_match(
            table,
            &fixture.contract,
            &|ty| Ok(ty.clone()),
            &Default::default(),
        )
    };
    assert!(valid(&fixture.table));
    let identity = crate::exec_types::ConcreteFunctionIdentity {
        generated: None,
        declaration: fixture.table.method_origins[0].placement.clone(),
        arguments: vec![],
    };
    let mut source = crate::updates::SourceRecord {
        declaration: fixture.table.method_origins[0].authored.clone(),
        generic: None,
        tokens: vec![],
        inputs: vec![],
        calls: vec![],
        bodies: vec![identity.clone()],
    };
    assert_eq!(
        crate::exec_types::materialization::script_bodies(
            [&fixture.table],
            [&identity],
            &[source.clone()],
            &Default::default()
        ),
        Ok(())
    );
    source.declaration = identity.declaration.clone();
    assert_eq!(
        crate::exec_types::materialization::script_bodies(
            [&fixture.table],
            [&identity],
            &[source],
            &Default::default()
        ),
        Err(TypeTransformError::InvalidContract)
    );
    let mut forged = fixture.table.clone();
    // An explicit implementation has no inherited origin.
    forged.method_origins.clear();
    assert!(valid(&forged));
    forged.method_origins = fixture.table.method_origins.clone();
    forged.method_origins[0].authored = fixture
        .owner
        .child(DefinitionKind::Method, "replacement", 0)
        .unwrap();
    assert!(!valid(&forged));
}
