//! Exact, callback-free requirements for a Value field backed by a script map.
//! The compiler retains the applications and the installer checks the same
//! public declarations against the bodies present in the loaded program.

use std::fmt;

use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_types::ty::{NominalTy, Ty, TyKind, matching::match_receiver};

use crate::{
    declarations::{TypeDefKind, callable::CallableImplementation},
    exec_types::{ConcreteFunctionIdentity, PublicItem},
};

/// A map field and the two script calls needed to convert its array of pairs.
/// Rust identities and callback addresses never participate in this contract.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollectionDemand {
    pub owner: DefinitionId,
    pub field: String,
    pub collection: Ty,
    pub entries: Ty,
    target: DefinitionId,
    path: &'static str,
}

impl CollectionDemand {
    pub const CONSTRUCTOR: &'static str = "from_entries";
    pub const EXPORTER: &'static str = "to_entries";

    /// Create a demand from the registered target and checked pair-array carrier.
    /// Other array shapes cannot supply the map's two type parameters.
    pub fn new(
        owner: DefinitionId,
        field: &str,
        path: &'static str,
        target: DefinitionId,
        entries: Ty,
    ) -> Option<Self> {
        if path.rsplit_once("::")?.1 != target.name()? {
            return None;
        }
        let TyKind::Array(element) = entries.kind() else {
            return None;
        };
        let TyKind::Tuple(pair) = element.kind() else {
            return None;
        };
        if pair.len() != 2
            || !entries.is_concrete()
            || !entries.within_wire_limits()
            || owner.kind() != Some(DefinitionKind::Struct)
            || target.kind() != Some(DefinitionKind::Struct)
            || target.depth() != 1
            || target.occurrence() != Some(0)
        {
            return None;
        }
        let collection = Ty::structure(NominalTy {
            declaration: target.clone(),
            arguments: pair.clone(),
            associated_types: Default::default(),
        });
        Some(Self {
            owner,
            field: field.into(),
            collection,
            entries,
            target,
            path,
        })
    }

    /// Public spelling selected by the installed provider. A re-export can
    /// differ from the private module that declares the collection.
    pub fn path(&self) -> &'static str {
        self.path
    }

    pub fn provider(&self) -> &ModuleIdentity {
        self.target.module()
    }

    /// Resolve constructor then exporter from the collection owner's public
    /// items. On failure return the required operation name. The caller checks
    /// the token before reporting a missing member.
    pub fn resolve(
        &self,
        items: &[PublicItem],
        cancel: &CancellationToken,
    ) -> Result<[ConcreteFunctionIdentity; 2], &'static str> {
        Self::resolve_operations(&self.target, &self.collection, &self.entries, items, cancel)
    }

    /// Validate a concrete script field without an installed Rust registration.
    /// This proves its public pair-array operations, not the choice of adapter
    /// or the presence of the corresponding executable bodies.
    pub fn resolve_field(
        collection: &Ty,
        items: &[PublicItem],
        cancel: &CancellationToken,
    ) -> Result<[ConcreteFunctionIdentity; 2], &'static str> {
        let TyKind::Struct(nominal) = collection.kind() else {
            return Err(Self::CONSTRUCTOR);
        };
        if nominal.arguments.len() != 2
            || !nominal.associated_types.is_empty()
            || !collection.is_concrete()
        {
            return Err(Self::CONSTRUCTOR);
        }
        let entries = Ty::array(Box::new(Ty::tuple(nominal.arguments.clone())));
        if !entries.within_wire_limits() {
            return Err(Self::CONSTRUCTOR);
        }
        Self::resolve_operations(&nominal.declaration, collection, &entries, items, cancel)
    }

    fn resolve_operations(
        target: &DefinitionId,
        collection: &Ty,
        entries: &Ty,
        items: &[PublicItem],
        cancel: &CancellationToken,
    ) -> Result<[ConcreteFunctionIdentity; 2], &'static str> {
        let mut found = [None, None];
        let mut declared = false;
        for item in items {
            cancel.check().map_err(|_| Self::CONSTRUCTOR)?;
            if let PublicItem::Type(definition) = item {
                if target.name() == Some(&definition.name)
                    && matches!(definition.kind, TypeDefKind::Struct)
                    && definition.generic_params.len() == 2
                {
                    declared = true;
                }
                continue;
            }
            let PublicItem::InherentTable(table) = item else {
                continue;
            };
            if table.declaration.module() != target.module() {
                continue;
            }
            let Some(bindings) =
                match_receiver(&table.generic_params, &table.for_type, collection, cancel)
                    .map_err(|_| Self::CONSTRUCTOR)?
            else {
                continue;
            };
            for method in &table.methods {
                cancel.check().map_err(|_| Self::CONSTRUCTOR)?;
                let signature = &method.signature;
                let (name, slot, input, output, receiver) = match signature.name.as_str() {
                    Self::CONSTRUCTOR => (Self::CONSTRUCTOR, 0, entries, collection, false),
                    Self::EXPORTER => (Self::EXPORTER, 1, collection, entries, true),
                    _ => continue,
                };
                let [parameter] = signature.params.as_slice() else {
                    return Err(name);
                };
                if found[slot].is_some()
                    || !matches!(method.implementation, CallableImplementation::Script)
                    || method.host_policy.is_some()
                    || method.method_policy.receiver_access.is_some()
                    || !signature.generic_params.is_empty()
                    || !signature.bounds.is_empty()
                    || (parameter.name == "self") != receiver
                    || bindings.apply(&parameter.ty, cancel).as_ref().ok() != Some(input)
                    || bindings.apply(&signature.return_type, cancel).as_ref().ok() != Some(output)
                {
                    return Err(name);
                }
                let arguments = table
                    .generic_params
                    .iter()
                    .map(|param| bindings.apply(&Ty::parameter(param.clone()), cancel))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|_| name)?;
                if !arguments
                    .iter()
                    .all(|ty| ty.is_concrete() && ty.within_wire_limits())
                {
                    return Err(name);
                }
                found[slot] = Some(ConcreteFunctionIdentity {
                    declaration: table
                        .declaration
                        .child(DefinitionKind::Method, name, 0)
                        .map_err(|_| name)?,
                    arguments,
                    generated: None,
                });
            }
        }
        let [constructor, exporter] = found;
        Ok([
            constructor.filter(|_| declared).ok_or(Self::CONSTRUCTOR)?,
            exporter.ok_or(Self::EXPORTER)?,
        ])
    }
}

impl fmt::Display for CollectionDemand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let entries = self.entries.display_name();
        let collection = self.collection.display_name();
        write!(
            f,
            "{}::{}.{} requires {}::{collection} with {}({entries}) -> {collection} and {}(self) -> {entries}",
            self.owner.module(),
            self.owner.name().unwrap_or_default(),
            self.field,
            self.provider(),
            Self::CONSTRUCTOR,
            Self::EXPORTER
        )
    }
}
