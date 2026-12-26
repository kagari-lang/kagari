//! Source spellings for checked types in binding annotations and generated impls.

use crate::ide::imports;
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_sema::{
    db::{ModuleView, ProjectView},
    declarations::Declarations,
    types::NamedGenericParam,
};
use kagari_types::{
    language::constructors::NativeTypeConstructor,
    names::NameNamespace,
    scalar::BuiltinType,
    surface::{builtin_type, builtin_type_spec},
    ty::{GenericParam, NominalTy, Ty, TyKind},
};
use std::collections::HashMap;

#[derive(Clone, Copy)]
pub(in crate::ide) enum Scope<'a> {
    Impl {
        parameters: &'a [NamedGenericParam],
        method: &'a [NamedGenericParam],
    },
    Local(&'a HashMap<&'a str, &'a GenericParam>),
}

#[derive(Clone, Copy)]
pub(in crate::ide) struct SourceTypes<'a> {
    pub(in crate::ide) levels: usize,
    pub(in crate::ide) view: &'a ProjectView,
    pub(in crate::ide) module: ModuleView<'a>,
    pub(in crate::ide) declarations: &'a Declarations,
    pub(in crate::ide) scope: Scope<'a>,
    pub(in crate::ide) cancel: &'a CancellationToken,
}

impl SourceTypes<'_> {
    pub(in crate::ide) fn ty(&self, ty: &Ty) -> Option<String> {
        self.cancel.check().ok()?;
        let child = Self {
            levels: self.levels.checked_sub(1)?,
            ..*self
        };
        match ty.kind() {
            TyKind::Builtin(BuiltinType::String) => {
                self.path(&NativeTypeConstructor::String.declaration())
            }
            TyKind::Builtin(ty) => {
                let name = builtin_type_spec(*ty)?.name;
                (!self.shadowed(name)).then(|| name.to_owned())
            }
            TyKind::Parameter(parameter) => Some(self.parameter(parameter)?.into()),
            TyKind::SelfType(_) => Some("Self".into()),
            TyKind::Tuple(items) => {
                let entries = child.types(items)?;
                let comma = if items.len() == 1 { "," } else { "" };
                Some(format!("({entries}{comma})"))
            }
            TyKind::Array(item) => Some(format!("[{}]", child.ty(item)?)),
            TyKind::Function { params, result } => Some(format!(
                "fn({}) -> {}",
                child.types(params)?,
                child.ty(result)?
            )),
            TyKind::Host(ty)
            | TyKind::Struct(ty)
            | TyKind::ValueStruct(ty)
            | TyKind::NativeObject(ty)
            | TyKind::Enum(ty)
            | TyKind::Trait(ty) => child.nominal(ty),
            TyKind::Projection {
                receiver,
                interface,
                member,
                arguments,
            } => {
                let args = if arguments.is_empty() {
                    String::new()
                } else {
                    format!("<{}>", child.types(arguments)?)
                };
                Some(format!(
                    "<{} as {}>::{}{args}",
                    child.ty(receiver)?,
                    child.nominal(interface)?,
                    member.name()?
                ))
            }
            TyKind::Range(..) | TyKind::Infer(_) | TyKind::Unknown | TyKind::Error => None,
        }
    }

    pub(in crate::ide) fn nominal(&self, ty: &NominalTy) -> Option<String> {
        let mut path = self.path(&ty.declaration)?;
        let mut args = ty
            .arguments
            .iter()
            .map(|arg| self.ty(arg))
            .collect::<Option<Vec<_>>>()?;
        for (key, value) in &ty.associated_types {
            args.push(format!("{} = {}", key.name()?, self.ty(value)?));
        }
        if !args.is_empty() {
            path.push('<');
            path.push_str(&args.join(", "));
            path.push('>');
        }
        Some(path)
    }

    fn types(&self, types: &[Ty]) -> Option<String> {
        Some(
            types
                .iter()
                .map(|item| self.ty(item))
                .collect::<Option<Vec<_>>>()?
                .join(", "),
        )
    }

    fn parameter(&self, param: &GenericParam) -> Option<&str> {
        match &self.scope {
            Scope::Impl { parameters, method } => {
                // Trait parameters have already been substituted. Only the new
                // method's own binders can hide a destination impl parameter.
                let visible = || method.iter().rev().chain(parameters.iter().rev());
                let name = &visible().find(|binder| &binder.identity == param)?.name;
                let selected = visible().find(|binder| &binder.name == name)?;
                (&selected.identity == param).then_some(name.as_str())
            }
            Scope::Local(binders) => {
                let name = self.declarations.binder_name(param)?;
                (binders.get(name).copied() == Some(param)).then_some(name)
            }
        }
    }

    fn shadowed(&self, name: &str) -> bool {
        match self.scope {
            Scope::Impl { parameters, method } => method
                .iter()
                .chain(parameters)
                .any(|binder| binder.name == name),
            Scope::Local(binders) => binders.contains_key(name),
        }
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
        // Unqualified type lookup also sees generic parameters and scalars,
        // neither of which is represented by a module declaration lookup.
        let scalar = matches!(builtin_type(name), Some(ty) if ty != BuiltinType::String);
        if !self.shadowed(name) && !scalar && matches(name) {
            return Some(name.into());
        }
        // Adding a qualified foreign reference can change which packages
        // participate in trait selection. Leave those annotations alone.
        if matches!(self.scope, Scope::Local(_))
            && target.module().package() != self.module.identity().package()
        {
            return None;
        }
        imports::module_prefixes(self.view, self.module.identity(), target.module())
            .into_iter()
            .map(|module| format!("{module}::{name}"))
            .find(|path| matches(path))
    }
}
