//! Bind the closed collection types reached through Shared field projections.

use std::{collections::BTreeSet, mem};

use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_exec::declarations::{TypeDeclaration, TypeDefKind, native::NativeStorageLayout};
use kagari_runtime::native::{provider::ProviderIndex, shared::projection::ViewMethod};

use crate::{Error, Result};

use super::{Callable, CallbackMode, Implementation, NativeModule, check_name, child, definition};

impl NativeModule {
    /// Each view is local to the declaring module. Assign ordinals in sorted
    /// (record, field) order, visiting outer collections before their elements.
    /// TypeId tests equality only and never affects the traversal order.
    pub(super) fn resolve_views(
        &mut self,
        index: &mut ProviderIndex,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let builder = &mut self.builder;
        let mut seen = BTreeSet::new();
        let mut declarations = Vec::new();
        for ((owner, field), views) in mem::take(&mut builder.views) {
            for view in views {
                cancel.check()?;
                let storage = view.storage;
                if !seen.insert(storage.carrier()) {
                    continue;
                }
                let name = storage.name(declarations.len());
                builder.reserve(&name)?;
                let id = child(&self.root, DefinitionKind::NativeType, &name)?;
                storage.index(index, &id)?;
                builder.declarations.push(TypeDeclaration {
                    declaration: id.clone(),
                    definition: definition(
                        &name,
                        TypeDefKind::NativeStorage(NativeStorageLayout::Opaque),
                    ),
                });
                builder
                    .bindings
                    .push(Box::new(move |package| storage.bind(package, &id)));
                declarations.push((owner, field, name, view));
            }
        }
        // Resolve methods after all nested result views have a storage type.
        for (owner, field, receiver, view) in declarations {
            cancel.check()?;
            let methods = (view.prepare)(index, self.root.module()).ok_or_else(|| {
                Error::Configuration(format!(
                    "unregistered collection element in {owner}.{field}"
                ))
            })?;
            for method in methods {
                let (name, mode, operation) = match method {
                    ViewMethod::Inherent(name, operation) => {
                        (name, CallbackMode::Direct, operation)
                    }
                    ViewMethod::Index(operation) => ("index", CallbackMode::Index, operation),
                };
                check_name(name)?;
                if !builder.methods.insert((receiver.clone(), name.into())) {
                    return Err(Error::Configuration(format!(
                        "duplicate view method {receiver}::{name}"
                    )));
                }
                builder.callbacks.push(Callable {
                    name: name.into(),
                    receiver: Some(receiver.clone()),
                    implementation: Implementation::Closure {
                        mode,
                        prepare: Box::new(move |_| Some(operation)),
                    },
                });
            }
        }
        Ok(())
    }
}
