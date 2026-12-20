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
    verify::VerifiedCompactProgram,
    wire::{
        COUNT, Error, ISA_VERSION, MAGIC, WRAPPING, check_cancel,
        decode::Tables,
        encode::Writer,
        io::{Output, reserve},
        limit, names,
        relocation::Relocation,
        require,
        types::Pool,
    },
};
use blake3::Hasher;
use kagari_base::cancellation::CancellationToken;
use kagari_exec::ids::FunctionRef;
use kagari_types::arithmetic::OverflowPolicy;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    mem,
};

struct Modules {
    pool: Pool,
    packages: Vec<Package>,
    modules: Vec<ModuleEntry>,
    records: Vec<(Subject, Vec<u8>)>,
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

impl Modules {
    fn build(
        program: &CompactProgram,
        delivery: Delivery<'_>,
        cancel: &CancellationToken,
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
        let mut records = vec![];
        reserve(&mut modules, program.modules.len())?;
        reserve(&mut records, program.modules.len())?;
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
            validate(&location, &pool, program)?;
            modules.push(ModuleEntry {
                package,
                dependencies: module.dependencies.clone(),
                location,
            });
            records.push((Subject::Module(i), bytes));
        }
        Ok(Self {
            pool,
            packages,
            modules,
            records,
        })
    }
}

// All dictionary entries used by a record are interned before it finishes.
// Check its maps while they are still local to that record.
fn validate(location: &Location, pool: &Pool, program: &CompactProgram) -> Result<(), Error> {
    location.validate(
        pool.strings.len(),
        program.modules.len(),
        pool.values.len(),
        program.functions.len(),
    )
}

impl<'c> Graph<'c> {
    fn build(
        program: &CompactProgram,
        delivery: Delivery<'_>,
        cancel: &'c CancellationToken,
    ) -> Result<Self, Error> {
        let Modules {
            mut pool,
            modules,
            packages,
            mut records,
        } = Modules::build(program, delivery, cancel)?;
        let mut functions = vec![];
        let mut function_keys = vec![];
        reserve(&mut functions, program.functions.len())?;
        reserve(&mut function_keys, program.functions.len())?;
        reserve(&mut records, program.functions.len())?;
        for (i, body) in program.functions.iter().enumerate() {
            check_cancel(cancel)?;
            let mut key = Writer::new(&mut pool, Relocation::global(), cancel);
            key.entry(&body.identity, body.access)?;
            function_keys.push(key.out.bytes);
            let mut location = Location::default();
            let bytes = Writer::new(&mut pool, Relocation::local(&mut location.maps), cancel)
                .body(body, None)?
                .bytes;
            validate(&location, &pool, program)?;
            functions.push(FunctionEntry {
                identity: body.identity.clone(),
                access: body.access,
                location,
            });
            records.push((Subject::Body(i), bytes));
        }
        let mut sections = Writer::new(&mut pool, Relocation::global(), cancel);
        sections.sections(program)?;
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

    fn manifest(&mut self, program: &CompactProgram) -> Result<Vec<u8>, Error> {
        let mut functions = Output::new(self.cancel);
        for (key, function) in self.function_keys.iter().zip(&self.header.functions) {
            functions.bytes(key)?;
            location(&mut functions, &function.location)?;
        }
        manifest_bytes(
            program,
            self.role,
            &mut self.pool,
            &self.header.modules,
            &self.header.packages,
            functions,
            &self.extras,
        )
    }
}

fn manifest_bytes(
    program: &CompactProgram,
    role: Role,
    pool: &mut Pool,
    modules: &[ModuleEntry],
    directory: &[Package],
    functions: Output<'_>,
    extras: &[u8],
) -> Result<Vec<u8>, Error> {
    let cancel = functions.cancel;
    let mut rows = Output::new(cancel);
    let declared: HashSet<_> = directory.iter().map(|p| p.id.as_str()).collect();
    rows.count(modules.len())?;
    for (i, (owner, entry)) in program.modules.iter().zip(modules).enumerate() {
        rows.index(entry.package)?;
        let group = &directory[entry.package].id;
        let name = names::module_name(
            &owner.identity,
            group.as_str(),
            role.realizations(entry.package, i, program.root.index())
                .then_some(&declared),
        );
        rows.u(pool.string(&name)?)?;
        rows.count(entry.dependencies.len())?;
        for dep in &entry.dependencies {
            rows.index(dep.index())?;
        }
        location(&mut rows, &entry.location)?;
    }
    let mut packages = Output::new(cancel);
    packages.count(directory.len())?;
    for package in directory {
        packages.u(pool.string(package.id.as_str())?)?;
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
    let mut out = Output::new(cancel);
    let policy = if program.overflow == OverflowPolicy::Wrapping {
        WRAPPING
    } else {
        0
    };
    let root =
        u32::try_from(program.root.index()).map_err(|_| Error::Limit("root module index"))?;
    limit(root as usize, (WRAPPING - 1) as usize, "root module index")?;
    out.w(root | policy)?;
    out.strings(&pool.strings)?;
    out.bytes(&packages.bytes)?;
    pool.write_types(&mut out)?;
    out.bytes(&rows.bytes)?;
    out.count(program.functions.len())?;
    out.bytes(&functions.bytes)?;
    out.flag(program.entry.is_some())?;
    if let Some(entry) = program.entry {
        out.index(entry.index())?;
    }
    out.bytes(extras)?;
    Ok(out.bytes)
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
    let hash = canonical(Canonical::Executable(program), cancel)?;
    Ok(u64::from_le_bytes(hash[..8].try_into().unwrap()))
}

pub(in crate::wire) enum Canonical<'a> {
    Executable(&'a CompactProgram),
    Publication(&'a VerifiedCompactProgram),
}

/// P2 uses the original verified instructions and the checked 03 from
/// the same seal. Editable fingerprints still need the raw word reader.
pub(in crate::wire) fn canonical(
    input: Canonical<'_>,
    cancel: &CancellationToken,
) -> Result<[u8; 32], Error> {
    let (program, verified, publication, context) = match input {
        Canonical::Executable(program) => (program, None, None, "kagari compact executable"),
        Canonical::Publication(verified) => {
            let program = verified.program();
            let reload = program
                .reload
                .as_ref()
                .ok_or(Error::Invalid("missing publication evidence"))?;
            (
                program,
                Some(verified),
                Some(reload),
                "kagari compact publication base",
            )
        }
    };
    let Modules {
        mut pool,
        mut modules,
        packages,
        records,
    } = Modules::build(program, Delivery::Application, cancel)?;
    // P2 fixes all suppliers and ordinals up front. Emit each directory row
    // when its local maps are complete. Only the framed F5 bytes need to
    // survive until the manifest (including its final dictionaries) is hashed.
    let mut framed = Output::new(cancel);
    for (i, (module, (_, bytes))) in modules.iter_mut().zip(records).enumerate() {
        check_cancel(cancel)?;
        module.location.supplier = module.package;
        module.location.ordinal = i;
        framed.blob(&bytes)?;
    }
    let mut functions = Output::new(cancel);
    let mut record = Output::new(cancel);
    let mut current = Location::default();
    for (i, body) in program.functions.iter().enumerate() {
        check_cancel(cancel)?;
        let mut key = Writer::append(&mut pool, Relocation::global(), functions);
        let owner = key.entry(&body.identity, body.access)?;
        functions = key.out;
        current.supplier = modules[owner as usize].package;
        current.ordinal = modules
            .len()
            .checked_add(i)
            .ok_or(Error::Limit("record ordinal"))?;
        current.maps.clear();
        record.bytes.clear();
        let decoded = verified.map(|seal| seal.relocation_candidates(FunctionRef::new(i)));
        record = Writer::append(&mut pool, Relocation::local(&mut current.maps), record)
            .body(body, decoded)?;
        // P2 targets were checked at admission. All other indices come
        // directly from this pool. Editable input still needs bounds checks.
        if verified.is_none() {
            validate(&current, &pool, program)?;
        }
        location(&mut functions, &current)?;
        framed.blob(&record.bytes)?;
    }
    let mut sections = Writer::new(&mut pool, Relocation::global(), cancel);
    sections.out.count(usize::from(publication.is_some()))?;
    if let Some(reload) = publication {
        sections.publication(reload)?;
    }
    let extras = sections.out.bytes;
    let manifest = manifest_bytes(
        program,
        Role::Application,
        &mut pool,
        &modules,
        &packages,
        functions,
        &extras,
    )?;
    let mut hash = Hasher::new_derive_key(context);
    hash.update(&MAGIC);
    hash.update(&ISA_VERSION.to_le_bytes());
    for bytes in [manifest, framed.bytes] {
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
    let mut graph = Graph::build(program, delivery, cancel)?;
    let pools = graph.partition(delivery, catalog)?;
    let bytes = graph.manifest(program)?;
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
