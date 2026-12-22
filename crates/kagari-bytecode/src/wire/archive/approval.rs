//! B2 and F5. A supplier approves a record in its resolved environment.
//! Match complete records, then invalidate all dependents of a mismatch.
//! This includes cycles: an in-progress pair never counts as a proof.

use super::{Catalog, Header, Platform, Subject, header::Supply};
use crate::wire::{Error, check_cancel, require};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_types::ty::{Ty, TyKind};
use std::collections::{HashMap, HashSet};

type Pair = (Subject, Subject);

/// One check per supplying product. Input slices follow the directory
/// order (modules then functions), regardless of physical pool placement.
pub(super) struct Records<'a> {
    header: &'a Header,
    data: Vec<&'a [u8]>,
    owners: HashMap<&'a ModuleIdentity, usize>,
}

impl<'a> Records<'a> {
    pub(super) fn new(header: &'a Header, data: Vec<&'a [u8]>) -> Self {
        let owners = header
            .tables
            .modules
            .iter()
            .enumerate()
            .map(|(i, m)| (m, i))
            .collect();
        Self {
            header,
            data,
            owners,
        }
    }

    fn bytes(&self, item: Subject) -> &[u8] {
        self.data[match item {
            Subject::Module(i) => i,
            Subject::Body(i) => self.header.modules.len() + i,
        }]
    }

    pub(super) fn rejected(
        &self,
        platform: &Platform<'_>,
        catalog: &Catalog<'_>,
        roots: &[(Subject, usize)],
        require_direct_bindings: bool,
        cancel: &CancellationToken,
    ) -> Result<HashSet<Subject>, Error> {
        let expected = &platform.header;
        let mut pending = Vec::new();
        let mut visited = HashSet::new();
        for &(subject, ordinal) in roots {
            let id = platform
                .subjects
                .get(ordinal)
                .ok_or(Error::Invalid("platform record ordinal"))?;
            if visited.insert((subject, *id)) {
                pending.push(((subject, *id), require_direct_bindings));
            }
        }
        let mut users = HashMap::<Pair, Vec<Pair>>::new();
        let mut failed = vec![];
        while let Some((pair @ (item, approved), direct)) = pending.pop() {
            check_cancel(cancel)?;
            let compatible = self.header.same_binding(item, expected, approved);
            if direct {
                require(
                    compatible,
                    "platform owner or relocation differs from installed record",
                )?;
            }
            if self.header.overflow != expected.overflow
                || !compatible
                || self.bytes(item) != platform.payload(approved, catalog, cancel)?
            {
                failed.push(pair);
                continue;
            }

            let left = &self.header.location(item).maps;
            let right = &expected.location(approved).maps;
            let mut need = |dependency| {
                users.entry(dependency).or_default().push(pair);
                if visited.insert(dependency) {
                    pending.push((dependency, false));
                }
            };
            for (&a, &b) in left.functions.iter().zip(&right.functions) {
                need((Subject::Body(a as usize), Subject::Body(b as usize)));
            }
            for (&a, &b) in left.modules.iter().zip(&right.modules) {
                need((Subject::Module(a as usize), Subject::Module(b as usize)));
            }

            // Ordinals in the word stream refer to the owner's tables.
            // Types are structural after relocation, but each nominal has
            // a separate defining record that fixes its concrete layout.
            let mut owners = HashSet::new();
            let mut types: Vec<_> = left
                .types
                .iter()
                .map(|&i| self.header.tables.types[i as usize].clone())
                .collect();
            if let Subject::Body(i) = item {
                let key = &self.header.functions[i].identity;
                owners.insert(key.module().clone());
                types.extend(key.arguments.iter().cloned());
            }
            type_owners(types, &mut owners, cancel)?;
            for id in owners {
                if let (Some(&a), Some(&b)) = (self.owners.get(&id), platform.owners.get(&id)) {
                    need((Subject::Module(a), Subject::Module(b)));
                } else {
                    failed.push(pair);
                    break;
                }
            }
        }
        let mut rejected = HashSet::new();
        while let Some(pair) = failed.pop() {
            check_cancel(cancel)?;
            if rejected.insert(pair.0)
                && let Some(dependents) = users.remove(&pair)
            {
                failed.extend(dependents);
            }
        }
        Ok(rejected)
    }
}

fn type_owners(
    mut pending: Vec<Ty>,
    owners: &mut HashSet<ModuleIdentity>,
    cancel: &CancellationToken,
) -> Result<(), Error> {
    let mut seen = HashSet::new();
    while let Some(ty) = pending.pop() {
        check_cancel(cancel)?;
        if !seen.insert(ty.clone()) {
            continue;
        }
        match ty.kind() {
            TyKind::Host(n)
            | TyKind::NativeObject(n)
            | TyKind::Struct(n)
            | TyKind::ValueStruct(n)
            | TyKind::Enum(n)
            | TyKind::Trait(n) => {
                owners.insert(n.declaration.module().clone());
            }
            _ => {}
        }
        ty.for_each_child(|item| pending.push(item.clone()));
    }
    Ok(())
}

impl Platform<'_> {
    fn payload<'a>(
        &'a self,
        subject: Subject,
        catalog: &'a Catalog<'_>,
        cancel: &CancellationToken,
    ) -> Result<&'a [u8], Error> {
        let location = self.header.location(subject);
        let directory = if location.supplier == 0 {
            &self.directory
        } else {
            let supplier = self
                .header
                .packages
                .get(location.supplier)
                .ok_or(Error::Invalid("platform dependency index"))?;
            let other = catalog
                .platform(supplier.id.as_str(), cancel)?
                .ok_or_else(|| Error::Dependency(format!("missing platform {}", supplier.id)))?;
            require(
                matches!(supplier.supply, Supply::Platform(key) if key == other.directory.key)
                    && other.approved(location.ordinal, &self.header, subject),
                "inconsistent installed platform dependency",
            )?;
            &other.directory
        };
        let section = directory
            .entries
            .get(location.ordinal)
            .ok_or(Error::Invalid("platform record ordinal"))?;
        Ok(directory.bytes(section))
    }
}
