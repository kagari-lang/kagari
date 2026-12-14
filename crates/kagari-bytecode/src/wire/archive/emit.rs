//! Partition the checked graph by executable owner. Local records have
//! independent portable definition tables and use typed, symbolic imports.

use super::{
    Catalog, Delivery, OutputFile, Role, Suppliers, check_application,
    directory::{digest, pool, write},
    manifest,
    relocate::{Imports, Relocation},
};
use crate::program::{CompactFunction, CompactModule, CompactProgram};
use crate::wire::{
    Bounds, Error, MAX_FILE_BYTES, bounds::limit, contract_definitions, definitions_for,
    encode_header, function, io::Output, module,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use kagari_exec::exec_types::wire::module::ModuleContractRecord;
use std::{collections::BTreeMap, mem, slice};

type Sections = Vec<Vec<u8>>;

struct Record {
    ordinal: Option<u32>,
    imports: Option<Imports>,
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
        imports: Option<Imports>,
    ) -> Result<(), Error> {
        let bytes = record.bytes;
        self.expanded = self
            .expanded
            .checked_add(bytes.len())
            .ok_or(Error::Limit("expanded record bytes"))?;
        limit(self.expanded, MAX_FILE_BYTES, "expanded record bytes")?;
        let key = digest(&bytes, record.cancel)?;
        let (supplier, ordinal) =
            if let Some(id) = self.suppliers.delivery.external(owner, &self.root) {
                self.external.entry(id.clone()).or_default().push(bytes);
                (Some(id.clone()), None)
            } else if let Some((id, index)) =
                self.suppliers
                    .platform(owner, &key, &bytes, record.cancel)?
            {
                (Some(id), Some(index))
            } else {
                self.local.push(bytes);
                (None, None)
            };
        self.rows.push(Record {
            supplier,
            ordinal,
            imports,
        });
        Ok(())
    }

    fn manifest(
        &self,
        program: &CompactProgram,
        packages: &BTreeMap<PackageId, Vec<u8>>,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, Error> {
        let mut out = header(program, cancel)?;
        let mut groups = BTreeMap::new();
        for row in &self.rows {
            if let Some(id) = &row.supplier {
                if let Some(index) = groups.get(id) {
                    out.record(index)?;
                } else {
                    let index = groups.len() as u32 + 1;
                    groups.insert(id, index);
                    out.record(&index)?;
                    out.record(id)?;
                    let key = if let Some(pool) = packages.get(id) {
                        digest(pool, cancel)?
                    } else {
                        self.suppliers
                            .catalog
                            .directory(id.as_str(), cancel)?
                            .ok_or(Error::Invalid("missing image"))?
                            .key
                    };
                    out.bytes(&key)?;
                }
                if let Some(index) = row.ordinal {
                    out.record(&index)?;
                }
            } else {
                out.record(&0u32)?;
            }
            if let Some(imports) = &row.imports {
                out.records(&imports.modules, Output::record)?;
                out.records(&imports.functions, Output::record)?;
                out.records(&imports.files, Output::record)?;
            }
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
        let definitions = contract_definitions(&original.contract, cancel)?;
        let mut contract = Output::packed(cancel);
        contract.record(&0u8)?;
        contract.definitions(&definitions.table)?;
        contract.record(&original.identity)?;
        contract.record(&ModuleContractRecord::encode(
            &original.contract,
            &definitions,
            cancel,
        )?)?;
        parts.push(&original.identity, contract, None)?;
        let mut value = original.clone();
        let mut imports = Imports::default();
        Relocation::emit(&mut imports).module(&mut value, cancel)?;
        let record = local_module(&value, cancel)?;
        parts.push(&original.identity, record, Some(imports))?;
    }
    for original in &program.functions {
        let mut value = original.clone();
        let mut imports = Imports::default();
        Relocation::emit(&mut imports).body(&mut value, cancel)?;
        let record = local_function(&value, cancel)?;
        parts.push(
            original.identity.declaration.module(),
            record,
            Some(imports),
        )?;
    }
    let packages = mem::take(&mut parts.external)
        .into_iter()
        .map(|(id, records)| Ok((id, pool(&records, cancel)?)))
        .collect::<Result<BTreeMap<_, _>, Error>>()?;
    let graph = parts.manifest(program, &packages, cancel)?;
    let mut files = vec![OutputFile {
        id: parts.root.as_str().to_owned(),
        bytes: write(
            role,
            &parts.root,
            &graph,
            &pool(&parts.local, cancel)?,
            cancel,
        )?,
    }];
    for (id, sections) in packages {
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
    let mut record = Output::packed(cancel);
    record.record(&1u8)?;
    record.definitions(&definitions.table)?;
    module::encode(value, &definitions, &mut record)?;

    Ok(record)
}

pub(super) fn local_function<'c>(
    value: &CompactFunction,
    cancel: &'c CancellationToken,
) -> Result<Output<'c>, Error> {
    let definitions = definitions_for(None, &[], slice::from_ref(value), cancel)?;
    let mut record = Output::packed(cancel);
    record.record(&2u8)?;
    record.definitions(&definitions.table)?;
    function::encode(value, &definitions, &mut record)?;

    Ok(record)
}

pub(super) fn header<'c>(
    program: &CompactProgram,
    cancel: &'c CancellationToken,
) -> Result<Output<'c>, Error> {
    let mut out = Output::packed(cancel);
    encode_header(
        program,
        &definitions_for(Some(program), &[], &[], cancel)?,
        &mut out,
    )?;

    Ok(out)
}
