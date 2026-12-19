//! Encode Core with global references except for each edited word stream.
//! Tools has a separate text pool and can only refer to existing Core types.

use super::Writer;
use crate::{
    patch::{Function, Part, Patch},
    wire::{
        COUNT, Error, check_cancel, io::Output, limit, names, relocation::Relocation, require,
        types::Pool,
    },
    word::DecodedInstruction,
};
use kagari_base::cancellation::CancellationToken;
use std::collections::HashSet;

fn has_rows(part: &Part) -> bool {
    let module = &part.module;
    !part.public_constants.is_empty()
        || !part.cell_refs.is_empty()
        || !part.row_refs.is_empty()
        || !part.import_refs.is_empty()
        || !module.constants.is_empty()
        || !module.structures.is_empty()
        || !module.enumerations.is_empty()
        || !module.statics.is_empty()
        || !module.vtables.is_empty()
        || !module.native_imports.is_empty()
        || !module.host_fields.is_empty()
        || !module.exports.is_empty()
        || !module.layouts.is_empty()
        || !module.interfaces.is_empty()
}

impl Writer<'_, '_> {
    pub(in crate::wire) fn core(
        patch: &Patch,
        pool: &mut Pool,
        decoded: Option<&[Vec<DecodedInstruction>]>,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, Error> {
        let mut owners = Output::new(cancel);
        owners.count(patch.modules.len())?;
        let mut packages = HashSet::new();
        for part in &patch.modules {
            check_cancel(cancel)?;
            packages
                .try_reserve(1)
                .map_err(|_| Error::Limit("allocation"))?;
            packages.insert(part.module.package().as_str());
        }
        for part in &patch.modules {
            check_cancel(cancel)?;
            let module = &part.module;
            require(module.dependencies.is_empty(), "patch module dependencies")?;
            let package = module.package().as_str();
            require(!package.is_empty(), "empty module package")?;
            if module.realization_of.is_some() {
                require(
                    !packages.contains(module.identity.package().as_str()),
                    "conflicting local realization package",
                )?;
            }
            let name = names::module_name(&module.identity, package, Some(&packages));
            owners.u(pool.string(package)?)?;
            owners.u(pool.string(&name)?)?;
        }

        let mut rows = Writer::new(pool, Relocation::global(), cancel);
        rows.out.count(patch.functions.len())?;
        for (index, function) in patch.functions.iter().enumerate() {
            check_cancel(cancel)?;
            rows.function(function, decoded.map(|ops| ops[index].as_slice()))?;
        }
        let parts = patch
            .modules
            .iter()
            .enumerate()
            .filter(|(_, part)| has_rows(part));
        rows.out.count(parts.clone().count())?;
        for (index, part) in parts {
            rows.out.index(index)?;
            rows.module_rows(&part.module, Some(part))?;
        }
        rows.out.count(patch.grants.len())?;
        for grant in &patch.grants {
            rows.row(grant.cell)?;
            rows.out.count(grant.permitted.len())?;
            for &id in &grant.permitted {
                check_cancel(cancel)?;
                rows.f(id)?;
            }
        }
        rows.recipes(&patch.recipes)?;
        rows.types(&patch.extra_layouts)?;
        let rows = rows.out.bytes;

        let mut core = Output::new(cancel);
        core.strings(&pool.strings)?;
        core.bytes(&owners.bytes)?;
        pool.write_types(&mut core)?;
        core.bytes(&rows)?;
        limit(core.bytes.len(), COUNT, "expanded section length")?;
        Ok(core.bytes)
    }

    fn function(
        &mut self,
        function: &Function,
        decoded: Option<&[DecodedInstruction]>,
    ) -> Result<(), Error> {
        self.callable(function.identity())?;
        let Some(body) = function.body() else {
            return self.out.flag(false);
        };
        self.out.flag(true)?;
        let added = matches!(function, Function::Add(_));
        self.out.flag(added)?;
        if added {
            self.access(body.access)?;
        }
        let mut ids = Vec::new();
        let mut edit = Writer::new(self.pool, Relocation::edit(&mut ids), self.out.cancel);
        edit.payload(body, decoded)?;
        let bytes = edit.out.bytes;
        self.out.count(ids.len())?;
        for id in ids {
            check_cancel(self.out.cancel)?;
            self.out.u(id)?;
        }
        self.out.bytes(&bytes)
    }

    pub(in crate::wire) fn attachments(
        patch: &Patch,
        core: &Pool,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, Error> {
        if patch.source_manifest.is_none()
            && patch.reflection.is_none()
            && patch.source_text.is_none()
        {
            return Ok(Vec::new());
        }
        let mut pool = Pool::default();
        let mut fields = Writer::new(&mut pool, Relocation::global(), cancel);
        let bodies = patch
            .functions
            .iter()
            .enumerate()
            .filter_map(|(i, f)| Some((i, f.body()?)));
        fields.tools(
            patch.source_manifest.as_ref(),
            bodies,
            patch.reflection.as_deref(),
            None,
            Some(&core.type_ids),
        )?;
        let fields = fields.out.bytes;
        let mut tools = Output::new(cancel);
        tools.strings(&pool.strings)?;
        tools.bytes(&fields)?;
        if let Some(documents) = &patch.source_text {
            tools.count(documents.len())?;
            for text in documents {
                check_cancel(cancel)?;
                tools.blob(text.as_bytes())?;
            }
        }
        Ok(tools.bytes)
    }
}
