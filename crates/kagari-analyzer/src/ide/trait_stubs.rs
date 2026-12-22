//! Missing direct impl members projected from checked, applied trait contracts.

use crate::ide::imports;
use kagari_base::{
    cancellation::CancellationToken, identity::definition::DefinitionId, span::Span,
};
use kagari_hir::hir::item::Item;
use kagari_sema::{
    aggregates::traits::{MethodSignature, TraitSignature},
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
    declarations::{Declaration, DeclarationId, Declarations},
    resolver::resolved::ResolvedName,
};
use kagari_types::{
    names::NameNamespace,
    scalar::BuiltinType,
    surface::builtin_type_spec,
    ty::{GenericParam, NominalTy, Ty, TyKind, substitution::TypeSubstitution},
};

pub(super) struct MemberStub {
    pub(super) declaration: Declaration,
    pub(super) source: String,
}

pub(super) struct MissingMembers {
    pub(super) contract: Declaration,
    pub(super) stubs: Vec<MemberStub>,
}

pub(super) fn missing_members(
    view: &ProjectView,
    module: ModuleView<'_>,
    span: Span,
    cancel: &CancellationToken,
) -> Result<Option<MissingMembers>, AnalysisError> {
    let lowered = &module.lowered().module;
    let Some(item) = module
        .items()
        .impls
        .iter()
        .find(|item| lowered.item_site(Item::Impl(item.id)).full == span)
    else {
        return Ok(None);
    };
    let Some(trait_ref) = &item.trait_ref else {
        return Ok(None);
    };
    let signatures = module.signatures(cancel)?.signature_facts();
    let Some(interface) = signatures.constraint(trait_ref.ty) else {
        return Ok(None);
    };
    let Some(receiver) = item
        .for_type
        .and_then(|ty| signatures.type_ref(ty))
        .map(|entry| &entry.ty)
    else {
        return Ok(None);
    };
    if interface.is_unresolved() || receiver.is_unresolved() {
        return Ok(None);
    }
    let catalog = view.aggregates(cancel)?.scope(cancel)?;
    let Some(contract) = catalog.trait_(&interface.declaration) else {
        return Ok(None);
    };
    let declarations = module.signature_declarations(cancel)?;
    let mut substitute =
        TypeSubstitution::for_owner(interface.declaration.clone(), &interface.arguments);
    substitute.bind_receiver(&interface.declaration, receiver);
    let renderer = TypeRenderer {
        view,
        module,
        declarations,
        cancel,
    };
    let mut stubs = Vec::new();
    for (member, bounds) in &contract.associated_types {
        cancel.check()?;
        let Some(name) = member.name() else { continue };
        if item.associated_types.iter().any(|value| value.name == name) {
            continue;
        }
        let parameters = contract.associated_type_parameters.get(member);
        let binders = parameters.map_or_else(String::new, |params| {
            let names = params
                .parameters
                .iter()
                .map(|parameter| parameter.name.as_str())
                .collect::<Vec<_>>();
            if names.is_empty() {
                String::new()
            } else {
                format!("<{}>", names.join(", "))
            }
        });
        let placeholder = if bounds.is_empty() {
            Some("()")
        } else {
            parameters
                .and_then(|params| {
                    params.parameters.iter().find(|binder| {
                        params
                            .bounds
                            .get(&binder.identity.as_type())
                            .is_some_and(|constraints| {
                                bounds.iter().all(|bound| constraints.contains(bound))
                            })
                    })
                })
                .map(|binder| binder.name.as_str())
        };
        if let Some(placeholder) = placeholder
            && let Some(declaration) = view.declaration(&DeclarationId::Definition(member.clone()))
        {
            stubs.push(MemberStub {
                declaration: declaration.clone(),
                source: format!("type {name}{binders} = {placeholder};"),
            });
        }
    }
    for method in &contract.methods {
        cancel.check()?;
        if method.default.is_none()
            && !item
                .methods
                .iter()
                .any(|implementation| implementation.name == method.name)
            && let Some(stub) = renderer.method(contract, method, &substitute)
        {
            stubs.push(MemberStub {
                declaration: method.declaration.clone(),
                source: stub,
            });
        }
    }
    for member in contract.associated_consts.values() {
        cancel.check()?;
        let name = &member.declaration.name;
        if member.initializer.is_some()
            || item
                .associated_consts
                .iter()
                .any(|value| &value.name == name)
        {
            continue;
        }
        let Some(source) = constant(name, &member.ty) else {
            continue;
        };
        stubs.push(MemberStub {
            declaration: member.declaration.clone(),
            source,
        });
    }
    cancel.check()?;
    Ok(Some(MissingMembers {
        contract: contract.declaration.clone(),
        stubs,
    }))
}

fn constant(name: &str, ty: &Ty) -> Option<String> {
    let TyKind::Builtin(ty) = ty.kind() else {
        return None;
    };
    let value = match ty {
        BuiltinType::Unit => "()",
        BuiltinType::Bool => "false",
        BuiltinType::Char => "'x'",
        BuiltinType::F32 | BuiltinType::F64 => "0.0",
        BuiltinType::I8
        | BuiltinType::I16
        | BuiltinType::I32
        | BuiltinType::I64
        | BuiltinType::U8
        | BuiltinType::U16
        | BuiltinType::U32
        | BuiltinType::U64 => "0",
        _ => return None,
    };
    Some(format!(
        "const {name}: {} = {value};",
        builtin_type_spec(*ty)?.name
    ))
}

struct TypeRenderer<'a> {
    view: &'a ProjectView,
    module: ModuleView<'a>,
    declarations: &'a Declarations,
    cancel: &'a CancellationToken,
}

impl TypeRenderer<'_> {
    fn method(
        &self,
        contract: &TraitSignature,
        method: &MethodSignature,
        substitute: &TypeSubstitution<'_>,
    ) -> Option<String> {
        let render = |ty| {
            let applied = substitute.apply(ty, self.cancel).ok()?;
            self.ty(&applied, method)
        };
        let params = method
            .params
            .iter()
            .map(|param| {
                let mode = if param.writeability.is_var() {
                    "var "
                } else {
                    ""
                };
                if param.name == "self" {
                    Some(format!("{mode}self"))
                } else {
                    Some(format!("{mode}{}: {}", param.name, render(&param.ty)?))
                }
            })
            .collect::<Option<Vec<_>>>()?;
        let method_binders = method.generic_params.get(contract.generic_params.len()..)?;
        let generics = if method_binders.is_empty() {
            String::new()
        } else {
            format!(
                "<{}>",
                method_binders
                    .iter()
                    .map(|param| param.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        let mut bounds = Vec::new();
        for (receiver, constraints) in &method.bounds {
            let inherited = contract.bounds.get(receiver);
            let constraints = constraints
                .iter()
                .filter(|constraint| {
                    !inherited.is_some_and(|inherited| inherited.contains(constraint))
                })
                .map(|constraint| {
                    let applied = substitute.apply_nominal(constraint, self.cancel).ok()?;
                    self.nominal(&applied, method)
                })
                .collect::<Option<Vec<_>>>()?;
            if !constraints.is_empty() {
                bounds.push(format!(
                    "{}: {}",
                    render(receiver)?,
                    constraints.join(" + ")
                ));
            }
        }
        bounds.sort_unstable();
        let bounds = if bounds.is_empty() {
            String::new()
        } else {
            format!(" where {}", bounds.join(", "))
        };
        let result = render(&method.return_type)?;
        let owner = self.view.module_by_identity(method.owner.module())?;
        let ResolvedName::Function(function) =
            owner.declarations().definition_target(&method.id)?
        else {
            return None;
        };
        if owner.items().functions[function.index()].is_async {
            return None;
        }
        Some(format!(
            "fn {}{generics}({}) -> {result}{bounds} {{ return loop {{}}; }}",
            method.name,
            params.join(", ")
        ))
    }

    fn ty(&self, ty: &Ty, method: &MethodSignature) -> Option<String> {
        match ty.kind() {
            TyKind::Builtin(ty) => Some(builtin_type_spec(*ty)?.name.into()),
            TyKind::Parameter(parameter) => Some(self.parameter(parameter, method)?.into()),
            TyKind::SelfType(_) => Some("Self".into()),
            TyKind::Tuple(items) => {
                let entries = self.types(items, method)?;
                let comma = if items.len() == 1 { "," } else { "" };
                Some(format!("({entries}{comma})"))
            }
            TyKind::Array(item) => Some(format!("[{}]", self.ty(item, method)?)),
            TyKind::Function { params, result } => Some(format!(
                "fn({}) -> {}",
                self.types(params, method)?,
                self.ty(result, method)?
            )),
            TyKind::Host(ty)
            | TyKind::Struct(ty)
            | TyKind::ValueStruct(ty)
            | TyKind::NativeObject(ty)
            | TyKind::Enum(ty)
            | TyKind::Trait(ty) => self.nominal(ty, method),
            TyKind::Projection {
                receiver,
                interface,
                member,
                arguments,
            } => {
                let args = if arguments.is_empty() {
                    String::new()
                } else {
                    format!("<{}>", self.types(arguments, method)?)
                };
                Some(format!(
                    "<{} as {}>::{}{args}",
                    self.ty(receiver, method)?,
                    self.nominal(interface, method)?,
                    member.name()?
                ))
            }
            TyKind::Range(..) | TyKind::Infer(_) | TyKind::Unknown | TyKind::Error => None,
        }
    }

    fn nominal(&self, ty: &NominalTy, method: &MethodSignature) -> Option<String> {
        let mut path = self.path(&ty.declaration)?;
        let mut args = ty
            .arguments
            .iter()
            .map(|arg| self.ty(arg, method))
            .collect::<Option<Vec<_>>>()?;
        for (key, value) in &ty.associated_types {
            args.push(format!("{} = {}", key.name()?, self.ty(value, method)?));
        }
        if !args.is_empty() {
            path.push('<');
            path.push_str(&args.join(", "));
            path.push('>');
        }
        Some(path)
    }

    fn types(&self, types: &[Ty], method: &MethodSignature) -> Option<String> {
        Some(
            types
                .iter()
                .map(|item| self.ty(item, method))
                .collect::<Option<Vec<_>>>()?
                .join(", "),
        )
    }

    fn parameter<'a>(
        &'a self,
        param: &GenericParam,
        method: &'a MethodSignature,
    ) -> Option<&'a str> {
        method
            .generic_params
            .iter()
            .find(|binder| &binder.identity == param)
            .map(|binder| binder.name.as_str())
            .or_else(|| self.declarations.binder_name(param))
    }

    fn path(&self, target: &DefinitionId) -> Option<String> {
        let name = target.name()?;
        let matches = |path: &str| {
            imports::resolve(self.module, path, NameNamespace::Type, self.cancel)
                .ok()
                .flatten()
                .as_ref()
                == Some(target)
        };
        if matches(name) {
            return Some(name.into());
        }
        imports::module_prefixes(self.view, self.module.identity(), target.module())
            .into_iter()
            .map(|module| format!("{module}::{name}"))
            .find(|path| matches(path))
    }
}
