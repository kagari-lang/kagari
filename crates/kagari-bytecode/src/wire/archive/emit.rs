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
    program::CompactProgram,
    wire::{
        Error, ISA_VERSION, MAGIC, MAX_FILE_BYTES, WRAPPING, check_cancel,
        decode::Tables,
        encode::Writer,
        io::{Budget, Output, length_bytes},
        limit, names,
        relocation::Relocation,
        require,
        types::Pool,
    },
};
use blake3::Hasher;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::decode_limits::{MAX_FUNCTIONS, MAX_MODULES};
use kagari_types::arithmetic::OverflowPolicy;
use std::collections::{BTreeSet, HashMap, HashSet};

struct Graph<'c> {
    header: Header,
    pool: Pool,
    role: Role,
    records: Vec<(Subject, Vec<u8>)>,
    function_keys: Vec<Vec<u8>>,
    extras: Vec<u8>,
    cancel: &'c CancellationToken,
    budget: Budget,
}

impl<'c> Graph<'c> {
    fn build(
        program: &CompactProgram,
        delivery: Delivery<'_>,
        extras: bool,
        cancel: &'c CancellationToken,
    ) -> Result<Self, Error> {
        check_cancel(cancel)?;
        limit(program.modules.len(), MAX_MODULES, "module count")?;
        limit(program.functions.len(), MAX_FUNCTIONS, "function count")?;
        require(
            program.root.index() < program.modules.len(),
            "root module index",
        )?;
        let root = delivery.root_id(program);
        let mut pool = Pool::new(program)?;
        pool.string(root.as_str())?;
        let budget = Budget::default();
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
        let mut remaining = MAX_FILE_BYTES;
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
            let bytes = Writer::new(
                &mut pool,
                Relocation::local(&mut location.maps),
                cancel,
                &budget,
            )
            .module(module)?;
            remaining = remaining
                .checked_sub(bytes.len())
                .ok_or(Error::Limit("record bytes"))?;
            modules.push(ModuleEntry {
                package,
                dependencies: module.dependencies.clone(),
                location,
            });
            records.push((Subject::Module(i), bytes));
        }
        for (i, body) in program.functions.iter().enumerate() {
            check_cancel(cancel)?;
            let mut key = Writer::new(&mut pool, Relocation::global(), cancel, &budget);
            key.entry(&body.identity, body.access)?;
            function_keys.push(key.out.bytes);
            let mut location = Location::default();
            let bytes = Writer::new(
                &mut pool,
                Relocation::local(&mut location.maps),
                cancel,
                &budget,
            )
            .body(body)?;
            remaining = remaining
                .checked_sub(bytes.len())
                .ok_or(Error::Limit("record bytes"))?;
            functions.push(FunctionEntry {
                identity: body.identity.clone(),
                access: body.access,
                location,
            });
            records.push((Subject::Body(i), bytes));
        }
        let mut sections = Writer::new(&mut pool, Relocation::global(), cancel, &budget);
        if extras {
            sections.sections(program)?;
        } else {
            sections.out.count(0)?;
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
            budget,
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
            let rejected = records.rejected(platform, catalog, &roots, self.cancel)?;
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
            .map(|_| Output::new(self.cancel, &self.budget))
            .collect();
        let mut ordinals = vec![0; outputs.len()];
        let mut sources = HashMap::new();
        let approved = self.approved(delivery, catalog)?;
        let mut remaining = MAX_FILE_BYTES;
        for (subject, data) in &self.records {
            check_cancel(self.cancel)?;
            let owner = self.header.owner(*subject);
            let index = self.pool.module(owner)? as usize;
            let package = self.header.modules[index].package;
            if let Some(&(platform, ordinal)) = approved.get(subject) {
                let group = platform.directory.id.as_str();
                let supplier = *sources.entry(group.to_owned()).or_insert_with(|| {
                    let index = self.header.packages.len();
                    self.header.packages.push(Package {
                        id: platform.directory.id.clone(),
                        supply: Supply::Platform(platform.directory.key),
                    });
                    index
                });
                let location = self.header.location_mut(*subject);
                location.supplier = supplier;
                location.ordinal = ordinal;
                continue;
            }
            let physical = if matches!(self.header.packages[package].supply, Supply::Local) {
                0
            } else {
                package
            };
            let location = self.header.location_mut(*subject);
            location.supplier = package;
            location.ordinal = ordinals[physical];
            ordinals[physical] += 1;
            let out = &mut outputs[physical];
            let start = out.bytes.len();
            out.blob(data)?;
            remaining = remaining
                .checked_sub(out.bytes.len() - start)
                .ok_or(Error::Limit("record pools"))?;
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
        let mut rows = Output::new(self.cancel, &self.budget);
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
        let mut packages = Output::new(self.cancel, &self.budget);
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
        let mut out = Output::new(self.cancel, &self.budget);
        let policy = if header.overflow == OverflowPolicy::Wrapping {
            WRAPPING
        } else {
            0
        };
        out.w(header.root.index() as u32 | policy)?;
        out.count(self.pool.strings.len())?;
        for value in &self.pool.strings {
            out.blob(value.as_bytes())?;
        }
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
    let mut graph = Graph::build(program, Delivery::Application, false, cancel)?;
    for (ordinal, (subject, _)) in graph.records.iter().enumerate() {
        let owner = graph.header.owner(*subject);
        let index = graph.pool.module(owner)? as usize;
        let package = graph.header.modules[index].package;
        let location = graph.header.location_mut(*subject);
        location.supplier = package;
        location.ordinal = ordinal;
    }
    let manifest = graph.manifest()?;
    let mut hash = Hasher::new_derive_key("kagari compact executable");
    hash.update(&MAGIC);
    hash.update(&ISA_VERSION.to_le_bytes());
    hash.update(&manifest);
    let mut length = manifest.len();
    for (_, bytes) in &graph.records {
        check_cancel(cancel)?;
        let mut record = Output::new(cancel, &graph.budget);
        record.blob(bytes)?;
        length = length.saturating_add(record.bytes.len());
        hash.update(&record.bytes);
    }
    limit(length, MAX_FILE_BYTES, "executable size")?;
    Ok(u64::from_le_bytes(
        hash.finalize().as_bytes()[..8].try_into().unwrap(),
    ))
}

pub(super) fn encode(
    program: &CompactProgram,
    delivery: Delivery<'_>,
    catalog: &Catalog<'_>,
    attachment: usize,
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
    let mut graph = Graph::build(program, delivery, true, cancel)?;
    let pools = graph.partition(delivery, catalog)?;
    let bytes = graph.manifest()?;
    // F7 charges every referenced record, including a borrowed platform
    // record and the length field preceding its tag.
    let size = graph
        .records
        .iter()
        .fold(bytes.len().saturating_add(attachment), |n, (_, data)| {
            n.saturating_add(length_bytes(data.len()))
                .saturating_add(data.len())
        });
    limit(size, MAX_FILE_BYTES, "expanded delivery")?;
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
        files.push(OutputFile {
            id: package.id.as_str().to_owned(),
            bytes: directory::write(kind, &package.id, graph, &pool, cancel)?,
        });
    }
    Ok(files)
}
