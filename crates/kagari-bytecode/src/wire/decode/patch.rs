//! Read P3 into patch-local directories. Resolve only the Edit function
//! maps here. Ordinary lookups and permissions belong to the patch linker.

use super::{Reader, Tables};
use crate::{
    patch::{Error as PatchError, Function, Grant, Part, Patch},
    wire::{
        COUNT, Error, SHORT, check_cancel,
        io::{Budget, Input, reserve},
        limit, names,
        patch::{Decoded, instructions},
        relocation::{Maps, Relocation},
        require,
        types::RawTypes,
    },
    word::DecodedInstruction,
};
use kagari_base::{cancellation::CancellationToken, identity::PackageId};
use kagari_types::visibility::Visibility;
use std::{collections::HashSet, sync::Arc};

fn owners(input: &mut Input<'_, '_>, strings: &[Arc<str>]) -> Result<Vec<Part>, Error> {
    let text = |id: u32| {
        strings
            .get(id as usize)
            .map(Arc::as_ref)
            .ok_or(Error::Invalid("patch string index"))
    };
    let mut packages = HashSet::new();
    let names = input.list(COUNT, |input| {
        let package = text(input.u()?)?;
        input.budget.owned(package.len())?;
        packages
            .try_reserve(1)
            .map_err(|_| Error::Limit("allocation"))?;
        packages.insert(package);
        Ok((package, text(input.u()?)?))
    })?;
    let mut identities = HashSet::new();
    let mut modules = Vec::new();
    reserve(&mut modules, names.len())?;
    for (package, name) in names {
        check_cancel(input.cancel)?;
        input.budget.owned(name.len())?;
        let identity = names::module(package, name, Some(&packages))?;
        identities
            .try_reserve(1)
            .map_err(|_| Error::Limit("allocation"))?;
        require(
            identities.insert(identity.clone()),
            "duplicate module identity",
        )?;
        let mut part = Part::new(identity);
        if part.module.identity.package() != package {
            part.module.realization_of = Some(PackageId::new(package));
        }
        modules.push(part);
    }
    Ok(modules)
}

impl Reader<'_, '_, '_> {
    pub(in crate::wire) fn patch(
        core: &[u8],
        tools: &[u8],
        cancel: &CancellationToken,
    ) -> Result<(Patch, Decoded), PatchError> {
        let budget = Budget::new(core.len());
        let mut input = Input::new(core, cancel, &budget);
        let strings = input.strings()?;
        let modules = owners(&mut input, &strings)?;
        let mut identities = Vec::new();
        reserve(&mut identities, modules.len())?;
        for part in &modules {
            check_cancel(cancel)?;
            identities.push(part.module.identity.clone());
        }
        let types = RawTypes::read(&mut input)?.resolve(&identities, &strings, &budget, cancel)?;
        let mut tables = Tables {
            strings,
            modules: identities,
            types,
            functions: input.count(COUNT)?,
        };
        let mut reader = Reader::new(input, &tables, Relocation::global());
        let mut patch = Patch {
            modules,
            ..Patch::default()
        };
        let mut decoded = Vec::new();
        reserve(&mut patch.functions, tables.functions.min(4096))?;
        reserve(&mut decoded, tables.functions.min(4096))?;
        for index in 0..tables.functions {
            check_cancel(cancel)?;
            let (function, ops) = reader.function(index)?;
            reserve(&mut patch.functions, 1)?;
            reserve(&mut decoded, 1)?;
            patch.functions.push(function);
            decoded.push(ops);
        }
        // Binding checks application uniqueness on both input paths.
        reader.parts(&mut patch.modules)?;
        patch.grants = reader.list(COUNT, |r| {
            Ok(Grant {
                cell: r.row()?,
                permitted: r.list(COUNT, Reader::f)?,
            })
        })?;
        patch.recipes = reader.recipes()?;
        patch.extra_layouts = reader.list(COUNT, Reader::ty)?;
        reader.finish()?;

        if !tools.is_empty() {
            let budget = Budget::new(tools.len());
            let mut input = Input::new(tools, cancel, &budget);
            tables.strings = input.strings()?;
            let mut reader = Reader::new(input, &tables, Relocation::global());
            reader.tools(&mut patch)?;
            if !reader.input.bytes.is_empty() {
                match reader.source(&patch) {
                    Ok(text) => patch.source_text = Some(text),
                    Err(Error::Cancelled) => return Err(Error::Cancelled.into()),
                    Err(_) => {}
                }
            }
        }
        Ok((patch, decoded))
    }

    fn function(
        &mut self,
        index: usize,
    ) -> Result<(Function, Vec<DecodedInstruction>), PatchError> {
        let identity = self.callable()?;
        if !self.input.flag()? {
            return Ok((Function::Reference(identity), Vec::new()));
        }
        let added = self.input.flag()?;
        let access = if added {
            self.access()?
        } else {
            Visibility::Private
        };
        let ids = Maps::entries(&mut self.input, self.tables.functions)?;
        let body = self.payload(identity, access)?;
        let mut ops = instructions(index, &body, self.input.cancel)?;
        Relocation::resolve_edit(&ids, &mut ops, self.input.cancel)?;
        let function = if added {
            Function::Add(body)
        } else {
            Function::Replace(body)
        };
        Ok((function, ops))
    }

    fn parts(&mut self, modules: &mut [Part]) -> Result<(), Error> {
        let mut seen = HashSet::new();
        for _ in 0..self.input.count(COUNT)? {
            check_cancel(self.input.cancel)?;
            let owner = self.m()?;
            seen.try_reserve(1)
                .map_err(|_| Error::Limit("allocation"))?;
            require(seen.insert(owner), "duplicate patch part")?;
            let part = &mut modules[owner.index()];
            let mut module = self.module_rows(part.module.identity.clone(), vec![], Some(part))?;
            module.realization_of = part.module.realization_of.take();
            limit(
                part.cell_refs.len() + module.statics.len(),
                SHORT,
                "patch cells",
            )?;
            limit(
                part.row_refs.len() + module.vtables.len(),
                SHORT,
                "patch tables",
            )?;
            limit(
                part.import_refs.len() + module.native_imports.len(),
                SHORT,
                "patch imports",
            )?;
            part.module = module;
        }
        Ok(())
    }

    fn source(mut self, patch: &Patch) -> Result<Vec<String>, Error> {
        let manifest = patch
            .source_manifest
            .as_ref()
            .ok_or(Error::Invalid("missing debug documents"))?;
        let texts = self
            .input
            .list(manifest.documents.len(), |i| Ok(i.text()?.to_owned()))?;
        self.finish()?;
        Ok(texts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::word::{MAX_INDEX24, Operands, ResultSlot};
    use kagari_base::identity::ModuleIdentity;
    use kagari_types::{
        scalar::BuiltinType,
        ty::{Ty, TyKind},
    };

    #[test]
    fn local_helper_zero_can_map_past_the_extension_width() {
        // Read one Edit against only the function count of a large directory.
        let bytes = [
            0, 0, 0, 1, 0, // Key, Replace.
            1, 0x80, 0x80, 0x80, 8, // [0x0100_0000].
            0, 0, 0, 0, 0, 0, // Signature, role, banks, outgoing counts.
            2, 0x68, 0, 0, 0, 0, 0, 0, 1, // CallHelper, scalar result.
            0, 0, // Switch and interface directories.
        ];
        let tables = Tables {
            strings: vec!["f".into()],
            modules: vec![ModuleIdentity::root("p")],
            types: vec![Ty::new(TyKind::Function {
                params: vec![],
                result: Box::new(Ty::builtin(BuiltinType::I32)),
            })],
            functions: MAX_INDEX24 as usize + 2,
        };
        let cancel = CancellationToken::default();
        let budget = Budget::new(bytes.len());
        let mut reader = Reader::new(
            Input::new(&bytes, &cancel, &budget),
            &tables,
            Relocation::global(),
        );
        let (function, decoded) = reader.function(0).unwrap();
        reader.finish().unwrap();
        assert_eq!(function.body().unwrap().words[1].0, 0x0100_0000);
        assert!(matches!(
            decoded[0].operands,
            Operands::CallDirect {
                target: 0x0100_0000,
                result: ResultSlot::Scalar(0),
                ..
            }
        ));
    }
}
