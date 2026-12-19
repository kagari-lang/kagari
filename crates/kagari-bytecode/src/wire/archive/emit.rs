//! Intern the graph once. Decide storage only after the complete record and
//! its relocation maps are known. Each local ordinal has exactly one owner.

#[cfg(test)]
mod tests;

use super::{
    Catalog, Delivery, OutputFile, Platform,
    approval::Records,
    check_application,
    directory::{self, Role, digest},
    header::{FunctionEntry, Header, Location, ModuleEntry, Package, Subject, Supply},
    manifest,
};
use crate::{
    program::{CompactProgram, sections::Reload},
    wire::{
        COUNT, Error, ISA_VERSION, MAGIC, WRAPPING, check_cancel, decode::Tables, encode::Writer,
        io::Output, limit, names, relocation::Relocation, require, types::Pool,
    },
};
use blake3::Hasher;
use kagari_base::cancellation::CancellationToken;
use kagari_types::arithmetic::OverflowPolicy;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    mem,
};

enum Extras<'a> {
    All,
    Digest(Option<&'a Reload>),
}

struct Graph<'c> {
    header: Header,
    pool: Pool,
    role: Role,
    records: Vec<(Subject, Vec<u8>)>,
    function_keys: Vec<Vec<u8>>,
    extras: Vec<u8>,
    cancel: &'c CancellationToken,
}

impl<'c> Graph<'c> {
    fn build(
        program: &CompactProgram,
        delivery: Delivery<'_>,
        extras: Extras<'_>,
        cancel: &'c CancellationToken,
    ) -> Result<Self, Error> {
        check_cancel(cancel)?;
        limit(program.modules.len(), COUNT, "module count")?;
        limit(program.functions.len(), COUNT, "function count")?;
        require(
            program.root.index() < program.modules.len(),
            "root module index",
        )?;
        let root = delivery.root_id(program);
        let mut pool = Pool::new(&program.modules, cancel)?;
        pool.string(root.as_str())?;
        let mut packages = vec![Package {
            id: root.clone(),
            supply: Supply::Local,
        }];
        let mut package_ids = HashMap::from([(root.clone(), 0)]);
        // Only a platform build assigns a new product name to the root.
        // A delivery change must not move a business module between packages.
        let standalone = !matches!(delivery, Delivery::Application);
        let origin = program.modules[program.root.index()].package();
        let deps = program
            .modules
            .iter()
            .map(|m| m.package())
            .filter(|&id| id != origin)
            .collect::<BTreeSet<_>>();
        require(
            !matches!(delivery, Delivery::Platform(_)) || deps.is_empty(),
            "platform image cannot import a business package",
        )?;
        for id in deps {
            package_ids.insert(id.clone(), packages.len());
            let supply = if standalone {
                Supply::Companion([0; 32])
            } else {
                Supply::Local
            };
            packages.push(Package {
                id: id.clone(),
                supply,
            });
        }
        let mut modules = vec![];
        let mut functions = vec![];
        let mut records = vec![];
        let mut function_keys = vec![];
        for (i, module) in program.modules.iter().enumerate() {
            check_cancel(cancel)?;
            let package = package_ids.get(module.package()).copied().unwrap_or(0);
            // F4 cannot represent a local realization in a companion or
            // under a binding namespace that also names a directory package.
            if module.realization_of.is_some() {
                require(
                    package == 0 && !package_ids.contains_key(module.identity.package()),
                    "conflicting local realization package",
                )?;
            }
            let mut location = Location::default();
            let bytes = Writer::new(&mut pool, Relocation::local(&mut location.maps), cancel)
                .module(module)?;
            modules.push(ModuleEntry {
                package,
                dependencies: module.dependencies.clone(),
                location,
            });
            records.push((Subject::Module(i), bytes));
        }
        for (i, body) in program.functions.iter().enumerate() {
            check_cancel(cancel)?;
            let mut key = Writer::new(&mut pool, Relocation::global(), cancel);
            key.entry(&body.identity, body.access)?;
            function_keys.push(key.out.bytes);
            let mut location = Location::default();
            let bytes =
                Writer::new(&mut pool, Relocation::local(&mut location.maps), cancel).body(body)?;
            functions.push(FunctionEntry {
                identity: body.identity.clone(),
                access: body.access,
                location,
            });
            records.push((Subject::Body(i), bytes));
        }
        let mut sections = Writer::new(&mut pool, Relocation::global(), cancel);
        match extras {
            Extras::All => sections.sections(program)?,
            Extras::Digest(Some(reload)) => {
                sections.out.count(1)?;
                sections.publication(reload)?;
            }
            Extras::Digest(None) => sections.out.count(0)?,
        }
        let extras = sections.out.bytes;
        let tables = Tables {
            strings: pool.strings.clone(),
            types: pool.values.clone(),
            modules: program.modules.iter().map(|m| m.identity.clone()).collect(),
            functions: functions.len(),
        };
        let header = Header {
            root: program.root,
            overflow: program.overflow,
            modules,
            functions,
            packages,
            tables,
            entry: program.entry,
        };
        for (_, location) in header.records() {
            location.validate(&header.tables)?;
        }
        Ok(Self {
            header,
            pool,
            role: match delivery {
                Delivery::Application => Role::Application,
                Delivery::Package => Role::Root,
                Delivery::Platform(_) => Role::Platform,
            },
            records,
            function_keys,
            extras,
            cancel,
        })
    }

    fn approved<'a>(
        &self,
        delivery: Delivery<'_>,
        catalog: &'a Catalog<'_>,
    ) -> Result<HashMap<Subject, (&'a Platform<'a>, usize)>, Error> {
        let mut groups = HashMap::<_, Vec<_>>::new();
        // An application package can have the same name as an installed
        // product. In that case emit locally instead of creating duplicate Ps.
        let local: HashSet<_> = self
            .header
            .packages
            .iter()
            .map(|p| p.id.as_str())
            .chain(
                self.header
                    .tables
                    .modules
                    .iter()
                    .map(|m| m.package().as_str()),
            )
            .collect();
        for (subject, _) in &self.records {
            check_cancel(self.cancel)?;
            let owner = self.header.owner(*subject);
            if let Some(group) = delivery.supplier(owner)
                && !local.contains(group)
            {
                groups.entry(group).or_default().push(*subject);
            }
        }
        let records = Records::new(
            &self.header,
            self.records
                .iter()
                .map(|(_, bytes)| bytes.as_slice())
                .collect(),
        );
        let mut selected = HashMap::new();
        for (group, items) in groups {
            let Some(platform) = catalog.platform(group, self.cancel)? else {
                continue;
            };
            let roots = items
                .into_iter()
                .filter_map(|id| Some((id, platform.candidate(&self.header, id)?)))
                .collect::<Vec<_>>();
            let rejected = records.rejected(platform, catalog, &roots, false, self.cancel)?;
            for (id, ordinal) in roots {
                if !rejected.contains(&id) {
                    selected.insert(id, (platform, ordinal));
                }
            }
        }
        Ok(selected)
    }

    fn partition(
        &mut self,
        delivery: Delivery<'_>,
        catalog: &Catalog<'_>,
    ) -> Result<Vec<Vec<u8>>, Error> {
        let mut outputs: Vec<_> = self
            .header
            .packages
            .iter()
            .map(|_| Output::new(self.cancel))
            .collect();
        let mut ordinals = vec![0; outputs.len()];
        let mut sources = HashMap::new();
        let approved = self.approved(delivery, catalog)?;
        for (subject, data) in mem::take(&mut self.records) {
            check_cancel(self.cancel)?;
            let owner = self.header.owner(subject);
            let index = self.pool.module(owner)? as usize;
            let package = self.header.modules[index].package;
            if let Some(&(platform, ordinal)) = approved.get(&subject) {
                let group = platform.directory.id.as_str();
                let supplier = *sources.entry(group.to_owned()).or_insert_with(|| {
                    let index = self.header.packages.len();
                    self.header.packages.push(Package {
                        id: platform.directory.id.clone(),
                        supply: Supply::Platform(platform.directory.key),
                    });
                    index
                });
                let location = self.header.location_mut(subject);
                location.supplier = supplier;
                location.ordinal = ordinal;
                continue;
            }
            let physical = if matches!(self.header.packages[package].supply, Supply::Local) {
                0
            } else {
                package
            };
            let location = self.header.location_mut(subject);
            location.supplier = package;
            location.ordinal = ordinals[physical];
            ordinals[physical] += 1;
            let out = &mut outputs[physical];
            out.blob(&data)?;
        }
        for (package, out) in self.header.packages.iter_mut().zip(&outputs) {
            if let Supply::Companion(key) = &mut package.supply {
                *key = digest(&out.bytes, self.cancel)?;
            }
        }
        Ok(outputs.into_iter().map(|out| out.bytes).collect())
    }

    fn manifest(&mut self) -> Result<Vec<u8>, Error> {
        let header = &self.header;
        let mut rows = Output::new(self.cancel);
        let declared: HashSet<_> = header.packages.iter().map(|p| p.id.as_str()).collect();
        rows.count(header.modules.len())?;
        for (i, (owner, entry)) in header
            .tables
            .modules
            .iter()
            .zip(&header.modules)
            .enumerate()
        {
            rows.index(entry.package)?;
            let group = &header.packages[entry.package].id;
            let name = names::module_name(
                owner,
                group.as_str(),
                self.role
                    .realizations(entry.package, i, header.root.index())
                    .then_some(&declared),
            );
            rows.u(self.pool.string(&name)?)?;
            rows.count(entry.dependencies.len())?;
            for dep in &entry.dependencies {
                rows.index(dep.index())?;
            }
            location(&mut rows, &entry.location)?;
        }
        rows.count(header.functions.len())?;
        for (key, function) in self.function_keys.iter().zip(&header.functions) {
            rows.bytes(key)?;
            location(&mut rows, &function.location)?;
        }
        rows.flag(header.entry.is_some())?;
        if let Some(entry) = header.entry {
            rows.index(entry.index())?;
        }
        rows.bytes(&self.extras)?;
        let mut packages = Output::new(self.cancel);
        packages.count(header.packages.len())?;
        for package in &header.packages {
            packages.u(self.pool.string(package.id.as_str())?)?;
            match &package.supply {
                Supply::Local => packages.b(0)?,
                Supply::Companion(key) => {
                    packages.b(1)?;
                    packages.bytes(key)?;
                }
                Supply::Platform(key) => {
                    packages.b(2)?;
                    packages.bytes(key)?;
                }
            }
        }
        let mut out = Output::new(self.cancel);
        let policy = if header.overflow == OverflowPolicy::Wrapping {
            WRAPPING
        } else {
            0
        };
        let root =
            u32::try_from(header.root.index()).map_err(|_| Error::Limit("root module index"))?;
        limit(root as usize, (WRAPPING - 1) as usize, "root module index")?;
        out.w(root | policy)?;
        out.strings(&self.pool.strings)?;
        out.bytes(&packages.bytes)?;
        self.pool.write_types(&mut out)?;
        out.bytes(&rows.bytes)?;
        Ok(out.bytes)
    }
}

fn location(out: &mut Output<'_>, record: &Location) -> Result<(), Error> {
    out.index(record.supplier)?;
    out.index(record.ordinal)?;
    record.maps.write(out)
}

/// Canonical uncompressed graph with local entries and no optional sections.
pub(in crate::wire) fn fingerprint(
    program: &CompactProgram,
    cancel: &CancellationToken,
) -> Result<u64, Error> {
    let hash = canonical(program, None, "kagari compact executable", cancel)?;
    Ok(u64::from_le_bytes(hash[..8].try_into().unwrap()))
}

/// P2 and the executable fingerprint share the same local record ordering.
pub(in crate::wire) fn canonical(
    program: &CompactProgram,
    publication: Option<&Reload>,
    context: &str,
    cancel: &CancellationToken,
) -> Result<[u8; 32], Error> {
    let mut graph = Graph::build(
        program,
        Delivery::Application,
        Extras::Digest(publication),
        cancel,
    )?;
    for (ordinal, (subject, _)) in graph.records.iter().enumerate() {
        let owner = graph.header.owner(*subject);
        let index = graph.pool.module(owner)? as usize;
        let package = graph.header.modules[index].package;
        let location = graph.header.location_mut(*subject);
        location.supplier = package;
        location.ordinal = ordinal;
    }
    let manifest = graph.manifest()?;
    let mut hash = Hasher::new_derive_key(context);
    hash.update(&MAGIC);
    hash.update(&ISA_VERSION.to_le_bytes());
    for chunk in manifest.chunks(64 * 1024) {
        check_cancel(cancel)?;
        hash.update(chunk);
    }
    let mut prefix = Output::new(cancel);
    for (_, bytes) in &graph.records {
        check_cancel(cancel)?;
        prefix.bytes.clear();
        prefix.index(bytes.len())?;
        hash.update(&prefix.bytes);
        for chunk in bytes.chunks(64 * 1024) {
            check_cancel(cancel)?;
            hash.update(chunk);
        }
    }
    Ok(hash.finalize().into())
}

pub(super) fn encode(
    program: &CompactProgram,
    delivery: Delivery<'_>,
    catalog: &Catalog<'_>,
    cancel: &CancellationToken,
) -> Result<Vec<OutputFile>, Error> {
    let role = match delivery {
        Delivery::Package => Role::Root,
        Delivery::Application => {
            check_application(program)?;
            Role::Application
        }
        Delivery::Platform(_) => Role::Platform,
    };
    let mut graph = Graph::build(program, delivery, Extras::All, cancel)?;
    let pools = graph.partition(delivery, catalog)?;
    let bytes = graph.manifest()?;
    let manifest = manifest::pack(&bytes, cancel)?;
    let mut files = vec![];
    for (i, (package, pool)) in graph.header.packages.iter().zip(pools).enumerate() {
        if i != 0 && matches!(package.supply, Supply::Local) {
            continue;
        }
        let (kind, graph) = if i == 0 {
            (role, manifest.as_slice())
        } else {
            (Role::Library, &[][..])
        };
        let key = match package.supply {
            Supply::Companion(key) => key,
            _ => digest(&pool, cancel)?,
        };
        files.push(OutputFile {
            id: package.id.as_str().to_owned(),
            bytes: directory::write(kind, &package.id, graph, &pool, key, cancel)?,
        });
    }
    Ok(files)
}
