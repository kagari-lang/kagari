//! Missing direct impl members projected from checked, applied trait contracts.

use crate::ide::{
    annotations::source::{Scope, SourceTypes},
    imports,
};
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind, span::Span};
use kagari_core_source::CORE_PACKAGE_ID;
use kagari_hir::hir::item::Item;
use kagari_sema::{
    aggregates::traits::{MethodSignature, TraitSignature},
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
    declarations::{Declaration, DeclarationId, Declarations},
    resolver::resolved::ResolvedName,
    types::NamedGenericParam,
};
use kagari_types::{
    names::NameNamespace,
    scalar::BuiltinType,
    ty::{Ty, TyKind, substitution::TypeSubstitution},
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
    let declarations = module.signature_declarations(cancel)?;
    let Some(id) = declarations.impl_identity(item.id) else {
        return Ok(None);
    };
    let catalog = view.aggregates(cancel)?.scope(cancel)?;
    let Some(implementation) = catalog.implementation_signature(id) else {
        return Ok(None);
    };
    let interface = &implementation.trait_type;
    if interface.is_unresolved() || implementation.generic_params.len() != item.generic_params.len()
    {
        return Ok(None);
    }
    let Some(contract) = catalog.trait_(&interface.declaration) else {
        return Ok(None);
    };
    if contract.generic_params.len() != interface.arguments.len() {
        return Ok(None);
    }
    let mut substitute =
        TypeSubstitution::for_owner(interface.declaration.clone(), &interface.arguments);
    substitute.bind_receiver(&interface.declaration, &implementation.for_type);
    let is_todo = |path| {
        imports::resolve(module, path, NameNamespace::Value, cancel).map(|target| {
            target.is_some_and(|id| {
                id.module().package().as_str() == CORE_PACKAGE_ID
                    && id.module().segments().eq(["panic"])
                    && id.kind() == Some(DefinitionKind::Function)
                    && id.name() == Some("todo")
            })
        })
    };
    let renderer = TypeRenderer {
        view,
        module,
        declarations,
        parameters: &implementation.generic_params,
        bare_todo: is_todo("todo")?,
        qualified_todo: is_todo("core::panic::todo")?,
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
    let impl_types = renderer.source(&[]);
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
        let Some(source) = constant(&impl_types, name, &member.ty) else {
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

fn constant(source: &SourceTypes<'_>, name: &str, ty: &Ty) -> Option<String> {
    let TyKind::Builtin(builtin) = ty.kind() else {
        return None;
    };
    let value = match builtin {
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
    Some(format!("const {name}: {} = {value};", source.ty(ty)?))
}

struct TypeRenderer<'a> {
    view: &'a ProjectView,
    module: ModuleView<'a>,
    declarations: &'a Declarations,
    parameters: &'a [NamedGenericParam],
    bare_todo: bool,
    qualified_todo: bool,
    cancel: &'a CancellationToken,
}

impl TypeRenderer<'_> {
    fn source<'a>(&'a self, method: &'a [NamedGenericParam]) -> SourceTypes<'a> {
        SourceTypes {
            levels: self
                .module
                .syntax()
                .physical_parse()
                .options()
                .limits
                .max_nesting,
            view: self.view,
            module: self.module,
            declarations: self.declarations,
            scope: Scope::Impl {
                parameters: self.parameters,
                method,
            },
            cancel: self.cancel,
        }
    }

    fn method(
        &self,
        contract: &TraitSignature,
        method: &MethodSignature,
        substitute: &TypeSubstitution<'_>,
    ) -> Option<String> {
        let method_binders = method.generic_params.get(contract.generic_params.len()..)?;
        let source = self.source(method_binders);
        let render = |ty| {
            let applied = substitute.apply(ty, self.cancel).ok()?;
            source.ty(&applied)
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
                    source.nominal(&applied)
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
        // The destination module cannot see the new method's binders yet.
        let placeholder = if self.bare_todo && !method.params.iter().any(|p| p.name == "todo") {
            "todo()"
        } else if self.qualified_todo
            && !method_binders
                .iter()
                .chain(self.parameters)
                .any(|p| p.name == "core")
        {
            "core::panic::todo()"
        } else {
            return None;
        };
        Some(format!(
            "fn {}{generics}({}) -> {result}{bounds} {{ {placeholder} }}",
            method.name,
            params.join(", ")
        ))
    }
}
