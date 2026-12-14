//! Resolve typed graph slots against exact, immutable supplier directories.
//! Forward references are legal. Validate all owners after relocation.

use super::{
    Catalog, Delivery, Directory, IntrinsicChecks, Linked, Role, Suppliers, check_application,
    check_cancel,
    directory::Section,
    manifest,
    relocate::{Imports, Relocation},
};
use crate::{
    program::CompactProgram,
    wire::{
        Error, Header, MAGIC, MAX_FILE_BYTES,
        bounds::{function_metadata, limit, require},
        contract_definitions, decode_header, definitions_for, function,
        io::Input,
        module,
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use kagari_exec::{
    decode_limits::MAX_TABLE_RECORDS, exec_types::wire::module::ModuleContractRecord,
};
use std::{
    collections::{BTreeMap, HashSet},
    slice,
};

struct Source<'a> {
    directory: &'a Directory<'a>,
    used: usize,
    bytes: usize,
}

impl<'a> Source<'a> {
    fn new(directory: &'a Directory<'a>) -> Self {
        Self {
            directory,
            used: 0,
            bytes: 0,
        }
    }

    fn next(&mut self, ordinal: Option<u32>) -> Result<(&'a Section, &'a [u8]), Error> {
        let index = ordinal.map_or(self.used, |i| i as usize);
        let section = self
            .directory
            .entries
            .get(index)
            .ok_or(Error::Invalid("missing local record"))?;
        let data = self.directory.bytes(section);
        self.used += 1;
        self.bytes = self
            .bytes
            .checked_add(data.len())
            .ok_or(Error::Limit("expanded record bytes"))?;
        Ok((section, data))
    }
}

struct Reader<'a, 'c> {
    catalog: &'a Catalog<'c>,
    local: Source<'a>,
    packages: &'a BTreeMap<PackageId, Directory<'a>>,
    sources: Vec<Source<'a>>,
    seen: HashSet<&'a PackageId>,
    keys: HashSet<&'a [u8; 32]>,
    remaining: usize,
    checks: IntrinsicChecks,
}

struct Record<'a> {
    supplier: Option<&'a PackageId>,
    section: &'a Section,
    data: &'a [u8],
}

impl<'a> Record<'a> {
    fn input<'c>(&self, tag: u8, cancel: &'c CancellationToken) -> Result<Input<'a, 'c>, Error> {
        let mut input = Input::packed(self.data, cancel);
        require(input.record::<u8>()? == tag, "invalid section kind")?;
        Ok(input)
    }

    fn finish(
        &self,
        input: Input<'_, '_>,
        canonical: impl FnOnce() -> Result<bool, Error>,
    ) -> Result<(), Error> {
        require(input.bytes.is_empty(), "trailing local data")?;
        if self.section.canonical.get().is_none() {
            require(canonical()?, "noncanonical local definitions")?;
            check_cancel(input.cancel)?;
            self.section.canonical.get_or_init(|| ());
        }
        Ok(())
    }
}

impl<'a> Reader<'a, '_> {
    fn read(&mut self, input: &mut Input<'_, '_>) -> Result<Record<'a>, Error> {
        let index = input.record::<u32>()? as usize;
        let ((section, data), supplier) = if index == 0 {
            (self.local.next(None)?, None)
        } else {
            if index == self.sources.len() + 1 {
                let id: PackageId = input.record()?;
                let key = input.bytes(32)?;
                let candidate = if id.as_str().starts_with("source-package:") {
                    self.packages.get(&id)
                } else {
                    self.catalog.directory(id.as_str(), input.cancel)?
                };
                let dir = candidate.filter(|d| d.key == key).ok_or_else(|| {
                    Error::Dependency(format!(
                        "{} requires matching records from {id}",
                        self.local.directory.id
                    ))
                })?;
                require(self.seen.insert(&dir.id), "duplicate record supplier")?;
                self.sources.push(Source::new(dir));
            }
            let source = self
                .sources
                .get_mut(index - 1)
                .ok_or(Error::Invalid("noncanonical supplier index"))?;
            let ordinal = if source.directory.role == Role::Platform {
                Some(input.record()?)
            } else {
                None
            };
            (source.next(ordinal)?, Some(&source.directory.id))
        };
        self.remaining = self
            .remaining
            .checked_sub(data.len())
            .ok_or(Error::Limit("expanded record bytes"))?;
        require(self.keys.insert(&section.key), "duplicate local record")?;
        Ok(Record {
            section,
            supplier,
            data,
        })
    }

    fn summary(&self, bytes: usize) -> Result<Vec<String>, Error> {
        let root = self.local.directory;
        require(
            self.local.used == root.entries.len()
                && self.packages.keys().all(|id| self.seen.contains(id)),
            "unreferenced dependency or record",
        )?;
        let mut summary = vec![format!(
            "delivery: {:?}, payload bytes: {}, manifest bytes: {}",
            root.role.kind(),
            bytes,
            root.graph.len()
        )];
        for source in &self.sources {
            let kind = if source.directory.role == Role::Library {
                require(
                    source.used == source.directory.entries.len(),
                    "unreferenced dependency or record",
                )?;
                "dependency"
            } else {
                "platform"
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

fn references(input: &mut Input<'_, '_>, max: usize) -> Result<Vec<u32>, Error> {
    let count = input.record::<u32>()? as usize;
    limit(count, max, "record imports")?;
    let mut seen = HashSet::new();
    let mut slots = Vec::new();
    for _ in 0..count {
        let slot = input.record::<u32>()?;
        require((slot as usize) < max, "unresolved symbolic import")?;
        require(seen.insert(slot), "duplicate symbolic import")?;
        slots.push(slot);
    }
    Ok(slots)
}

fn imports(input: &mut Input<'_, '_>, modules: usize, functions: usize) -> Result<Imports, Error> {
    Ok(Imports {
        modules: references(input, modules)?,
        functions: references(input, functions)?,
        files: references(input, MAX_TABLE_RECORDS)?,
    })
}

fn assemble(
    header: Header,
    reader: &mut Reader<'_, '_>,
    input: &mut Input<'_, '_>,
    delivery: Delivery<'_>,
) -> Result<CompactProgram, Error> {
    let cancel = input.cancel;
    let Header {
        overflow,
        root,
        mut bounds,
        exports,
        source_manifest,
        update_evidence,
        table,
        ..
    } = header;
    let mut program = CompactProgram {
        overflow,
        root,
        modules: Vec::new(),
        functions: Vec::new(),
        exports,
        source_manifest,
        update_evidence,
    };
    require(
        definitions_for(Some(&program), &[], &[], cancel)?.table == table,
        "noncanonical link header",
    )?;
    let mut records = Vec::new();
    for _ in 0..bounds.modules {
        let intrinsic = reader.read(input)?;
        let mut data = intrinsic.input(0, cancel)?;
        let table = data.definitions()?;
        let owner: ModuleIdentity = data.record()?;
        let contract = data
            .record::<ModuleContractRecord>()?
            .decode(&table.decode()?, cancel)?;
        intrinsic.finish(data, || {
            Ok(contract_definitions(&contract, cancel)?.table == table)
        })?;
        let seal = intrinsic
            .supplier
            .filter(|id| !id.as_str().starts_with("source-package:"))
            .map(|_| {
                intrinsic
                    .section
                    .verified
                    .get_or_init(Default::default)
                    .clone()
            });
        reader.checks.0.push(seal);
        records.push(intrinsic);

        let record = reader.read(input)?;
        let mut data = record.input(1, cancel)?;
        let table = data.definitions()?;
        let mut value =
            module::decode_with_contract(&table.decode()?, &mut data, &mut bounds, Some(contract))?;
        require(value.identity == owner, "module contract owner")?;
        record.finish(data, || {
            Ok(definitions_for(None, slice::from_ref(&value), &[], cancel)?.table == table)
        })?;
        let imports = imports(input, bounds.modules, bounds.functions)?;
        Relocation::resolve(&imports).module(&mut value, cancel)?;
        bounds.module(&value, cancel)?;
        program.modules.push(value);
        records.push(record);
    }
    for _ in 0..bounds.functions {
        let record = reader.read(input)?;
        let mut data = record.input(2, cancel)?;
        let table = data.definitions()?;
        let mut value = function::decode_local(&table.decode()?, &mut data, &mut bounds)?;
        record.finish(data, || {
            Ok(definitions_for(None, &[], slice::from_ref(&value), cancel)?.table == table)
        })?;
        let imports = imports(input, bounds.modules, bounds.functions)?;
        Relocation::resolve(&imports).body(&mut value, cancel)?;
        function_metadata(&value, program.source_manifest.as_ref(), cancel)?;
        program.functions.push(value);
        records.push(record);
    }
    if !input.bytes.is_empty() {
        return Err(Error::TrailingBytes);
    }
    let suppliers = Suppliers::new(&program, delivery, reader.catalog);
    let owners = program
        .modules
        .iter()
        .flat_map(|m| [&m.identity, &m.identity])
        .chain(
            program
                .functions
                .iter()
                .map(|f| f.identity.declaration.module()),
        );
    for (owner, record) in owners.zip(records) {
        check_cancel(cancel)?;
        let expected = if let Some(id) = delivery.external(owner, &reader.local.directory.id) {
            Some(id.clone())
        } else {
            suppliers
                .platform(owner, &record.section.key, record.data, cancel)?
                .map(|(id, _)| id)
        };
        require(
            record.supplier == expected.as_ref(),
            "incorrect record supplier",
        )?;
    }
    bounds.identities(&program, cancel)?;
    Ok(program)
}

pub(super) fn decode(
    bytes: &[u8],
    deps: &[&[u8]],
    catalog: &Catalog<'_>,
    cancel: &CancellationToken,
) -> Result<Linked, Error> {
    let mut remaining = MAX_FILE_BYTES;
    let root = Directory::parse(bytes, cancel, &mut remaining)?;
    let delivery = match root.role {
        Role::Library => {
            return Err(Error::Dependency(format!(
                "{} is a dependency package, expected a root",
                root.id
            )));
        }
        Role::Application => Delivery::Application,
        Role::Platform => Delivery::Platform(root.id.as_str()),
        Role::Root => Delivery::Package,
    };
    require(
        root.role == Role::Root || deps.is_empty(),
        "only a package accepts dependencies",
    )?;
    let mut packages = BTreeMap::new();
    for dep in deps {
        let package = Directory::parse(dep, cancel, &mut remaining)?;
        require(
            package.role == Role::Library && package.id != root.id,
            "invalid dependency package",
        )?;
        require(
            packages.insert(package.id.clone(), package).is_none(),
            "duplicate dependency package",
        )?;
    }
    let graph = manifest::unpack(root.graph, cancel)?;
    let mut input = Input::packed(&graph[MAGIC.len()..], cancel);
    let header = decode_header(&mut input)?;
    let evidence_digest = header
        .evidence_digest
        .ok_or(Error::Invalid("missing evidence commitment"))?;
    let mut reader = Reader {
        catalog,
        local: Source::new(&root),
        packages: &packages,
        sources: Vec::new(),
        seen: HashSet::new(),
        keys: HashSet::new(),
        remaining: MAX_FILE_BYTES,
        checks: IntrinsicChecks::default(),
    };
    let program = assemble(header, &mut reader, &mut input, delivery)?;
    let summary = reader.summary(bytes.len())?;
    if root.role == Role::Application {
        check_application(&program)?;
    }
    if root.role != Role::Platform {
        require(
            program.modules[program.root.index()].identity.package() == &root.id,
            "root package identity",
        )?;
    }
    Ok(Linked {
        checks: reader.checks,
        program,
        evidence_digest,
        kind: root.role.kind(),
        provider: (root.role == Role::Platform).then(|| root.id.as_str().to_string()),
        summary,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{
        archive::{directory, emit},
        tests::product,
    };

    #[test]
    fn rehashed_pools_still_require_owner_order_and_bounded_link_slots() {
        let cancel = CancellationToken::default();
        let program = product();
        let catalog = Catalog::new(&[]);
        let files = emit::encode(&program, Delivery::Package, &catalog, &cancel).unwrap();
        let root = &files[0].bytes;
        let read = |bytes: &[u8]| decode(bytes, &[], &catalog, &cancel);
        let valid = read(root).unwrap();
        assert_eq!(
            valid.program.modules[0].dependencies,
            program.modules[0].dependencies
        );
        let mut remaining = MAX_FILE_BYTES;
        let dir = Directory::parse(root, &cancel, &mut remaining).unwrap();
        let mut sections: Vec<_> = dir.entries.iter().map(|s| dir.bytes(s).to_vec()).collect();
        let rewrite = |graph: &[u8], sections: &[Vec<u8>]| {
            let pool = directory::pool(sections, &cancel).unwrap();
            directory::write(dir.role, &dir.id, graph, &pool, &cancel).unwrap()
        };
        sections.swap(0, 2);
        assert!(matches!(
            read(&rewrite(dir.graph, &sections)),
            Err(Error::Invalid("module contract owner"))
        ));
        sections.swap(0, 2);
        let mut graph = manifest::unpack(dir.graph, &cancel).unwrap();
        let mut input = Input::packed(&graph[MAGIC.len()..], &cancel);
        decode_header(&mut input).unwrap();
        let rows = graph.len() - input.bytes.len();
        // Two local suppliers followed by one module import of slot one.
        assert_eq!(&graph[rows..rows + 4], &[0, 0, 1, 1]);
        graph[rows + 3] = 2;
        let bytes = rewrite(&manifest::pack(&graph, &cancel).unwrap(), &sections);
        assert!(matches!(
            read(&bytes),
            Err(Error::Invalid("unresolved symbolic import"))
        ));
        graph[rows] = 2;
        let bytes = rewrite(&manifest::pack(&graph, &cancel).unwrap(), &sections);
        assert!(matches!(
            read(&bytes),
            Err(Error::Invalid("noncanonical supplier index"))
        ));
    }
}
