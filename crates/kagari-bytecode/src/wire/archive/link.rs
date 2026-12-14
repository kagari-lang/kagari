//! Collect all symbolic definitions before resolving imports. Cycles between
//! modules are legal. Every supplied section must participate exactly once.

use super::{
    Catalog, Delivery, Digest, Directory, Linked, Role, Suppliers, check_application, check_cancel,
    directory::SectionKind,
    emit, manifest,
    relocate::{Imports, Relocation},
};
use crate::program::CompactProgram;
use crate::wire::{
    Error, Header, MAGIC, MAX_FILE_BYTES,
    bounds::{function_metadata, limit, require},
    decode_header, function,
    io::Input,
    module,
};
use kagari_base::{cancellation::CancellationToken, identity::PackageId};
use kagari_exec::decode_limits::{MAX_FUNCTIONS, MAX_MODULES, MAX_TABLE_RECORDS};
use std::collections::{BTreeMap, HashMap, HashSet};

struct Admission<'a, 'b> {
    catalog: &'a Catalog<'b>,
    delivery: Delivery<'a>,
    root: &'a PackageId,
}

struct Record<'a> {
    supplier: Option<PackageId>,
    key: Digest,
    data: &'a [u8],
    modules: &'a [u8],
    functions: &'a [u8],
    files: &'a [u8],
}

type Slots = HashMap<Digest, u32>;

impl Record<'_> {
    fn validate(
        &self,
        admission: &Admission<'_, '_>,
        kind: SectionKind,
        cancel: &CancellationToken,
        encode: impl FnOnce() -> Result<Vec<u8>, Error>,
    ) -> Result<(), Error> {
        let seal = if let Some(group) = self.supplier.as_ref() {
            admission
                .catalog
                .lookup(group.as_str(), &self.key, cancel)?
                .filter(|section| section.bytes == self.data)
                .map(|section| &section.kind)
        } else {
            None
        };
        if let Some(previous) = seal.and_then(|value| value.get()) {
            return require(*previous == kind, "invalid section kind");
        }
        require(encode()? == self.data, "noncanonical local record")?;
        if let Some(seal) = seal {
            require(
                *seal.get_or_init(|| kind) == kind,
                "conflicting section kind",
            )?;
        }
        Ok(())
    }

    fn imports(
        &self,
        modules: &Slots,
        functions: &Slots,
        cancel: &CancellationToken,
    ) -> Result<Imports, Error> {
        let resolve = |bytes: &[u8], slots: &Slots| {
            let mut seen = HashSet::new();
            bytes
                .as_chunks::<32>()
                .0
                .iter()
                .map(|key| {
                    check_cancel(cancel)?;
                    require(seen.insert(key), "duplicate symbolic import")?;
                    slots
                        .get(key)
                        .copied()
                        .ok_or(Error::Invalid("unresolved symbolic import"))
                })
                .collect::<Result<_, _>>()
        };
        let mut files = Vec::new();
        let mut unique = HashSet::new();
        for chunk in self.files.as_chunks::<4>().0 {
            check_cancel(cancel)?;
            let file = u32::from_le_bytes(*chunk);
            require(unique.insert(file), "duplicate source import")?;
            files.push(file);
        }
        Ok(Imports {
            modules: resolve(self.modules, modules)?,
            functions: resolve(self.functions, functions)?,
            files,
        })
    }
}

fn references<'a>(input: &mut Input<'a, '_>, width: usize, max: usize) -> Result<&'a [u8], Error> {
    let count = input.record::<u32>()? as usize;
    limit(count, max, "record imports")?;
    input.bytes(count * width)
}

fn assemble(
    header: Header,
    admission: &Admission<'_, '_>,
    records: Vec<Record<'_>>,
    modules: &Slots,
    functions: &Slots,
    cancel: &CancellationToken,
) -> Result<CompactProgram, Error> {
    let Header {
        root,
        mut bounds,
        exports,
        source_manifest,
        update_evidence,
        ..
    } = header;
    let mut program = CompactProgram {
        root,
        modules: Vec::new(),
        functions: Vec::new(),
        exports,
        source_manifest,
        update_evidence,
    };
    for (index, record) in records.iter().enumerate() {
        check_cancel(cancel)?;
        let mut input = Input::new(record.data, cancel);
        let definitions = input.definitions()?.decode()?;
        let imports = record.imports(modules, functions, cancel)?;
        let relocation = Relocation::resolve(&imports);
        if index < bounds.modules {
            let mut value = module::decode(&definitions, &mut input, &mut bounds)?;
            record.validate(admission, SectionKind::Module, cancel, || {
                Ok(emit::local_module(&value, cancel)?.bytes)
            })?;
            relocation.module(&mut value, cancel)?;
            bounds.module(&value, cancel)?;
            program.modules.push(value);
        } else {
            let mut value = function::decode_local(&definitions, &mut input, &mut bounds)?;
            record.validate(admission, SectionKind::Function, cancel, || {
                Ok(emit::local_function(&value, cancel)?.bytes)
            })?;
            relocation.body(&mut value, cancel)?;
            function_metadata(&value, program.source_manifest.as_ref(), cancel)?;
            program.functions.push(value);
        }
        if !input.bytes.is_empty() {
            return Err(Error::TrailingBytes);
        }
    }
    let suppliers = Suppliers::new(&program, admission.delivery, admission.catalog);
    let owners = program.modules.iter().map(|module| &module.identity).chain(
        program
            .functions
            .iter()
            .map(|body| body.identity.declaration.module()),
    );
    for (owner, record) in owners.zip(&records) {
        check_cancel(cancel)?;
        let expected = if let Some(id) = admission.delivery.external(owner, admission.root) {
            Some(id.clone())
        } else {
            suppliers.platform(owner, &record.key, record.data, cancel)?
        };
        require(record.supplier == expected, "incorrect record supplier")?;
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
    let mut root = Directory::parse(bytes, cancel)?;
    if root.role == Role::Library {
        return Err(Error::Dependency(format!(
            "{} is a dependency package, expected a root",
            root.id
        )));
    }
    require(
        root.role == Role::Root || deps.is_empty(),
        "only a package accepts dependencies",
    )?;
    let mut packages = BTreeMap::new();
    let mut summary = Vec::new();
    for dep in deps {
        let package = Directory::parse(dep, cancel)?;
        require(
            package.role == Role::Library && package.id != root.id,
            "invalid dependency package",
        )?;
        if packages.insert(package.id.clone(), package).is_some() {
            return Err(Error::Invalid("duplicate dependency package"));
        }
    }
    let graph = manifest::unpack(root.graph, cancel)?;
    let mut input = Input::new(&graph[MAGIC.len()..], cancel);
    let header = decode_header(&mut input)?;
    let header_bytes = &graph[..graph.len() - input.bytes.len()];
    let mut modules = Slots::new();
    let mut functions = Slots::new();
    let mut records = Vec::new();
    let mut sizes = BTreeMap::<PackageId, usize>::new();
    let mut expanded = 0usize;
    for (count, slots) in [
        (header.bounds.modules, &mut modules),
        (header.bounds.functions, &mut functions),
    ] {
        for index in 0..count {
            let key: Digest = input.record()?;
            require(
                slots.insert(key, index as u32).is_none(),
                "duplicate local record",
            )?;
            let supplier: Option<PackageId> = input.record()?;
            let data = if let Some(id) = &supplier {
                let result = if id.as_str().starts_with("source-package:") {
                    if let Some(dir) = packages.get_mut(id) {
                        dir.take(&key)?
                    } else {
                        None
                    }
                } else {
                    catalog
                        .lookup(id.as_str(), &key, cancel)?
                        .map(|section| section.bytes)
                };
                let data = result.ok_or_else(|| {
                    Error::Dependency(format!("{} requires matching records from {id}", root.id))
                })?;
                *sizes.entry(id.clone()).or_default() += data.len();
                data
            } else {
                root.take(&key)?
                    .ok_or(Error::Invalid("missing local record"))?
            };
            expanded = expanded
                .checked_add(data.len())
                .ok_or(Error::Limit("expanded record bytes"))?;
            limit(expanded, MAX_FILE_BYTES, "expanded record bytes")?;
            records.push(Record {
                data,
                key,
                supplier,
                modules: references(&mut input, 32, MAX_MODULES)?,
                functions: references(&mut input, 32, MAX_FUNCTIONS)?,
                files: references(&mut input, 4, MAX_TABLE_RECORDS)?,
            });
        }
    }
    if !input.bytes.is_empty() {
        return Err(Error::TrailingBytes);
    }
    require(
        root.entries.is_empty()
            && packages.values().all(|p| p.entries.is_empty())
            && packages.keys().all(|key| sizes.contains_key(key)),
        "unreferenced dependency or record",
    )?;
    let delivery = match root.role {
        Role::Application => Delivery::Application,
        Role::Platform => Delivery::Platform(root.id.as_str()),
        Role::Root | Role::Library => Delivery::Package,
    };
    let admission = Admission {
        catalog,
        delivery,
        root: &root.id,
    };
    let program = assemble(header, &admission, records, &modules, &functions, cancel)?;
    // A different encoder (including wasm32) can choose different LZ4
    // matches. Canonicality applies to the logical header and record bytes.
    require(
        emit::header(&program, cancel)?.bytes == header_bytes,
        "noncanonical link header",
    )?;
    if root.role == Role::Application {
        check_application(&program)?
    }
    if root.role != Role::Platform {
        require(
            program.modules[program.root.index()].identity.package() == &root.id,
            "root package identity",
        )?;
    }
    summary.push(format!(
        "delivery: {:?}, payload bytes: {}, manifest bytes: {}",
        root.role.kind(),
        bytes.len(),
        root.graph.len()
    ));
    for (id, size) in sizes {
        let kind = if packages.contains_key(&id) {
            "dependency"
        } else {
            "platform"
        };
        summary.push(format!("{kind}: {:?}, record bytes: {size}", id.as_str()));
    }
    Ok(Linked {
        program,
        kind: root.role.kind(),
        provider: (root.role == Role::Platform).then(|| root.id.as_str().to_string()),
        summary,
    })
}
