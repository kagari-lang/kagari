//! Intern the graph once. Decide storage only after the complete record and
//! its relocation maps are known. Each local ordinal has exactly one owner.

#[cfg(test)]
mod tests;

use super::{
    Catalog, Delivery, Input, OutputFile, Platform,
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
        io::{Budget, Output, reserve},
        limit, names,
        relocation::Relocation,
        require,
        types::Pool,
    },
    word::CompactOp,
};
use blake3::Hasher;
use kagari_base::{cancellation::CancellationToken, observe};
use kagari_exec::ids::FunctionRef;
use kagari_types::arithmetic::OverflowPolicy;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    mem,
    ops::Range,
};

struct Record {
    subject: Subject,
    data: Range<usize>,
    copies: usize,
}

struct Modules {
    pool: Pool,
    packages: Vec<Package>,
    modules: Vec<ModuleEntry>,
    records: Vec<Record>,
    data: Vec<u8>,
}

struct Graph<'c> {
    header: Header,
    pool: Pool,
    role: Role,
    records: Vec<Record>,
    required: usize,
    borrowed: usize,
    data: Vec<u8>,
    keys: Vec<u8>,
    key_ends: Vec<usize>,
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
        let mut data = Output::new(cancel);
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
            let start = data.bytes.len();
            data = Writer::append(&mut pool, Relocation::local(&mut location.maps), data)
                .module(module)?;
            validate(&location, &pool, program)?;
            modules.push(ModuleEntry {
                package,
                dependencies: module.dependencies.clone(),
                location,
            });
            records.push(Record {
                subject: Subject::Module(i),
                data: start..data.bytes.len(),
                copies: mem::take(&mut pool.expansion.current),
            });
        }
        Ok(Self {
            pool,
            packages,
            modules,
            records,
            data: data.bytes,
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
        input: Input<'_>,
        delivery: Delivery<'_>,
        cancel: &'c CancellationToken,
    ) -> Result<Self, Error> {
        let program = input.program();
        let Modules {
            mut pool,
            modules,
            packages,
            mut records,
            data,
        } = Modules::build(program, delivery, cancel)?;
        let mut functions = vec![];
        let mut keys = Output::new(cancel);
        let mut key_ends = Vec::new();
        let mut data = Output {
            bytes: data,
            cancel,
        };
        reserve(&mut functions, program.functions.len())?;
        reserve(&mut key_ends, program.functions.len())?;
        reserve(&mut records, program.functions.len())?;
        for (i, body) in program.functions.iter().enumerate() {
            check_cancel(cancel)?;
            let mut key = Writer::append(&mut pool, Relocation::global(), keys);
            let owner = key.entry(&body.identity, body.access)?;
            keys = key.out;
            let copies = mem::take(&mut pool.expansion.current);
            pool.expansion.header(copies)?;
            key_ends.push(keys.bytes.len());
            let mut location = Location {
                supplier: modules[owner as usize].package,
                ..Location::default()
            };
            let start = data.bytes.len();
            data = Writer::append(&mut pool, Relocation::local(&mut location.maps), data).body(
                body,
                match input {
                    Input::Raw(_) => None,
                    Input::Verified(verified) => {
                        Some(verified.relocation_candidates(FunctionRef::new(i)))
                    }
                },
            )?;
            validate(&location, &pool, program)?;
            functions.push(FunctionEntry {
                identity: body.identity.clone(),
                access: body.access,
                location,
            });
            records.push(Record {
                subject: Subject::Body(i),
                data: start..data.bytes.len(),
                copies: mem::take(&mut pool.expansion.current),
            });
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
            required: 0,
            borrowed: 0,
            data: data.bytes,
            keys: keys.bytes,
            key_ends,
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
        for record in &self.records {
            check_cancel(self.cancel)?;
            let owner = self.header.owner(record.subject);
            if let Some(group) = delivery.supplier(owner)
                && !local.contains(group)
            {
                groups.entry(group).or_default().push(record.subject);
            }
        }
        if groups.is_empty() {
            return Ok(HashMap::new());
        }
        let records = Records::new(&self.header, |item| {
            let index = match item {
                Subject::Module(i) => i,
                Subject::Body(i) => self.header.modules.len() + i,
            };
            &self.data[self.records[index].data.clone()]
        });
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
        // The reader credits installed records only just before reading each
        // one. Later loans cannot pay for an earlier over-budget prefix.
        let mut used = 0usize;
        for Record {
            subject,
            data,
            copies,
        } in mem::take(&mut self.records)
        {
            check_cancel(self.cancel)?;
            let loan = approved.get(&subject);
            if loan.is_some() {
                self.borrowed = self.borrowed.saturating_add(data.len());
            }
            used = used
                .checked_add(copies)
                .ok_or(Error::Limit("dictionary reference expansion"))?;
            self.required = self
                .required
                .max(used.saturating_sub(Budget::allowance(self.borrowed)));
            let package = match subject {
                Subject::Module(i) => self.header.modules[i].package,
                Subject::Body(i) => self.header.functions[i].location.supplier,
            };
            if let Some(&(platform, ordinal)) = loan {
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
            out.blob(&self.data[data])?;
        }
        self.data = Vec::new();
        for (package, out) in self.header.packages.iter_mut().zip(&outputs) {
            if let Supply::Companion(key) = &mut package.supply {
                *key = digest(&out.bytes, self.cancel)?;
            }
        }
        Ok(outputs.into_iter().map(|out| out.bytes).collect())
    }

    fn manifest(&mut self, program: &CompactProgram) -> Result<Vec<u8>, Error> {
        let mut functions = Output::new(self.cancel);
        let mut start = 0;
        for (&end, function) in self.key_ends.iter().zip(&self.header.functions) {
            functions.bytes(&self.keys[start..end])?;
            start = end;
            location(&mut functions, &function.location)?;
        }
        let mut out = Output::new(self.cancel);
        Manifest {
            program,
            role: self.role,
            pool: &mut self.pool,
            modules: &self.header.modules,
            directory: &self.header.packages,
            functions,
            extras: &self.extras,
        }
        .write(|part| out.bytes(part))?;
        Ok(out.bytes)
    }
}

struct Manifest<'a> {
    program: &'a CompactProgram,
    role: Role,
    pool: &'a mut Pool,
    modules: &'a [ModuleEntry],
    directory: &'a [Package],
    functions: Output<'a>,
    extras: &'a [u8],
}

impl Manifest<'_> {
    fn write(self, mut emit: impl FnMut(&[u8]) -> Result<(), Error>) -> Result<(), Error> {
        let Self {
            program,
            role,
            pool,
            modules,
            directory,
            functions,
            extras,
        } = self;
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
            pool.expansion.header(name.len())?;
            pool.expansion.header(group.as_str().len())?;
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
        emit(&out.bytes)?;
        emit(&packages.bytes)?;
        out.bytes.clear();
        pool.write_types(&mut out)?;
        emit(&out.bytes)?;
        emit(&rows.bytes)?;
        out.bytes.clear();
        out.count(program.functions.len())?;
        emit(&out.bytes)?;
        emit(&functions.bytes)?;
        out.bytes.clear();
        out.flag(program.entry.is_some())?;
        if let Some(entry) = program.entry {
            out.index(entry.index())?;
        }
        emit(&out.bytes)?;
        emit(extras)
    }
}

fn location(out: &mut Output<'_>, record: &Location) -> Result<(), Error> {
    out.index(record.supplier)?;
    out.index(record.ordinal)?;
    record.maps.write(out)
}

/// Canonical uncompressed graph with local entries and no optional sections.
pub(in crate::wire) fn fingerprint(
    program: &VerifiedCompactProgram,
    cancel: &CancellationToken,
) -> Result<u64, Error> {
    let _stage = observe::span("archive.fingerprint");
    observe::count("archive.fingerprint_bodies", program.body_count());
    let hash = canonical(Canonical::Executable(program), cancel)?;
    Ok(u64::from_le_bytes(hash[..8].try_into().unwrap()))
}

pub(in crate::wire) enum Canonical<'a> {
    Executable(&'a VerifiedCompactProgram),
    Publication(&'a VerifiedCompactProgram),
}

/// Both domains consume the original checked words. Only publication
/// includes section 03. The manifest precedes all F5 record bytes.
pub(in crate::wire) fn canonical(
    input: Canonical<'_>,
    cancel: &CancellationToken,
) -> Result<[u8; 32], Error> {
    let (verified, publication, context) = match input {
        Canonical::Executable(verified) => (verified, None, "kagari compact executable"),
        Canonical::Publication(verified) => {
            let reload = verified
                .program()
                .reload
                .as_ref()
                .ok_or(Error::Invalid("missing publication evidence"))?;
            (verified, Some(reload), "kagari compact publication base")
        }
    };
    let program = verified.program();
    let Modules {
        mut pool,
        mut modules,
        packages,
        records,
        data,
    } = Modules::build(program, Delivery::Application, cancel)?;
    for (i, module) in modules.iter_mut().enumerate() {
        check_cancel(cancel)?;
        module.location.supplier = module.package;
        module.location.ordinal = i;
    }
    let mut functions = Output::new(cancel);
    let mut fragments = Output::new(cancel);
    let mut bodies = Vec::new();
    reserve(&mut bodies, program.functions.len())?;
    let mut edits = Vec::new();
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
        let decoded = verified.relocation_candidates(FunctionRef::new(i));
        let (next, words) =
            Writer::append(&mut pool, Relocation::local(&mut current.maps), fragments)
                .deferred_body(body, decoded, &mut edits)?;
        fragments = next;
        bodies.push(BodyParts {
            words,
            end: fragments.bytes.len(),
            edits: edits.len(),
        });
        location(&mut functions, &current)?;
    }
    let mut sections = Writer::new(&mut pool, Relocation::global(), cancel);
    sections.out.count(usize::from(publication.is_some()))?;
    if let Some(reload) = publication {
        sections.publication(reload)?;
    }
    let extras = sections.out.bytes;
    let mut hash = Hasher::new_derive_key(context);
    hash.update(&MAGIC);
    hash.update(&ISA_VERSION.to_le_bytes());
    let mut emit = |bytes: &[u8]| {
        for chunk in bytes.chunks(64 * 1024) {
            check_cancel(cancel)?;
            hash.update(chunk);
        }
        Ok(())
    };
    Manifest {
        program,
        role: Role::Application,
        pool: &mut pool,
        modules: &modules,
        directory: &packages,
        functions,
        extras: &extras,
    }
    .write(&mut emit)?;
    drop((pool, modules, packages, extras, current));
    let mut buffer = Output::new(cancel);
    for record in records {
        let bytes = &data[record.data];
        buffer.bytes.clear();
        buffer.index(bytes.len())?;
        emit(&buffer.bytes)?;
        emit(bytes)?;
    }
    drop(data);
    const WORDS: usize = 4096;
    let (mut first, mut edit) = (0, 0);
    for (part, body) in bodies.into_iter().zip(&program.functions) {
        let len = body
            .words
            .len()
            .checked_mul(4)
            .and_then(|n| n.checked_add(part.end - first))
            .ok_or(Error::Limit("word bytes"))?;
        buffer.bytes.clear();
        buffer.index(len)?;
        emit(&buffer.bytes)?;
        emit(&fragments.bytes[first..part.words])?;
        for (i, words) in body.words.chunks(WORDS).enumerate() {
            buffer.bytes.clear();
            reserve(&mut buffer.bytes, words.len() * 4)?;
            buffer
                .bytes
                .extend(words.iter().flat_map(|word| word.0.to_le_bytes()));
            while edit < part.edits && (edits[edit].0 as usize) / WORDS == i {
                let (pc, CompactOp(extension)) = edits[edit];
                let at = pc as usize % WORDS * 4;
                buffer.bytes[at..at + 4].copy_from_slice(&extension.to_le_bytes());
                edit += 1;
            }
            emit(&buffer.bytes)?;
        }
        emit(&fragments.bytes[part.words..part.end])?;
        first = part.end;
    }
    Ok(hash.finalize().into())
}

/// Boundaries into the non-word fragments and the changed F5 extensions.
/// The original instruction stream stays with the verified body.
struct BodyParts {
    words: usize,
    end: usize,
    edits: usize,
}

pub(super) fn encode(
    input: Input<'_>,
    delivery: Delivery<'_>,
    catalog: &Catalog<'_>,
    cancel: &CancellationToken,
) -> Result<(Vec<OutputFile>, bool), Error> {
    let program = input.program();
    if matches!(delivery, Delivery::Application) {
        check_application(program)?;
    }
    let stage = observe::span("archive.records");
    let mut graph = Graph::build(input, delivery, cancel)?;
    drop(stage);
    let _stage = observe::span("archive.package");
    let pools = graph.partition(delivery, catalog)?;
    let bytes = graph.manifest(program)?;
    let mut exact = false;
    if let Input::Verified(verified) = input {
        let budget = Budget::new(bytes.len());
        budget.credit(pools[0].len());
        let expansion = &graph.pool.expansion;
        budget.owned(expansion.header)?;
        for pool in &pools[1..] {
            budget.credit(pool.len());
        }
        budget.owned(graph.required)?;
        budget.credit(graph.borrowed);
        exact = verified.diagnostics_preserved()
            && !expansion.normalized
            && budget.independent().owned(expansion.optional).is_ok();
    }
    let role = graph.role;
    let packages = mem::take(&mut graph.header.packages);
    drop(graph);
    let manifest = manifest::pack(&bytes, cancel)?;
    drop(bytes);
    let mut files = vec![];
    for (i, (package, pool)) in packages.iter().zip(pools).enumerate() {
        if i != 0 && matches!(package.supply, Supply::Local) {
            continue;
        }
        let (kind, graph) = if i == 0 {
            (role, manifest.as_slice())
        } else {
            (Role::Library, &[][..])
        };
        let key = match package.supply {
            Supply::Companion(key) => {
                require(!pool.is_empty(), "unreferenced supplier")?;
                key
            }
            _ => digest(&pool, cancel)?,
        };
        reserve(&mut files, 1)?;
        files.push(OutputFile {
            id: package.id.as_str().to_owned(),
            bytes: directory::write(kind, &package.id, graph, &pool, key, cancel)?,
        });
    }
    Ok((files, exact))
}
