//! Source-free common free-function contracts, shared with VM boundary fixtures.
use kagari_abi::representation::ValueType;
use kagari_bytecode::{
    module::BytecodeModule,
    program::{
        BytecodeProgram, ModuleRef,
        updates::{self, EvidenceInputs},
    },
};
use kagari_common::identity::{DefinitionKind, definition::DefinitionId};
use kagari_contract::declarations::{
    FnDecl, TypeDeclaration, TypeDefKind, callable::CallableImplementation, module::ModuleDecl,
    native::NativeStorageLayout,
};
use kagari_contract::{
    exports::ProgramExports,
    native_import::NativeImport,
    types::{
        ConcreteFunctionIdentity, PublicItem,
        named::{ImplementationContract, NamedContract, NamedDeclaration},
    },
    updates::{BodyClassification, SourceRecord, SourceToken, StaticInitializer, UpdateEvidence},
};
use kagari_types::declaration::FnSignatureCore;
use kagari_types::{
    callable::Signature, declaration::Param, scalar::BuiltinType, ty::Ty, visibility::Visibility,
};
use std::collections::HashMap;

/// Source-free monomorphic authoring input, never accepted by runtime verification.
/// Non-scalar signatures must be explicit. Generic authored source templates cannot
/// be recovered from executable instances and must use the compiler's producer.
#[allow(dead_code)] // Shared with consumers that only need native contracts.
pub struct ProgramFixture {
    pub root: ModuleRef,
    pub modules: Vec<BytecodeModule>,
    pub exports: ProgramExports,
}

impl From<BytecodeProgram> for ProgramFixture {
    fn from(program: BytecodeProgram) -> Self {
        Self {
            root: program.root,
            modules: program.modules,
            exports: program.exports,
        }
    }
}

#[allow(dead_code)]
impl ProgramFixture {
    pub fn build(mut self) -> BytecodeProgram {
        let update_evidence = evidence(&mut self.modules);
        BytecodeProgram {
            root: self.root,
            modules: self.modules,
            exports: self.exports,
            update_evidence,
        }
    }
}

/// Rebuild after explicit fixture edits, not as part of admission/verification.
#[allow(dead_code)]
pub fn certify(mut program: BytecodeProgram) -> BytecodeProgram {
    program.update_evidence = evidence(&mut program.modules);
    program
}

fn evidence(modules: &mut [BytecodeModule]) -> UpdateEvidence {
    let mut classifications = HashMap::new();
    for module in modules.iter_mut() {
        prepare(module, &mut classifications);
    }
    let mut sources = Vec::new();
    let mut initializers = Vec::new();
    for module in modules.iter() {
        for declaration in &module.named_declarations {
            assert!(
                !matches!(&declaration.contract, NamedContract::Function(function) if !function.signature.generic_params.is_empty())
                    && !matches!(&declaration.contract, NamedContract::Implementation(header) if !header.generic_params.is_empty() || !header.bounds.is_empty()),
                "fixture must supply genuine generic/implementation source evidence through its producer"
            );
            if !matches!(declaration.contract, NamedContract::Alias(_)) {
                sources.push(SourceRecord {
                    declaration: declaration.declaration.clone(),
                    generic: None,
                    tokens: vec![],
                    inputs: vec![],
                    calls: vec![],
                    bodies: vec![],
                });
            }
        }
        for slot in module
            .module_slots
            .iter()
            .filter(|slot| slot.contract.supplier == module.identity)
        {
            sources.push(SourceRecord {
                declaration: slot.contract.declaration.clone(),
                generic: None,
                // These fixtures author bytecode, not Kagari source. Retain the
                // authored recipe; build() independently extracts its canonical body.
                tokens: vec![SourceToken {
                    kind: 0,
                    text: format!(
                        "{:?}",
                        module.functions[slot.initializer.index()].instructions
                    ),
                }],
                inputs: vec![],
                calls: vec![],
                bodies: vec![],
            });
            initializers.push(StaticInitializer {
                declaration: slot.contract.declaration.clone(),
            });
        }
    }
    initializers.sort_unstable_by(|a, b| a.declaration.cmp(&b.declaration));
    updates::build(
        modules,
        EvidenceInputs {
            sources,
            initializers,
            selections: vec![],
            classifications,
        },
        &Default::default(),
    )
    .expect("fixture supplies canonical executable evidence")
}

fn prepare(
    module: &mut BytecodeModule,
    classifications: &mut HashMap<ConcreteFunctionIdentity, BodyClassification>,
) {
    let root = DefinitionId::root(module.identity.clone()).unwrap();
    for item in &module.public_items {
        let PublicItem::InterfaceTable(table) = item else {
            continue;
        };
        let Some(declaration) = table.key.authored() else {
            continue;
        };
        if !module
            .named_declarations
            .iter()
            .any(|record| &record.declaration == declaration)
        {
            module.named_declarations.push(NamedDeclaration {
                declaration: declaration.clone(),
                visibility: Visibility::Private,
                ambiguous_local_body: None,
                contract: NamedContract::Implementation(ImplementationContract {
                    generic_params: table.generic_params.clone(),
                    bounds: table.bounds.clone(),
                    receiver: table.for_type.clone(),
                    trait_type: Some(table.trait_type.clone()),
                }),
            });
        }
    }
    for item in &module.public_items {
        let (kind, name, contract) = match item {
            PublicItem::Function(function) => (
                DefinitionKind::Function,
                &function.signature.name,
                NamedContract::Function(function.clone()),
            ),
            PublicItem::Const(constant) => (
                DefinitionKind::Const,
                &constant.name,
                NamedContract::Constant(constant.clone()),
            ),
            _ => continue,
        };
        let declaration = root.child(kind, name, 0).unwrap();
        if !module
            .named_declarations
            .iter()
            .any(|record| record.declaration == declaration)
        {
            module.named_declarations.push(NamedDeclaration {
                declaration,
                visibility: Visibility::Public,
                ambiguous_local_body: None,
                contract,
            });
        }
    }
    for function in &mut module.functions {
        let initializer = module.module_slots.iter().find(|slot| {
            slot.contract.supplier == module.identity && slot.initializer == function.id
        });
        let identity = function
            .identity
            .get_or_insert_with(|| ConcreteFunctionIdentity {
                generated: None,
                declaration: initializer.map_or_else(
                    || {
                        root.child(DefinitionKind::Function, &function.name, 0)
                            .unwrap()
                    },
                    |slot| slot.contract.declaration.clone(),
                ),
                arguments: vec![],
            })
            .clone();
        module.function_table[function.id.index()].identity = Some(identity.clone());
        let semantic = &mut function.metadata.semantic;
        for (index, physical) in function.metadata.params.iter().enumerate() {
            semantic.params.entry(index).or_insert_with(|| {
                scalar(*physical).expect("fixture must declare non-scalar parameter types")
            });
        }
        if semantic.result.is_none() {
            semantic.result = Some(
                scalar(function.metadata.return_type)
                    .expect("fixture must declare its non-scalar result type"),
            );
        }
        if let Some(slot) = initializer {
            classifications.insert(
                identity,
                BodyClassification::StaticInitializer(slot.contract.declaration.clone()),
            );
            continue;
        }
        if !module
            .named_declarations
            .iter()
            .any(|record| record.declaration == identity.declaration)
        {
            assert!(
                identity.arguments.is_empty() && semantic.generic.is_none(),
                "generic fixtures must supply their authored declaration, not infer it from an instance"
            );
            module.named_declarations.push(NamedDeclaration {
                declaration: identity.declaration.clone(),
                visibility: Visibility::Private,
                ambiguous_local_body: None,
                contract: NamedContract::Function(FnDecl {
                    implementation: CallableImplementation::Script,
                    host_policy: None,
                    method_policy: Default::default(),
                    signature: FnSignatureCore {
                        name: identity.declaration.name().unwrap().to_owned(),
                        generic_params: vec![],
                        bounds: vec![],
                        params: (0..function.parameter_count as usize)
                            .map(|index| Param {
                                name: format!("arg{index}"),
                                mutable: false,
                                ty: semantic.params[&index].clone(),
                            })
                            .collect(),
                        return_type: semantic.result.clone().unwrap(),
                    },
                }),
            });
        }
        classifications.insert(
            identity.clone(),
            BodyClassification::Named(identity.declaration),
        );
    }
}

fn scalar(value: ValueType) -> Option<Ty> {
    Some(Ty::Builtin(match value {
        ValueType::Never => BuiltinType::Never,
        ValueType::Unit => BuiltinType::Unit,
        ValueType::Bool => BuiltinType::Bool,
        ValueType::I32 => BuiltinType::I32,
        ValueType::I64 => BuiltinType::I64,
        ValueType::U64 => BuiltinType::U64,
        ValueType::F32 => BuiltinType::F32,
        ValueType::F64 => BuiltinType::F64,
        ValueType::Str => BuiltinType::String,
        ValueType::Char => BuiltinType::Char,
        _ => return None,
    }))
}

/// Carry every free-function contract, including unused entries, without source analysis.
/// Host schemas and ordinary opaque payloads retain their nominal owners. Generic proofs, GC layouts and trait impls
/// remain at their dedicated fixtures.
pub fn free_function_program(module: &ModuleDecl) -> BytecodeProgram {
    assert!(module.types.iter().all(|ty| matches!(
        ty.kind,
        TypeDefKind::Host(_) | TypeDefKind::NativeStorage(NativeStorageLayout::Opaque)
    ) && ty.generic_params.is_empty()));
    assert!(module.traits.is_empty());
    assert!(module.implementations.is_empty());
    assert!(module.paths.is_empty());
    let native_declarations = module.native_declarations().unwrap();
    let native_imports = native_declarations
        .iter()
        .map(|declaration| {
            let function = &declaration.function;
            assert!(
                function.signature.generic_params.is_empty()
                    && function.signature.bounds.is_empty()
            );
            assert!(declaration.callable_requirements.is_empty());
            let CallableImplementation::Native(binding) = &function.implementation else {
                panic!("fixture requires an ordinary native entry")
            };
            NativeImport {
                receiver_access: function.method_policy.receiver_access,
                result_adapter: None,
                generic: None,
                instance: ConcreteFunctionIdentity {
                    generated: None,
                    declaration: declaration.declaration.clone(),
                    arguments: vec![],
                },
                binding: binding.clone(),
                signature: Signature {
                    params: function
                        .signature
                        .params
                        .iter()
                        .map(|parameter| parameter.ty.clone())
                        .collect(),
                    result: function.signature.return_type.clone(),
                },
                requirements: vec![],
                callables: vec![],
            }
        })
        .collect();
    let external_types = module
        .types
        .iter()
        .filter(|ty| matches!(ty.kind, TypeDefKind::Host(_)))
        .map(|ty| TypeDeclaration {
            declaration: module
                .definition(ty.kind.definition_kind(), &ty.name)
                .unwrap(),
            definition: ty.clone(),
        })
        .collect();
    let program = ProgramFixture {
        exports: Default::default(),
        root: ModuleRef::new(0),
        modules: vec![BytecodeModule {
            identity: module.identity.clone(),
            source_name: "native-contract-fixture".into(),
            external_types,
            public_items: native_declarations
                .iter()
                .filter(|declaration| !module.private_functions.contains(&declaration.declaration))
                .map(|declaration| PublicItem::Function(declaration.function.clone()))
                .chain(module.types.iter().cloned().map(PublicItem::Type))
                .collect(),
            named_declarations: native_declarations
                .iter()
                .map(|declaration| NamedDeclaration {
                    declaration: declaration.declaration.clone(),
                    visibility: if module.private_functions.contains(&declaration.declaration) {
                        Visibility::Private
                    } else {
                        Visibility::Public
                    },
                    ambiguous_local_body: None,
                    contract: NamedContract::Function(declaration.function.clone()),
                })
                .collect(),
            native_declarations,
            native_imports,
            ..Default::default()
        }],
    };
    program.build()
}
