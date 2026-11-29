//! Source declaration evidence for independent registration previews.
use crate::lower::{LoweredModule, lower_module_controlled, supplied_module_syntax};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity,
        table::{DefinitionId, DefinitionTable},
    },
};
use kagari_source::source::SourceFile;
use kagari_syntax::parser::parse;
use kagari_types::declaration::{
    applications::SourceTypeKind, module::DeclarationError, native::NativeTypeConstructor,
};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Debug, Default)]
pub(crate) struct SourceHeaders {
    modules: BTreeMap<ModuleIdentity, BTreeMap<String, Option<Header>>>,
}

#[derive(Debug)]
struct Header {
    kind: SourceTypeKind,
    arity: usize,
    members: BTreeMap<String, usize>,
}

impl SourceHeaders {
    pub(crate) fn from_documents(
        core: &[Arc<SourceFile>],
        cancel: &CancellationToken,
    ) -> Result<Self, DeclarationError> {
        let mut headers = Self::default();
        for source in core {
            let parsed = parse(source, Default::default(), cancel)
                .map_err(|_| DeclarationError("source header check cancelled".into()))?;
            let syntax = supplied_module_syntax(&parsed)
                .ok_or_else(|| DeclarationError("missing source header module".into()))?;
            headers.add(
                &lower_module_controlled(source.clone(), &syntax, cancel),
                cancel,
            )?;
        }
        Ok(headers)
    }

    fn add(
        &mut self,
        lowered: &LoweredModule,
        cancel: &CancellationToken,
    ) -> Result<(), DeclarationError> {
        let types = self
            .modules
            .entry(lowered.source.module_identity().clone())
            .or_default();
        let mut insert = |name: &str, kind, arity, members| -> Result<(), DeclarationError> {
            cancel
                .check()
                .map_err(|_| DeclarationError("source header check cancelled".into()))?;
            types
                .entry(name.to_owned())
                .and_modify(|entry| *entry = None)
                .or_insert(Some(Header {
                    kind,
                    arity,
                    members,
                }));
            Ok(())
        };
        let module = &lowered.module;
        for ty in &module.structs {
            insert(
                &ty.name,
                SourceTypeKind::Struct,
                ty.generic_params.len(),
                Default::default(),
            )?;
        }
        for ty in &module.enums {
            insert(
                &ty.name,
                SourceTypeKind::Enum,
                ty.generic_params.len(),
                Default::default(),
            )?;
        }
        for ty in &module.native_types {
            insert(
                &ty.name,
                if ty.is_host {
                    SourceTypeKind::Host
                } else {
                    SourceTypeKind::NativeStorage
                },
                ty.generic_params.len(),
                Default::default(),
            )?;
        }
        for ty in &module.traits {
            let members = ty
                .associated_types
                .iter()
                .map(|m| (m.name.clone(), m.generic_params.len()))
                .collect();
            insert(
                &ty.name,
                SourceTypeKind::Trait,
                ty.generic_params.len(),
                members,
            )?;
        }
        Ok(())
    }

    pub(super) fn matches(
        &self,
        definitions: &DefinitionTable,
        id: DefinitionId,
        kind: SourceTypeKind,
        arity: usize,
    ) -> bool {
        let Ok(view) = definitions.resolve(id) else {
            return false;
        };
        let mut parts = view.segments();
        let Some(root) = parts.next() else {
            return false;
        };
        let Some(header) = self
            .modules
            .get(view.module())
            .and_then(|m| m.get(root.name))
            .and_then(Option::as_ref)
        else {
            return false;
        };
        if root.occurrence != 0 {
            return false;
        }
        if let SourceTypeKind::AssociatedType(owner) = kind {
            return header.kind == SourceTypeKind::Trait
                && root.kind == DefinitionKind::Trait
                && definitions.parent(id) == Ok(Some(owner))
                && parts.next().is_some_and(|member| {
                    member.kind == DefinitionKind::AssociatedType
                        && member.occurrence == 0
                        && header.members.get(member.name) == Some(&arity)
                })
                && parts.next().is_none();
        }
        let expected = match kind {
            SourceTypeKind::Struct => DefinitionKind::Struct,
            SourceTypeKind::Host => DefinitionKind::HostType,
            SourceTypeKind::Enum => DefinitionKind::Enum,
            SourceTypeKind::NativeStorage => {
                // The preview must not turn a raw NativeObject into String or a range.
                if NativeTypeConstructor::from_definition(id, definitions).is_some() {
                    return false;
                }
                DefinitionKind::NativeType
            }
            SourceTypeKind::Trait => DefinitionKind::Trait,
            SourceTypeKind::AssociatedType(_) => unreachable!(),
        };
        parts.next().is_none()
            && root.kind == expected
            && header.kind == kind
            && header.arity == arity
    }
}
