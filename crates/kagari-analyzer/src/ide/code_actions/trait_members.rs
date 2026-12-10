//! Editor stubs derived from the applied trait's checked member contracts.

use crate::{
    AnalyzerQueries,
    ide::{
        code_actions::EditPlan,
        imports::{self, SourceEdit},
    },
};
use kagari_base::{
    cancellation::CancellationToken, identity::definition::DefinitionId, span::Span,
};
use kagari_hir::hir::item::Item;
use kagari_sema::{
    aggregates::traits::{MethodSignature, TraitSignature},
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
    declarations::Declarations,
};
use kagari_source::source::SourceFile;
use kagari_syntax::{
    ast::visit::{ElementRef, NodeRef},
    kind::SyntaxKind,
};
use kagari_types::{
    names::NameNamespace,
    surface::builtin_type_spec,
    ty::{GenericParam, NominalTy, Ty, TyKind, substitution::TypeSubstitution},
};

pub(super) fn missing(
    view: &ProjectView,
    source: &SourceFile,
    span: Span,
    cancel: &CancellationToken,
) -> Result<Option<EditPlan>, AnalysisError> {
    let Some(module) = view.queries().analysis_at(source.id(), span.start) else {
        return Ok(None);
    };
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
        if let Some(placeholder) = placeholder {
            stubs.push(format!("type {name}{binders} = {placeholder};"));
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
            stubs.push(stub);
        }
    }
    cancel.check()?;
    if stubs.is_empty() {
        return Ok(None);
    }
    let syntax = module.syntax();
    let closing = NodeRef::ModuleBody(syntax.body())
        .children()
        .find_map(|node| {
            let range = node.body_span();
            if !matches!(node, NodeRef::ImplBlock(_))
                || range.start < span.start
                || range.end > span.end
            {
                return None;
            }
            node.elements()
                .into_iter()
                .rev()
                .find_map(|element| match element {
                    ElementRef::Token(token) if token.kind() == SyntaxKind::RBrace => {
                        Some(token.span().start)
                    }
                    _ => None,
                })
        });
    Ok(closing.map(|offset| EditPlan {
        title: format!("Implement missing {} members", contract.declaration.name),
        target: Some((contract.id.clone(), contract.declaration.origin)),
        edits: vec![insert_members(source.text(), span.start, offset, &stubs)],
    }))
}

fn insert_members(text: &str, impl_start: usize, close: usize, members: &[String]) -> SourceEdit {
    let close_line = text[..close].rfind('\n').map_or(0, |end| end + 1);
    let impl_line = text[..impl_start].rfind('\n').map_or(0, |end| end + 1);
    let prefix = &text[impl_line..impl_start];
    let prefix = &prefix[..prefix.len() - prefix.trim_start_matches([' ', '\t']).len()];
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut insertion = String::new();
    let inline = !text[close_line..close].trim().is_empty();
    let start = if inline {
        insertion.push_str(newline);
        close
    } else {
        close_line
    };
    for member in members {
        insertion.push_str(prefix);
        insertion.push_str("    ");
        insertion.push_str(member);
        insertion.push_str(newline);
    }
    if inline {
        insertion.push_str(prefix);
    }
    SourceEdit {
        span: Span::new(start, start),
        text: insertion,
    }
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
        let traits = self.view.module_by_identity(method.owner.module())?;
        let trait_syntax = traits.syntax();
        let async_keyword = NodeRef::ModuleBody(trait_syntax.body())
            .descendants()
            .find_map(|node| {
                let NodeRef::MethodDef(item) = node else {
                    return None;
                };
                let name = item.name()?;
                (name.body_span() == method.declaration.origin.range).then_some(
                    if item.data().async_keyword.is_some() {
                        "async "
                    } else {
                        ""
                    },
                )
            })?;
        Some(format!(
            "{async_keyword}fn {}{generics}({}) -> {result}{bounds} {{ return loop {{}}; }}",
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
            TyKind::Host(owner) => self.path(owner),
            TyKind::Struct(ty)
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
