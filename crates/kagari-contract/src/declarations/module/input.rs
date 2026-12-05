//! Canonical compilation-input encoding of authoritative native declarations.

use crate::{
    declarations::{
        module::{ImplDecl, ModuleDecl},
        script::ScriptExpr,
        wire::{
            declarations::{TraitDefRecord, TypeDefRecord},
            leaf::NominalTyRecord,
            native::NativeCallableRequirementRecord,
            path::{NativePathOperationRecord, PathDeclarationRecord},
            signature::{FnDeclRecord, GenericBoundRecord, GenericParamRecord},
        },
    },
    type_wire::{WireType, identity::wire_error},
};
use bincode::{DefaultOptions, Options};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        ModuleIdentity,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
        wire::{DefinitionEncoding, PortableDefinitionRef, PortableDefinitionTable},
    },
};
use kagari_types::names::NameNamespace;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Serialize)]
struct ModuleInput<'a> {
    prelude: bool,
    identity: &'a ModuleIdentity,
    package_alias: &'a Option<String>,
    dependencies: &'a BTreeSet<ModuleIdentity>,
    types: Vec<TypeDefRecord>,
    paths: Vec<PathDeclarationRecord>,
    path_operations: BTreeMap<PortableDefinitionRef, NativePathOperationRecord>,
    variant_exports: &'a BTreeSet<String>,
    exports: BTreeMap<(u8, &'a str), PortableDefinitionRef>,
    traits: Vec<TraitDefRecord>,
    implementations: Vec<ImplementationInput>,
    functions: Vec<FnDeclRecord>,
    script_bodies: BTreeMap<PortableDefinitionRef, ScriptExprRecord>,
    private_functions: BTreeSet<PortableDefinitionRef>,
    module_documentation: &'a str,
    documentation: BTreeMap<PortableDefinitionRef, &'a str>,
    callable_requirements: BTreeMap<PortableDefinitionRef, Vec<NativeCallableRequirementRecord>>,
    concrete_results: BTreeMap<PortableDefinitionRef, WireType>,
}

#[derive(Serialize)]
struct ImplementationInput {
    generic_params: Vec<GenericParamRecord>,
    bounds: Vec<GenericBoundRecord>,
    trait_type: Option<NominalTyRecord>,
    for_type: WireType,
    methods: Vec<FnDeclRecord>,
}

impl ModuleDecl {
    /// Encodes all native compilation inputs with canonical file-local identities.
    ///
    /// Includes aliases, visibility, defaults, implementation selectors, callable
    /// requirements, concrete results and documentation, not just the rendered
    /// source view. Unrelated definitions and process-local allocation order do not
    /// affect these bytes. Map/set keys are sorted again after identity conversion.
    /// This is fingerprint input, not an executable or a new importable wire format;
    /// registration and ordinary declaration verification remain required.
    ///
    /// Returns cancellation, invalid identity/type shape or serialization errors.
    pub fn compiler_input_bytes(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, DefinitionReferenceError> {
        let mut references = BTreeSet::new();
        self.visit_definition_ids(
            &mut |id| {
                references.insert(id.clone());
                Ok(())
            },
            cancel,
        )?;
        let encoding = PortableDefinitionTable::encode(&references).map_err(wire_error)?;
        let input = ModuleInput::encode(self, &encoding, cancel)?;
        check_cancel(cancel)?;
        let bytes = DefaultOptions::new()
            .with_fixint_encoding()
            .serialize(&(encoding.table, input))
            .map_err(|_| DefinitionReferenceError::InvalidContract)?;
        check_cancel(cancel)?;
        Ok(bytes)
    }
}

impl<'a> ModuleInput<'a> {
    fn encode(
        value: &'a ModuleDecl,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        // Exhaustive destructuring requires new owned fields to choose their input policy.
        let ModuleDecl {
            prelude,
            identity,
            package_alias,
            dependencies,
            types,
            paths,
            path_operations,
            variant_exports,
            exports,
            traits,
            implementations,
            functions,
            script_bodies,
            private_functions,
            module_documentation,
            documentation,
            callable_requirements,
            concrete_results,
        } = value;
        check_cancel(cancel)?;
        Ok(Self {
            prelude: *prelude,
            identity,
            package_alias,
            dependencies,
            types: types
                .iter()
                .map(|value| TypeDefRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            path_operations: path_operations
                .iter()
                .map(|(id, op)| {
                    Ok((
                        encoding.reference(id).map_err(wire_error)?,
                        NativePathOperationRecord::encode(op, encoding, cancel)?,
                    ))
                })
                .collect::<Result<_, DefinitionReferenceError>>()?,
            paths: paths
                .iter()
                .map(|path| PathDeclarationRecord::encode(path, encoding, cancel))
                .collect::<Result<_, _>>()?,
            variant_exports,
            exports: exports
                .iter()
                .map(|(name, id)| {
                    check_cancel(cancel)?;
                    let namespace = match name.namespace {
                        NameNamespace::Type => 0,
                        NameNamespace::Value => 1,
                    };
                    Ok((
                        (namespace, name.name.as_str()),
                        encoding.reference(id).map_err(wire_error)?,
                    ))
                })
                .collect::<Result<_, DefinitionReferenceError>>()?,
            traits: traits
                .iter()
                .map(|value| TraitDefRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            implementations: implementations
                .iter()
                .map(|value| ImplementationInput::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            functions: functions
                .iter()
                .map(|value| FnDeclRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            script_bodies: script_bodies
                .iter()
                .map(|(id, body)| {
                    Ok((
                        encoding.reference(id).map_err(wire_error)?,
                        ScriptExprRecord::encode(body, encoding, cancel)?,
                    ))
                })
                .collect::<Result<_, DefinitionReferenceError>>()?,
            private_functions: private_functions
                .iter()
                .map(|id| {
                    check_cancel(cancel)?;
                    encoding.reference(id).map_err(wire_error)
                })
                .collect::<Result<_, DefinitionReferenceError>>()?,
            module_documentation,
            documentation: documentation
                .iter()
                .map(|(id, text)| {
                    check_cancel(cancel)?;
                    Ok((encoding.reference(id).map_err(wire_error)?, text.as_str()))
                })
                .collect::<Result<_, DefinitionReferenceError>>()?,
            callable_requirements: callable_requirements
                .iter()
                .map(|(id, requirements)| {
                    check_cancel(cancel)?;
                    Ok((
                        encoding.reference(id).map_err(wire_error)?,
                        requirements
                            .iter()
                            .map(|value| {
                                NativeCallableRequirementRecord::encode(value, encoding, cancel)
                            })
                            .collect::<Result<_, _>>()?,
                    ))
                })
                .collect::<Result<_, DefinitionReferenceError>>()?,
            concrete_results: concrete_results
                .iter()
                .map(|(id, ty)| {
                    check_cancel(cancel)?;
                    Ok((
                        encoding.reference(id).map_err(wire_error)?,
                        WireType::encode(ty, encoding, cancel)?,
                    ))
                })
                .collect::<Result<_, DefinitionReferenceError>>()?,
        })
    }
}

impl ImplementationInput {
    fn encode(
        value: &ImplDecl,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        let ImplDecl {
            generic_params,
            bounds,
            trait_type,
            for_type,
            methods,
        } = value;
        check_cancel(cancel)?;
        Ok(Self {
            generic_params: generic_params
                .iter()
                .map(|value| GenericParamRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            bounds: bounds
                .iter()
                .map(|value| GenericBoundRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
            trait_type: trait_type
                .as_ref()
                .map(|value| NominalTyRecord::encode(value, encoding, cancel))
                .transpose()?,
            for_type: WireType::encode(for_type, encoding, cancel)?,
            methods: methods
                .iter()
                .map(|value| FnDeclRecord::encode(value, encoding, cancel))
                .collect::<Result<_, _>>()?,
        })
    }
}

#[derive(Serialize)]
enum ScriptExprRecord {
    Name(String),
    Definition(PortableDefinitionRef),
    TraitMethod {
        receiver: WireType,
        interface: NominalTyRecord,
        member: PortableDefinitionRef,
    },
    Call {
        callee: Box<ScriptExprRecord>,
        type_arguments: Vec<WireType>,
        arguments: Vec<ScriptExprRecord>,
    },
}

impl ScriptExprRecord {
    fn encode(
        value: &ScriptExpr,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        check_cancel(cancel)?;
        Ok(match value {
            ScriptExpr::Name(name) => Self::Name(name.clone()),
            ScriptExpr::Definition(id) => {
                Self::Definition(encoding.reference(id).map_err(wire_error)?)
            }
            ScriptExpr::TraitMethod {
                receiver,
                interface,
                member,
            } => Self::TraitMethod {
                receiver: WireType::encode(receiver, encoding, cancel)?,
                interface: NominalTyRecord::encode(interface, encoding, cancel)?,
                member: encoding.reference(member).map_err(wire_error)?,
            },
            ScriptExpr::Call {
                callee,
                type_arguments,
                arguments,
            } => Self::Call {
                callee: Box::new(Self::encode(callee, encoding, cancel)?),
                type_arguments: type_arguments
                    .iter()
                    .map(|ty| WireType::encode(ty, encoding, cancel))
                    .collect::<Result<_, _>>()?,
                arguments: arguments
                    .iter()
                    .map(|expr| Self::encode(expr, encoding, cancel))
                    .collect::<Result<_, _>>()?,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::declarations::{
        FnDecl, callable::CallableImplementation, module::ModuleDecl, names::ExportName,
        script::ScriptExpr,
    };
    use kagari_common::{
        cancellation::CancellationToken,
        identity::{
            DefinitionKind, ModuleIdentity, definition::DefinitionId,
            references::DefinitionReferenceError,
        },
    };
    use kagari_types::{
        declaration::FnSignatureCore,
        names::NameNamespace,
        scalar::BuiltinType,
        ty::{NominalTy, Ty},
    };

    fn input(reverse: bool) -> ModuleDecl {
        let identity = ModuleIdentity::single_file("provider");
        let root = DefinitionId::root(identity.clone()).unwrap();
        let names = if reverse { ["b", "a"] } else { ["a", "b"] };
        let mut module = ModuleDecl::new(identity);
        for name in names {
            let id = root.child(DefinitionKind::Function, name, 0).unwrap();
            module
                .documentation
                .insert(id.clone(), format!("documentation for {name}"));
            module
                .concrete_results
                .insert(id.clone(), Ty::Builtin(BuiltinType::I32));
            module
                .exports
                .insert(ExportName::new(NameNamespace::Value, name), id.clone());
            module.private_functions.insert(id.clone());
            module.functions.push(FnDecl {
                host_policy: None,
                method_policy: Default::default(),
                implementation: CallableImplementation::Native(id),
                signature: FnSignatureCore {
                    name: name.into(),
                    generic_params: vec![],
                    bounds: vec![],
                    params: vec![],
                    return_type: Ty::Builtin(BuiltinType::I32),
                },
            });
        }
        let script = root.child(DefinitionKind::Function, "script", 0).unwrap();
        let target = root.child(DefinitionKind::Function, "b", 0).unwrap();
        let mut function = module.functions[0].clone();
        function.signature.name = "script".into();
        function.implementation = CallableImplementation::Script;
        module.functions.push(function);
        let interface = root.child(DefinitionKind::Trait, "Transform", 0).unwrap();
        let member = interface.child(DefinitionKind::Method, "apply", 0).unwrap();
        module.script_bodies.insert(
            script,
            ScriptExpr::Call {
                callee: Box::new(ScriptExpr::TraitMethod {
                    receiver: Ty::Builtin(BuiltinType::I32),
                    interface: NominalTy {
                        declaration: interface,
                        arguments: vec![Ty::Builtin(BuiltinType::I64)],
                        associated_types: Default::default(),
                    },
                    member,
                }),
                type_arguments: vec![],
                arguments: vec![ScriptExpr::Definition(target)],
            },
        );
        module
            .functions
            .sort_by(|a, b| a.signature.name.cmp(&b.signature.name));
        module
    }

    #[test]
    fn native_compiler_input_uses_portable_complete_contracts() {
        let first = input(false);
        let second = input(true);
        let encode = |value: &ModuleDecl| value.compiler_input_bytes(&Default::default()).unwrap();
        let bytes = encode(&first);
        assert_eq!(bytes, encode(&second));
        // Concrete selected results are compiler authority absent from a plain
        // source-signature hash. Visibility/export changes must also invalidate.
        let mut changed = first.clone();
        *changed.concrete_results.values_mut().next().unwrap() = Ty::Builtin(BuiltinType::I64);
        assert_ne!(bytes, encode(&changed));
        changed = first.clone();
        *changed.script_bodies.values_mut().next().unwrap() =
            ScriptExpr::Name("different_body".into());
        assert_ne!(bytes, encode(&changed));
        changed = first.clone();
        changed.private_functions.clear();
        assert_ne!(bytes, encode(&changed));
        changed = first.clone();
        changed.exports.clear();
        assert_ne!(bytes, encode(&changed));
        let cancel = CancellationToken::default();
        cancel.cancel();
        assert_eq!(
            first.compiler_input_bytes(&cancel),
            Err(DefinitionReferenceError::Cancelled)
        );
    }
}
