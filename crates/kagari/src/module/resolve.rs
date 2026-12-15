//! Freeze declarations after all providers are indexed. Only the binders retain Rust code.
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::declarations::{
    FnDecl, NativeDeclaration,
    callable::{CallableImplementation, MethodPolicy},
    executable::ExecutableModule,
    host::HostCallPolicy,
};
use kagari_runtime::{
    compact::{HostPackage, InstallError},
    native::provider::DtoIndex,
};
use kagari_types::{
    callable::Signature,
    declaration::{FnSignatureCore, Param},
    language::binding,
    ty::{Ty, TyKind},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    result,
};

use super::{Binding, DtoAuthorization, NativeModule, Prepare, ProviderSpec, child};
use crate::{Error, Result};

pub(super) struct Callable {
    pub name: String,
    pub receiver: Option<String>,
    pub implementation: Implementation,
}

pub(super) enum Implementation {
    Closure(Prepare),
    Host {
        signature: Signature,
        policy: HostCallPolicy,
        bind: fn(&mut HostPackage<'_>, &DefinitionId) -> result::Result<(), InstallError>,
    },
}

pub(super) struct TypeIndex {
    declarations: BTreeSet<DefinitionId>,
    pub(super) dtos: DtoIndex,
}

impl TypeIndex {
    pub fn new(
        modules: &[NativeModule],
        scripts: &[DtoAuthorization],
        cancel: &CancellationToken,
    ) -> Result<Self> {
        let mut owners = BTreeMap::new();
        let mut declarations = BTreeSet::new();
        let mut dtos = DtoIndex::default();
        for module in modules {
            cancel.check()?;
            if owners
                .insert(module.root.module(), &module.builder.names)
                .is_some()
            {
                return Err(Error::Configuration(format!(
                    "duplicate provider path {}",
                    module.builder.path
                )));
            }
            for entry in &module.builder.declarations {
                declarations.insert(entry.declaration.clone());
            }
        }
        for owner in owners.keys() {
            cancel.check()?;
            for (index, segment) in owner.segments().enumerate() {
                let parent = owner.prefix(index).expect("proper module prefix");
                if owners
                    .get(&parent)
                    .is_some_and(|symbols| symbols.contains_key(segment))
                {
                    return Err(Error::Configuration(format!(
                        "provider module conflicts with declaration {owner}"
                    )));
                }
            }
        }
        for graph in modules
            .iter()
            .flat_map(|item| &item.builder.dtos)
            .chain(scripts.iter().map(|item| &item.0))
        {
            cancel.check()?;
            dtos.insert(graph)?;
        }
        for DtoAuthorization(graph) in scripts {
            for (id, _, _) in graph.declarations() {
                if owners.contains_key(id.module()) {
                    return Err(Error::Configuration(format!(
                        "script DTO conflicts with provider owner {id:?}"
                    )));
                }
                declarations.insert(id.clone());
            }
        }
        Ok(Self { declarations, dtos })
    }

    fn validate(&self, ty: &Ty) -> Result<()> {
        let valid = match ty.kind() {
            TyKind::Builtin(_) => true,
            TyKind::Tuple(elements) => {
                for ty in elements {
                    self.validate(ty)?;
                }
                true
            }
            TyKind::Host(id) => self.declarations.contains(id),
            TyKind::Struct(nominal) | TyKind::NativeObject(nominal) | TyKind::Enum(nominal) => {
                for ty in &nominal.arguments {
                    self.validate(ty)?;
                }
                let id = &nominal.declaration;
                nominal.associated_types.is_empty()
                    && (if id == &binding::option_declaration() {
                        nominal.arguments.len() == 1
                    } else if id == &binding::result_declaration() {
                        nominal.arguments.len() == 2
                    } else {
                        self.declarations.contains(id) && nominal.arguments.is_empty()
                    })
            }
            _ => false,
        };
        if !valid {
            return Err(Error::Configuration(format!(
                "missing or unsupported provider type {ty:?}"
            )));
        }
        Ok(())
    }
}

impl NativeModule {
    pub(super) fn resolve(
        self,
        index: &TypeIndex,
        bindings: &mut Vec<Binding>,
        callbacks: &mut Vec<Binding>,
        cancel: &CancellationToken,
    ) -> Result<ProviderSpec> {
        let mut spec = ProviderSpec::new(self.root.module().clone());
        let mut builder = self.builder;
        builder
            .declarations
            .sort_unstable_by(|a, b| a.declaration.cmp(&b.declaration));
        for item in builder.declarations {
            cancel.check()?;
            for ty in item
                .definition
                .fields
                .iter()
                .map(|field| &field.ty)
                .chain(item.definition.variants.iter().flat_map(|v| &v.payload))
            {
                index.validate(ty)?;
            }
            spec.declare(item)?;
        }
        bindings.append(&mut builder.bindings);
        for graph in builder.dtos {
            bindings.push(Box::new(move |package| package.bind_dto_contract(graph)));
        }
        // Source assigns impl occurrences in document order. Fix that order
        // before deriving method IDs so each binder keeps the same target.
        builder
            .callbacks
            .sort_unstable_by(|a, b| (&a.receiver, &a.name).cmp(&(&b.receiver, &b.name)));
        let mut impls = BTreeMap::new();
        for function in builder.callbacks {
            cancel.check()?;
            let id = if let Some(receiver) = &function.receiver {
                let number = impls.len() as u32;
                let occurrence = *impls.entry(receiver.clone()).or_insert(number);
                let owner = self
                    .root
                    .child(DefinitionKind::Impl, "", occurrence)
                    .map_err(|error| Error::Configuration(error.to_string()))?;
                child(&owner, DefinitionKind::Method, &function.name)?
            } else {
                child(&self.root, DefinitionKind::Function, &function.name)?
            };
            let (signature, receiver_access, host_policy) = match function.implementation {
                Implementation::Closure(prepare) => {
                    let operation = prepare(index).ok_or_else(|| {
                        Error::Configuration(format!(
                            "missing DTO registration in {}",
                            function.name
                        ))
                    })?;
                    let signature = operation.signature().clone();
                    let access = operation.receiver();
                    if access.is_some() != function.receiver.is_some() {
                        return Err(Error::Configuration(
                            "Native receiver policy mismatch".into(),
                        ));
                    }
                    if let Some(receiver) = &function.receiver {
                        let expected = child(&self.root, DefinitionKind::NativeType, receiver)?;
                        if !matches!(signature.params.first().map(Ty::kind), Some(TyKind::NativeObject(target)) if target.declaration == expected)
                        {
                            return Err(Error::Configuration(format!(
                                "incorrect Native receiver for {receiver}::{}",
                                function.name
                            )));
                        }
                    }
                    let target = id.clone();
                    callbacks.push(Box::new(move |package| {
                        package.bind_callback(&target, operation)
                    }));
                    (signature, access, None)
                }
                Implementation::Host {
                    signature,
                    policy,
                    bind,
                } => {
                    let target = id.clone();
                    callbacks.push(Box::new(move |package| bind(package, &target)));
                    (signature, None, Some(policy))
                }
            };
            for ty in signature.params.iter().chain([&signature.result]) {
                index.validate(ty)?;
            }
            let method = function.receiver.is_some();
            let params = signature
                .params
                .into_iter()
                .enumerate()
                .map(|(position, ty)| {
                    let name = if method && position == 0 {
                        "self".into()
                    } else {
                        format!("arg{}", position - usize::from(method))
                    };
                    Param {
                        name,
                        ty,
                        mutable: false,
                    }
                })
                .collect();
            spec.executable.native_declarations.push(NativeDeclaration {
                function: FnDecl {
                    signature: FnSignatureCore {
                        name: function.name,
                        params,
                        return_type: signature.result,
                        generic_params: Vec::new(),
                        bounds: Vec::new(),
                    },
                    implementation: CallableImplementation::Native(id.clone()),
                    method_policy: MethodPolicy { receiver_access },
                    host_policy,
                },
                declaration: id,
                callable_requirements: Vec::new(),
                concrete_result: None,
            });
        }
        Ok(spec)
    }
}

impl ProviderSpec {
    fn new(identity: ModuleIdentity) -> Self {
        Self {
            executable: ExecutableModule {
                identity,
                native_declarations: Vec::new(),
                native_storage: Vec::new(),
                host_schemas: Vec::new(),
                host_fields: Vec::new(),
            },
            dtos: Vec::new(),
        }
    }
}
