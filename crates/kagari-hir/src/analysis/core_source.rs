//! Immutable authored core resources shared by ordinary analysis and pre-install construction.

use crate::analysis::{
    AnalysisDatabase,
    error::AnalysisError,
    source_preparation::{self, PreparedSource, SourcePreparer},
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, PackageId},
};
use kagari_core_source::{MODULES, ModuleSource};
use kagari_source::{
    identity::FileId,
    source::SourceFile,
    source_database::{SourceSnapshot, normalize_source_name},
};
use kagari_types::declaration::module::DeclarationError;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, LazyLock},
};

const PACKAGE_PREFIX: &str = "kagari-";

fn module_identity(resource: &ModuleSource) -> ModuleIdentity {
    ModuleIdentity {
        package: PackageId(format!("{PACKAGE_PREFIX}{}", resource.package_alias)),
        path: vec![resource.name.into()],
    }
}

pub(super) fn identity(name: &str) -> ModuleIdentity {
    module_identity(
        MODULES
            .iter()
            .find(|resource| resource.name == name)
            .expect("packaged module"),
    )
}

/// Returns the shared authored core documents. The import graph supplies aliases and edges.
///
/// A fresh database already contains these modules. To prepare a seed, take a snapshot
/// with no physical sources and call `check_program` with the desired core source ID.
/// Do not also include them in the physical request snapshot.
pub fn packaged_modules() -> &'static [Arc<SourceFile>] {
    &INPUTS
}

pub(super) fn shared_modules() -> Arc<[Arc<SourceFile>]> {
    Arc::clone(&INPUTS)
}

static INPUTS: LazyLock<Arc<[Arc<SourceFile>]>> = LazyLock::new(|| {
    let mut names = BTreeSet::new();
    let mut origins = BTreeSet::new();
    MODULES
        .iter()
        .map(|resource| {
            let uri = normalize_source_name(resource.uri).expect("valid core source URI");
            assert!(
                uri.split_once(":///").is_some_and(|(scheme, path)| {
                    scheme.starts_with(PACKAGE_PREFIX) && !path.is_empty()
                }),
                "invalid core source URI: {uri}"
            );
            assert!(
                origins.insert(uri.clone()),
                "duplicate core source URI: {uri}"
            );
            // Bundle dependencies refer to modules by unqualified resource name.
            assert!(
                names.insert(resource.name),
                "duplicate core module name: {}",
                resource.name
            );
            Arc::new(
                SourceFile::new_in_module(uri, resource.text, module_identity(resource))
                    .expect("valid core module identity"),
            )
        })
        .collect()
});

/// Bundle selection uses the logical owner, not a filename or URI.
pub(crate) fn resource(owner: &ModuleIdentity) -> Option<&'static ModuleSource> {
    let [name] = owner.path.as_slice() else {
        return None;
    };
    let alias = owner.package.0.strip_prefix(PACKAGE_PREFIX)?;
    MODULES
        .iter()
        .find(|resource| resource.name == name && resource.package_alias == alias)
}

impl AnalysisDatabase {
    pub(super) fn prepare_core(
        &mut self,
        cancel: &CancellationToken,
    ) -> Result<BTreeMap<FileId, PreparedSource>, AnalysisError> {
        let mut files = BTreeMap::new();
        let mut owners = BTreeSet::new();
        for source in self.core.iter() {
            let prepared = source_preparation::prepare(
                SourcePreparer {
                    inline_ids: &mut self.inline_ids,
                    limits: Default::default(),
                },
                &SourceSnapshot::single_file(source.clone()),
                cancel,
            )?;
            for (id, file) in prepared {
                cancel.check()?;
                if !owners.insert(file.lowered.source.module_identity().clone())
                    || files.insert(id, file).is_some()
                {
                    return Err(
                        DeclarationError("duplicate bundled core module or file".into()).into(),
                    );
                }
            }
        }
        Ok(files)
    }
}

#[cfg(test)]
pub(super) fn change_core(source: &mut Arc<SourceFile>, change: impl FnOnce(&str) -> String) {
    *source = Arc::new(
        SourceFile::new_in_module(
            source.name(),
            change(source.text()),
            source.module_identity().clone(),
        )
        .unwrap(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        analysis::{AnalysisDatabase, error::AnalysisError},
        analyze_source,
        declarations::DeclarationId,
        imports::{ResolvedTarget, SourceItem},
        program::ProgramCheckError,
        resolver::resolved::ResolvedName,
        tests::{common::definition, native_fixture::function_module},
        typeck::table::ResolvedTypeTarget,
        types::TypeId,
    };
    use kagari_common::identity::DefinitionKind;
    use kagari_source::{
        diagnostic::DiagnosticKind, source::SourceFile, source_database::SourceSnapshot,
    };
    use kagari_syntax::ast::{borrow::AstNode, views::ItemView};
    use kagari_types::{
        language::{binding, role::LangRole},
        scalar::BuiltinType,
        ty::Ty,
    };
    use std::{collections::BTreeMap, sync::Arc};

    #[test]
    fn core_only_client_imports_the_authored_traits_selected_by_language_roles() {
        let client = Arc::new(SourceFile::new(
            "/client/imports.kgr",
            "use core::cmp::{PartialEq, Eq, PartialOrd, Ord};
             use core::iter::{Iterator, Iterable, FromIterator, Sum, Product};
             use core::ops::{Add, Sub, Mul, Div, Rem, BitAnd, BitOr, BitXor, Shl, Shr,
                             Neg, Not, Index, Fn, Try, FromResidual, RangeBounds};
             use core::convert::{From, Into, TryFrom, TryInto};
             use core::fmt::{Debug, Display};
             use core::hash::Hash;
             use core::str::FromStr;
             use core::default::Default;",
        ));
        let cancel = Default::default();
        let snapshot = AnalysisDatabase::default()
            .snapshot(SourceSnapshot::single_file(client.clone()), &cancel)
            .unwrap();
        snapshot.check_program(client.id(), &cancel).unwrap();
        let root = snapshot.file(client.id()).unwrap().result().facts();
        let mut imported = BTreeMap::new();
        for import in &root.names.imports.directives {
            let [_, module, name] = import.segments.as_slice() else {
                panic!("unexpected import: {:?}", import.segments);
            };
            let Some(ResolvedTarget::Source(target)) = import.resolution.target() else {
                panic!("{name} must resolve to source");
            };
            let SourceItem::Trait(id) = target.item else {
                panic!("{name} must be a trait");
            };
            let owner = snapshot.file(target.unit.file).unwrap().result().facts();
            assert_eq!(
                owner.lowered.source.name(),
                format!("kagari-core:///{module}.kgr")
            );
            assert!(
                target
                    .unit
                    .matches(&owner.lowered, owner.declarations.definitions())
            );
            assert_eq!(owner.lowered.source.module_identity(), &identity(module));
            assert_eq!(&owner.lowered.module.traits[id.index()].name, name);
            let definition = owner
                .declarations
                .definition(ResolvedName::Trait(id))
                .unwrap();
            assert!(imported.insert(name.as_str(), *definition).is_none());
        }
        assert_eq!(imported.len(), 35);
        for role in LangRole::ALL {
            let protocol = role.protocol();
            let selected = root.aggregates.language_trait(protocol).unwrap();
            assert_eq!(selected.declaration, imported[protocol.name()], "{role:?}");
        }
    }

    #[test]
    fn core_only_async_and_explicit_future_share_the_authored_declaration() {
        let client = Arc::new(SourceFile::new(
            "/client/async_client.kgr",
            include_str!("../../tests/fixtures/analysis/external/core_future.kgr"),
        ));
        let root = client.id();
        let cancel = Default::default();
        let snapshot = AnalysisDatabase::default()
            .snapshot(SourceSnapshot::single_file(client), &cancel)
            .unwrap();
        snapshot.check_program(root, &cancel).unwrap();
        let file = snapshot.file(root).unwrap();
        let facts = file.result().facts();
        let future = file
            .definitions()
            .lookup(&binding::future_declaration())
            .unwrap();
        let signatures = file.signatures().facts();
        let signature = |name| {
            signatures
                .functions()
                .iter()
                .find(|function| function.name == name)
                .unwrap()
        };
        let TypeId::NativeObject(output) = &signature("drive").return_type else {
            panic!("async must produce the canonical Native Future");
        };
        assert_eq!(output.declaration, future);
        assert_eq!(output.arguments, [TypeId::Builtin(BuiltinType::I32)]);
        assert!(output.associated_types.is_empty());
        let pending = signature("pending");
        assert_eq!(pending.return_type, signature("drive").return_type);
        let TypeId::NativeObject(local) = &signature("keep_local").return_type else {
            panic!("the unqualified reference must select the local Native type");
        };
        assert_eq!(
            local.declaration,
            definition(
                file.definitions(),
                &facts.lowered,
                DefinitionKind::NativeType,
                "Future",
            )
        );

        let reference = facts.lowered.module.functions[pending.id.index()]
            .return_type
            .unwrap();
        let resolved = signatures.type_table().type_ref(reference).unwrap();
        let Some(ResolvedTypeTarget::Source(target)) = resolved.target else {
            panic!("the qualified reference must retain a source navigation target");
        };
        assert_eq!(target, future);
        let native = facts.aggregates.native_type(&target).unwrap();
        assert_eq!(native.generic_params.len(), 1);
        assert!(!native.is_host);
        let declaration = snapshot
            .declaration(&DeclarationId::Definition(target))
            .unwrap();
        let location = declaration.source_location().unwrap();
        let authored = snapshot.source(location.file).unwrap();
        assert_eq!(authored.name(), "kagari-core:///future.kgr");
        assert_eq!(
            &authored.text()[location.range.start..location.range.end],
            "Future"
        );
        assert!(authored.text()[..location.range.start].ends_with("pub native type "));
    }

    #[test]
    fn core_only_propagation_selects_the_custom_carrier_and_residual() {
        // The runtime fixture normally gets these names from the stdlib prelude.
        let client = SourceFile::new(
            "/client/custom.kgr",
            concat!(
                "use core::option::{Option, Some, None}; use alloc::string::String;\n",
                include_str!(
                    "../../../kagari/tests/fixtures/language/try_protocols/ordinary/source_struct_carriers_use_selected_methods_once.kgr"
                )
            ),
        );
        let checked = analyze_source(&client, vec![])
            .unwrap()
            .into_checked()
            .unwrap();
        let propagation = checked
            .lowered
            .module
            .nodes
            .expressions()
            .find_map(|(id, _)| checked.typed.type_table().propagation(id))
            .expect("operand(state)? must record both selected calls");
        for (call, expected) in [
            (&propagation.branch, "Carrier"),
            (&propagation.from_residual, "Residual"),
        ] {
            let [TypeId::Struct(actual)] = call.signature.as_ref().unwrap().params.as_slice()
            else {
                panic!("expected the local {expected} struct");
            };
            assert_eq!(
                actual.declaration,
                definition(
                    checked.declarations.definitions(),
                    &checked.lowered,
                    DefinitionKind::Struct,
                    expected
                )
            );
        }
    }

    #[test]
    fn packaged_core_checks_point_and_navigates_to_authored_trait() {
        let mut db = AnalysisDatabase::new("/client").unwrap();
        let cancel = Default::default();
        let core = db.snapshot(SourceSnapshot::default(), &cancel).unwrap();
        let cmp = core
            .inputs()
            .core_modules()
            .iter()
            .find(|m| m.module_identity() == &identity("cmp"))
            .unwrap();
        let checked = core.check_program(cmp.id(), &cancel).unwrap();
        assert!(core.inputs().native_modules().is_empty());
        assert_eq!(core.files().count(), MODULES.len());
        let graph = core.declaration_snapshot().module_graph();
        let module = |name| {
            graph
                .catalog
                .definitions()
                .lookup_module(&identity(name))
                .unwrap()
        };
        let future = graph.node(&module("future")).unwrap();
        assert!(!future.dependencies().contains(&module("string")));
        let fmt = graph.node(&module("fmt")).unwrap();
        assert!(fmt.dependencies().contains(&module("string")));

        let point = Arc::new(SourceFile::new(
            "/client/cmp.kgr",
            include_str!("../../tests/fixtures/analysis/external/core_point.kgr"),
        ));
        analyze_source(&point, vec![])
            .unwrap()
            .into_checked()
            .unwrap();
        let mut replay = core.inputs().database().unwrap();
        let snapshot = replay
            .snapshot(SourceSnapshot::single_file(point.clone()), &cancel)
            .unwrap();
        snapshot.check_program(point.id(), &cancel).unwrap();
        assert!(Arc::ptr_eq(
            cmp,
            snapshot
                .inputs()
                .core_modules()
                .iter()
                .find(|doc| doc.id() == cmp.id())
                .unwrap()
        ));
        assert_eq!(snapshot.physical_sources().files().count(), 1);
        for name in [
            "cmp", "option", "convert", "default", "ops", "result", "future", "fmt", "hash",
            "iter", "str", "string",
        ] {
            let owner = identity(name);
            let member = checked
                .modules()
                .iter()
                .find(|m| m.lowered.source.module_identity() == &owner)
                .unwrap();
            let id = member.lowered.source.id();
            let replayed = snapshot.file(id).unwrap();
            assert!(replayed.syntax().is_some());
            assert_eq!(replayed.source().module_identity(), &owner);
            assert_eq!(
                replayed.source().name(),
                format!("{}:///{name}.kgr", owner.package.0)
            );
            assert!(
                packaged_modules()
                    .iter()
                    .any(|m| m.id() == id && m.module_identity() == &owner)
            );
            let bundled = resource(&owner).unwrap();
            assert_eq!(replayed.source().name(), bundled.uri);
            assert_eq!(replayed.source().text(), bundled.text);
        }
        let mut foreign = identity("cmp");
        foreign.package = PackageId("kagari-foreign".into());
        assert!(resource(&foreign).is_none());

        let file = snapshot.file(point.id()).unwrap();
        let facts = file.result().facts();
        let module = &facts.lowered.module;
        let same = module.functions.iter().find(|f| f.name == "same").unwrap();
        let bound = &module.generic_parameter(same.generic_params[0]).bounds[0];
        let target = facts.typed.type_table().constraint(bound.ty).unwrap();
        let declaration = snapshot
            .declaration(&DeclarationId::Definition(target.declaration))
            .unwrap();
        let location = declaration.source_location().unwrap();
        let source = snapshot.source(location.file).unwrap();
        assert_eq!(source.name(), "kagari-core:///cmp.kgr");
        assert_eq!(location.file, cmp.id());
        assert_eq!(
            &source.text()[location.range.start..location.range.end],
            "PartialEq"
        );
        assert!(source.text()[..location.range.start].ends_with("pub trait "));
        let syntax = snapshot.file(location.file).unwrap().syntax().unwrap();
        assert_eq!(
            syntax.module_documentation(),
            "Equality and ordering for values of the same type."
        );
        let interface = syntax
            .items()
            .find_map(|item| match item {
                ItemView::TraitDef(t) if t.name_text().as_deref() == Some("PartialEq") => Some(t),
                _ => None,
            })
            .unwrap();
        assert_eq!(
            interface.methods().next().unwrap().documentation(),
            "Returns true if `self` and `other` are equal according to this implementation."
        );
    }

    #[test]
    fn packaged_core_edit_invalidates_the_client_but_not_its_retained_snapshot() {
        let client = Arc::new(SourceFile::new(
            "/client/size.kgr",
            "use core::iter::Iterator; fn size<I: Iterator>(it: I) -> u64 { it.count() }",
        ));
        let root = client.id();
        let sources = SourceSnapshot::single_file(client);
        let cancel = Default::default();
        let mut db = AnalysisDatabase::default();
        let key = db.environment_fingerprint(&cancel).unwrap();
        let old = db.snapshot(sources.clone(), &cancel).unwrap();
        let facts = old.file(root).unwrap().result().facts();
        let size = definition(
            old.definitions(),
            &facts.lowered,
            DefinitionKind::Function,
            "size",
        );
        let warm = db.body(sources.clone(), &size, &cancel).unwrap().unwrap();
        assert!(warm.diagnostics().is_empty());

        let mut iter = packaged_modules()
            .iter()
            .find(|m| m.module_identity() == &identity("iter"))
            .unwrap()
            .clone();
        change_core(&mut iter, |text| {
            text.replace("fn count(self)", "fn remaining(self)")
        });
        db.replace_core_fixture(iter);
        assert_ne!(db.environment_fingerprint(&cancel).unwrap(), key);
        let body = db.body(sources.clone(), &size, &cancel).unwrap().unwrap();
        let missing_count = |kind: &DiagnosticKind| matches!(kind, DiagnosticKind::UnknownName { name } if name == "count");
        assert!(body.diagnostics().iter().any(|d| missing_count(&d.kind)));
        let current = db.snapshot(sources, &cancel).unwrap();
        let Err(ProgramCheckError::Diagnostics(errors)) = current.check_program(root, &cancel)
        else {
            panic!("expected the unchanged client to fail checking against the edited core");
        };
        assert!(
            errors
                .iter()
                .any(|d| d.file == root && missing_count(&d.diagnostic.kind)),
            "{errors:?}"
        );

        old.check_program(root, &cancel).unwrap();
        assert_eq!(
            old.inputs()
                .database()
                .unwrap()
                .environment_fingerprint(&cancel)
                .unwrap(),
            key
        );
    }

    #[test]
    fn packaged_core_rejects_competing_source_and_native_owners() {
        let mut db = AnalysisDatabase::default();
        let cmp = packaged_modules()
            .iter()
            .find(|m| m.module_identity() == &identity("cmp"))
            .unwrap();
        let cancel = Default::default();
        assert!(
            matches!(db.declarations(SourceSnapshot::single_file(cmp.clone()), &cancel), Err(AnalysisError::NativeApi(e)) if e.0.contains("source conflicts with library declaration input"))
        );
        db.set_native_modules(vec![function_module(
            identity("cmp"),
            "number",
            vec![],
            Ty::Builtin(BuiltinType::I32),
        )]);
        assert!(
            matches!(db.declarations(SourceSnapshot::default(), &cancel), Err(AnalysisError::NativeApi(e)) if e.0.contains("bundled module conflicts with registered provider"))
        );
    }
}
