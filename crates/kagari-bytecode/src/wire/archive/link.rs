//! Consume exactly the supplied graph. No package discovery or source lookup.

use super::{
    Catalog, Linked, Platform,
    approval::Records,
    check_application,
    directory::{Directory, Role},
    header::{Header, Location, Subject, Supply},
    manifest,
};
use crate::{
    program::CompactProgram,
    wire::{
        Error, check_cancel,
        decode::Reader,
        io::{Budget, Input, reserve},
        relocation::Relocation,
        require,
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use std::collections::{HashMap, HashSet};

struct Supplier<'a> {
    directory: &'a Directory<'a>,
    platform: Option<&'a Platform<'a>>,
    used: HashSet<usize>,
    bytes: usize,
}

impl<'a> Supplier<'a> {
    fn new(directory: &'a Directory<'a>, platform: Option<&'a Platform<'a>>) -> Self {
        Self {
            directory,
            platform,
            used: HashSet::new(),
            bytes: 0,
        }
    }
}

struct Sources<'a> {
    lists: Vec<Supplier<'a>>,
    lookup: Vec<usize>,
    owners: HashMap<&'a ModuleIdentity, usize>,
}

impl<'a> Sources<'a> {
    fn new(
        header: &'a Header,
        root: &'a Directory<'a>,
        libraries: &'a HashMap<PackageId, Directory<'a>>,
        catalog: &'a Catalog<'_>,
        cancel: &CancellationToken,
    ) -> Result<Self, Error> {
        let mut lists = vec![Supplier::new(root, None)];
        let mut lookup = vec![];
        let mut owners = HashMap::new();
        let mut declared = HashSet::new();
        for (owner, module) in header.tables.modules.iter().zip(&header.modules) {
            owners.insert(owner, module.package);
            declared.insert(module.package);
        }
        for (p, package) in header.packages.iter().enumerate() {
            check_cancel(cancel)?;
            let id = &package.id;
            match package.supply {
                Supply::Local => {
                    require(declared.contains(&p), "unused local package")?;
                    lookup.push(0);
                }
                Supply::Companion(_) => {
                    let input = libraries
                        .get(id)
                        .ok_or_else(|| Error::Dependency(format!("missing package {id}")))?;
                    lookup.push(lists.len());
                    lists.push(Supplier::new(input, None));
                }
                Supply::Platform(key) => {
                    let platform = catalog
                        .platform(id.as_str(), cancel)?
                        .ok_or_else(|| Error::Dependency(format!("missing platform {id}")))?;
                    if platform.directory.key != key {
                        return Err(Error::Dependency(format!("mismatched platform {id}")));
                    }
                    lookup.push(lists.len());
                    lists.push(Supplier::new(&platform.directory, Some(platform)));
                }
            }
        }
        Ok(Self {
            lists,
            lookup,
            owners,
        })
    }

    fn record(
        &mut self,
        header: &Header,
        subject: Subject,
        location: &Location,
    ) -> Result<&'a [u8], Error> {
        let &id = self
            .lookup
            .get(location.supplier)
            .ok_or(Error::Invalid("record supplier"))?;
        let source = &mut self.lists[id];
        let directory = source.directory;
        let ordinal = location.ordinal;
        let section = directory
            .entries
            .get(ordinal)
            .ok_or(Error::Invalid("record ordinal"))?;
        let bytes = directory.bytes(section);
        if source.platform.is_none() {
            require(
                self.owners.get(header.owner(subject)) == Some(&location.supplier),
                "record and package owner differ",
            )?;
        }
        require(source.used.insert(ordinal), "reused pool ordinal")?;
        source.bytes = source
            .bytes
            .checked_add(bytes.len())
            .ok_or(Error::Limit("supplier record bytes"))?;
        Ok(bytes)
    }

    fn finish(self, bytes: usize) -> Result<Vec<String>, Error> {
        let root = self.lists[0].directory;
        let mut summary = vec![format!(
            "delivery: {:?}, payload bytes: {}, manifest bytes: {}",
            root.role.kind(),
            bytes,
            root.graph.len()
        )];
        for (id, source) in self.lists.into_iter().enumerate() {
            require(!source.used.is_empty() || id == 0, "unreferenced supplier")?;
            if source.platform.is_none() {
                require(
                    source.used.len() == source.directory.entries.len(),
                    "unassigned pool record",
                )?;
            }
            if id == 0 {
                continue;
            }
            let kind = if source.platform.is_some() {
                "platform"
            } else {
                "dependency"
            };
            summary.push(format!(
                "{kind}: {:?}, record bytes: {}",
                source.directory.id.as_str(),
                source.bytes
            ));
        }
        Ok(summary)
    }
}

pub(super) fn decode(
    bytes: &[u8],
    deps: &[&[u8]],
    catalog: &Catalog<'_>,
    cancel: &CancellationToken,
) -> Result<Linked, Error> {
    check_cancel(cancel)?;
    let root = Directory::parse(bytes, cancel, |role, _, _| {
        require(role != Role::Library, "companion needs a root package")?;
        if role != Role::Root && !deps.is_empty() {
            return Err(Error::Dependency("unexpected dependencies".into()));
        }
        Ok(())
    })?;
    let expanded = manifest::unpack(root.graph, cancel)?;
    let budget = Budget::new(expanded.len());
    budget.credit(root.expanded_len());
    let (header, extras) = Header::read(&expanded, &root, cancel, &budget)?;
    let expected = header
        .packages
        .iter()
        .filter_map(|package| match package.supply {
            Supply::Companion(key) => Some((&package.id, key)),
            _ => None,
        })
        .collect::<HashMap<_, _>>();
    let mut libraries = HashMap::new();
    for dep in deps {
        check_cancel(cancel)?;
        let directory = Directory::parse(dep, cancel, |role, id, key| {
            require(
                role == Role::Library && !libraries.contains_key(id),
                "unexpected or duplicate dependency package",
            )?;
            let &expected = expected
                .get(id)
                .ok_or_else(|| Error::Dependency("unreferenced dependency".into()))?;
            if key != expected {
                return Err(Error::Dependency(format!("mismatched package {id}")));
            }
            Ok(())
        })?;
        budget.credit(directory.expanded_len());
        libraries
            .try_reserve(1)
            .map_err(|_| Error::Limit("companion directory allocation"))?;
        libraries.insert(directory.id.clone(), directory);
    }
    drop(expected);
    let mut sources = Sources::new(&header, &root, &libraries, catalog, cancel)?;
    let mut modules = vec![];
    let mut functions = vec![];
    let has_platform = sources.lists.iter().any(|source| source.platform.is_some());
    let mut payloads = Vec::new();
    let mut borrowed = HashMap::<usize, Vec<_>>::new();
    for (subject, location) in header.records() {
        check_cancel(cancel)?;
        let data = sources.record(&header, subject, location)?;
        if has_platform {
            reserve(&mut payloads, 1)?;
            payloads.push(data);
        }
        let supplier = sources.lookup[location.supplier];
        if sources.lists[supplier].platform.is_some() {
            budget.credit(data.len());
            borrowed
                .entry(supplier)
                .or_default()
                .push((subject, location.ordinal));
        }
        let reader = Reader::new(
            Input::new(data, cancel, &budget),
            &header.tables,
            Relocation::resolve(&location.maps),
        );
        match subject {
            Subject::Module(i) => {
                let mut module = reader.module(
                    header.tables.modules[i].clone(),
                    header.modules[i].dependencies.clone(),
                )?;
                let package = &header.packages[header.modules[i].package].id;
                if module.identity.package() != package {
                    module.realization_of = Some(package.clone());
                }
                modules.push(module);
            }
            Subject::Body(i) => {
                let entry = &header.functions[i];
                functions.push(reader.body(entry.identity.clone(), entry.access)?);
            }
        }
    }
    if !borrowed.is_empty() {
        let records = Records::new(&header, payloads);
        for (supplier, roots) in borrowed {
            let platform = sources.lists[supplier]
                .platform
                .ok_or(Error::Invalid("platform supplier"))?;
            require(
                records
                    .rejected(platform, catalog, &roots, true, cancel)?
                    .is_empty(),
                "platform record dependency differs from installation",
            )?;
        }
    }
    let summary = sources.finish(bytes.len())?;
    let mut program = CompactProgram {
        root: header.root,
        overflow: header.overflow,
        entry: header.entry,
        modules,
        functions,
        source_manifest: None,
        reload: None,
        reflection: None,
    };
    Reader::new(extras, &header.tables, Relocation::global()).sections(&mut program)?;
    if root.role == Role::Application {
        check_application(&program)?;
    }
    Ok(Linked {
        program,
        summary,
        kind: root.role.kind(),
        provider: (root.role == Role::Platform).then(|| root.id.as_str().to_owned()),
    })
}
