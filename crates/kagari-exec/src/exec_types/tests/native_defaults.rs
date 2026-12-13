//! Trait defaults require Script bodies even if an implementation closes Self.
use crate::declarations::{
    FnDecl, NativeDeclaration, TraitDef,
    callable::{CallableImplementation, MethodPolicy},
};
use crate::exec_types::{
    ConcreteFunctionIdentity, InterfaceTable, PublicItem, materialization, named::FunctionOrigin,
    proofs::ProofCatalog, verify,
};
use crate::updates::SourceRecord;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_types::{
    declaration::{FnSignatureCore, Param},
    scalar::BuiltinType,
    ty::{NominalTy, Ty, substitution::TypeTransformError},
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
    Ty::builtin(BuiltinType::I32)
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
    table: InterfaceTable,
}

impl Fixture {
    fn new() -> Self {
        let owner = identity(DefinitionKind::Trait, "Echo");
        let binding = identity(DefinitionKind::Function, "handler");
        let method = function(
            "echo",
            CallableImplementation::Native(binding),
            Ty::self_type(owner.clone()),
        );
        let mut derived = method.clone();
        derived.signature.params[0].ty = scalar();
        let implementation = identity(DefinitionKind::Impl, "");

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
            table: InterfaceTable {
                method_origins: vec![FunctionOrigin {
                    placement: implementation
                        .child(DefinitionKind::Method, "echo", 0)
                        .unwrap(),
                    authored: owner.child(DefinitionKind::Method, "echo", 0).unwrap(),
                }],
                key: implementation.into(),
                name: "script_default".into(),
                generic_params: vec![],
                bounds: vec![],
                trait_type: Ty::interface(interface(&owner, vec![])),
                for_type: scalar(),
                methods: vec![derived],
                associated_consts: vec![],
                associated_type_families: vec![],
            },
        }
    }

    fn catalog<'a>(
        &'a self,
        provider: &'a NativeDeclaration,
    ) -> Result<ProofCatalog<'a>, TypeTransformError> {
        ProofCatalog::new(
            vec![(&self.table).into()],
            [],
            [(self.owner.clone(), &self.contract)],
            [provider],
            &CancellationToken::default(),
        )
    }
}

#[test]
fn closed_placement_cannot_authorize_an_open_native_default() {
    let mut fixture = Fixture::new();
    let cancel = CancellationToken::default();
    // No receiver type mentions Self, but the default still has an implicit binder.
    fixture.contract.methods[0].signature.params[0].ty = scalar();
    let validate_trait = |contract: &TraitDef| {
        verify::validate(&[PublicItem::Trait(contract.clone())], &module(), &cancel)
    };
    assert!(validate_trait(&fixture.contract).is_err());
    fixture.contract.methods[0].implementation = CallableImplementation::Script;
    validate_trait(&fixture.contract).unwrap();

    // A valid closed override cannot also be an inherited Script placement.
    let origin = fixture.table.method_origins[0].clone();
    let mut provider = NativeDeclaration {
        declaration: origin.placement,
        function: fixture.table.methods[0].clone(),
        concrete_result: None,
        callable_requirements: vec![],
    };
    assert!(matches!(
        fixture.catalog(&provider),
        Err(TypeTransformError::InvalidContract)
    ));
    fixture.table.method_origins.clear();
    fixture.catalog(&provider).unwrap();

    // Changing only the registration key cannot turn a trait member into a provider.
    provider.function.implementation = CallableImplementation::Native(origin.authored);
    fixture.table.methods[0] = provider.function.clone();
    assert!(matches!(
        fixture.catalog(&provider),
        Err(TypeTransformError::InvalidContract)
    ));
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
    let identity = ConcreteFunctionIdentity {
        generated: None,
        declaration: fixture.table.method_origins[0].placement.clone(),
        arguments: vec![],
    };
    let mut source = SourceRecord {
        declaration: fixture.table.method_origins[0].authored.clone(),
        tokens: vec![],
        inputs: vec![],
        calls: vec![],
        bodies: vec![identity.clone()],
    };
    assert_eq!(
        materialization::script_bodies(
            [&fixture.table],
            [&identity],
            &[source.clone()],
            &Default::default()
        ),
        Ok(())
    );
    source.declaration = identity.declaration.clone();
    assert_eq!(
        materialization::script_bodies(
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
