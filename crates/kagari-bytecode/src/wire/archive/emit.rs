//! Partition the checked graph by executable owner. Local records have
//! independent portable definition tables and use typed, symbolic imports.

use super::{
    Catalog, Delivery, Digest, OutputFile, Role, Suppliers, check_application,
    directory::{digest, write},
    manifest,
    relocate::{Imports, Relocation},
};
use crate::program::{CompactFunction, CompactModule, CompactProgram};
use crate::wire::{
    Bounds, Error, MAX_FILE_BYTES, bounds::limit, definitions_for, encode_header, function,
    io::Output, module,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use std::{collections::BTreeMap, slice};

type Sections = Vec<(Digest, Vec<u8>)>;

struct Record {
    key: Digest,
    imports: Imports,
    supplier: Option<PackageId>,
}

struct Partition<'a, 'b> {
    suppliers: Suppliers<'a, 'b>,
    root: PackageId,
    local: Sections,
    external: BTreeMap<PackageId, Sections>,
    rows: Vec<Record>,
    expanded: usize,
}

impl Partition<'_, '_> {
    fn push(
        &mut self,
        owner: &ModuleIdentity,
        record: Output<'_>,
        imports: Imports,
    ) -> Result<(), Error> {
        let bytes = record.bytes;
        self.expanded = self
            .expanded
            .checked_add(bytes.len())
            .ok_or(Error::Limit("expanded record bytes"))?;
        limit(self.expanded, MAX_FILE_BYTES, "expanded record bytes")?;
        let key = digest(&bytes, record.cancel)?;
        let supplier = if let Some(id) = self.suppliers.delivery.external(owner, &self.root) {
            self.external
                .entry(id.clone())
                .or_default()
                .push((key, bytes));
            Some(id.clone())
        } else if let Some(group) = self
            .suppliers
            .platform(owner, &key, &bytes, record.cancel)?
        {
            Some(group)
        } else {
            self.local.push((key, bytes));
            None
        };
        self.rows.push(Record {
            key,
            imports,
            supplier,
        });
        Ok(())
    }

    fn manifest(
        &self,
        program: &CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, Error> {
        let mut out = header(program, cancel)?;
        let (modules, functions) = self.rows.split_at(program.modules.len());
        for row in &self.rows {
            out.record(&row.key)?;
            out.record(&row.supplier)?;
            for (imports, targets) in [
                (&row.imports.modules, modules),
                (&row.imports.functions, functions),
            ] {
                out.records(imports, |out, &id| {
                    let target = targets
                        .get(id as usize)
                        .ok_or(Error::Invalid("dangling target"))?;
                    out.record(&target.key)
                })?;
            }
            out.records(&row.imports.files, Output::record)?;
        }
        manifest::pack(&out.bytes, cancel)
    }
}

pub(super) fn encode(
    program: &CompactProgram,
    delivery: Delivery<'_>,
    catalog: &Catalog<'_>,
    cancel: &CancellationToken,
) -> Result<Vec<OutputFile>, Error> {
    Bounds::preflight(program, cancel)?;
    let role = match delivery {
        Delivery::Application => {
            check_application(program)?;
            Role::Application
        }
        Delivery::Platform(_) => Role::Platform,
        Delivery::Package => Role::Root,
    };
    let mut parts = Partition {
        suppliers: Suppliers::new(program, delivery, catalog),
        root: delivery.root_id(program),
        local: Vec::new(),
        external: BTreeMap::new(),
        rows: Vec::new(),
        expanded: 0,
    };
    for original in &program.modules {
        let mut value = original.clone();
        let mut imports = Imports::default();
        Relocation::emit(&mut imports).module(&mut value, cancel)?;
        let record = local_module(&value, cancel)?;
        parts.push(&original.identity, record, imports)?;
    }
    for original in &program.functions {
        let mut value = original.clone();
        let mut imports = Imports::default();
        Relocation::emit(&mut imports).body(&mut value, cancel)?;
        let record = local_function(&value, cancel)?;
        parts.push(original.identity.declaration.module(), record, imports)?;
    }
    let graph = parts.manifest(program, cancel)?;
    let mut files = vec![OutputFile {
        id: parts.root.as_str().to_owned(),
        bytes: write(role, &parts.root, &graph, &parts.local, cancel)?,
    }];
    for (id, sections) in parts.external {
        files.push(OutputFile {
            id: id.as_str().to_owned(),
            bytes: write(Role::Library, &id, &[], &sections, cancel)?,
        });
    }
    Ok(files)
}

pub(super) fn local_module<'c>(
    value: &CompactModule,
    cancel: &'c CancellationToken,
) -> Result<Output<'c>, Error> {
    let definitions = definitions_for(None, slice::from_ref(value), &[], cancel)?;
    let mut record = Output {
        bytes: Vec::new(),
        cancel,
    };
    record.definitions(&definitions.table)?;
    module::encode(value, &definitions, &mut record)?;

    Ok(record)
}

pub(super) fn local_function<'c>(
    value: &CompactFunction,
    cancel: &'c CancellationToken,
) -> Result<Output<'c>, Error> {
    let definitions = definitions_for(None, &[], slice::from_ref(value), cancel)?;
    let mut record = Output {
        bytes: Vec::new(),
        cancel,
    };
    record.definitions(&definitions.table)?;
    function::encode(value, &definitions, &mut record)?;

    Ok(record)
}

pub(super) fn header<'c>(
    program: &CompactProgram,
    cancel: &'c CancellationToken,
) -> Result<Output<'c>, Error> {
    let mut out = Output {
        bytes: Vec::new(),
        cancel,
    };
    encode_header(
        program,
        &definitions_for(Some(program), &[], &[], cancel)?,
        &mut out,
    )?;

    Ok(out)
}
