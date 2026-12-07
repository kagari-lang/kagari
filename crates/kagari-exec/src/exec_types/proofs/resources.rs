//! Immutable proof resources and dependency-visible views of one program.

use crate::{
    declarations::{NativeDeclaration, TraitDef},
    exec_types::proofs::{ProofCatalog, implementation::Implementation},
    layout::EnumLayout,
};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_types::ty::{NominalTy, Ty, substitution::TypeTransformError};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Records physically carried by one executable module, before linked queries.
///
/// The position in the program's input vector is its visibility index. A carried
/// contract can occur in multiple modules; its declaration's nominal owner alone
/// does not determine where that contract is available.
pub struct ProofModule<'a> {
    /// Declared implementations and intrinsic bridges. Bridges are retained only
    /// for exact construction selection; they never participate in impl search.
    pub implementations: Vec<Implementation<'a>>,
    pub enumerations: Vec<&'a EnumLayout>,
    pub contracts: Vec<(DefinitionId, &'a TraitDef)>,
    pub native_declarations: Vec<&'a NativeDeclaration>,
}

/// Structurally checked resources prepared once for an immutable module graph.
///
/// This is not a linked proof catalog or executable seal. Each query view must
/// select the calling module's exact dependency closure; view admission checks
/// the obligations dependent on that visibility before exposing proof operations.
pub struct ProgramProofs<'a> {
    pub(super) implementations: IndexedRecords<Implementation<'a>>,
    pub(super) construction_bridges: IndexedRecords<Implementation<'a>>,
    pub(super) enumerations: IndexedRecords<(NominalTy, Vec<&'a Ty>)>,
    pub(super) contracts: IndexedRecords<(DefinitionId, &'a TraitDef)>,
    pub(super) native_declarations: IndexedRecords<(DefinitionId, &'a NativeDeclaration)>,
}

impl<'a> ProgramProofs<'a> {
    /// Measure flat view work for one module slot: the slot itself and each indexed
    /// record occurrence, including records shared with other slots. Sum once per
    /// visible slot. Nested semantic proof checks have their own limits.
    pub fn module_view_work(&self, module: usize) -> Option<usize> {
        Some(
            1 + self.implementations.by_module.get(module)?.len()
                + self.construction_bridges.by_module[module].len()
                + self.enumerations.by_module[module].len()
                + self.contracts.by_module[module].len()
                + self.native_declarations.by_module[module].len(),
        )
    }

    /// Select exactly the supplied module slots, without scanning other slots.
    pub fn view(
        &self,
        modules: impl IntoIterator<Item = usize>,
        cancel: &CancellationToken,
    ) -> Result<ProofCatalog<'a>, TypeTransformError> {
        check(cancel)?;
        let mut scope = BTreeSet::new();
        for module in modules {
            check(cancel)?;
            if module >= self.implementations.by_module.len() {
                return Err(TypeTransformError::InvalidContract);
            }
            scope.insert(module);
        }
        let catalog = ProofCatalog {
            implementations: self.implementations.select(&scope, cancel)?,
            construction_bridges: self.construction_bridges.select(&scope, cancel)?,
            enumerations: self.enumerations.select(&scope, cancel)?,
            contracts: self.contracts.select(&scope, cancel)?,
            native_declarations: self.native_declarations.select(&scope, cancel)?,
        };
        catalog.validate_linked(cancel)?;
        check(cancel)?;
        Ok(catalog)
    }

    // Standalone catalogs prepare a single complete module, without view selection.
    pub(super) fn into_catalog(self) -> ProofCatalog<'a> {
        ProofCatalog {
            implementations: self.implementations.into_all(),
            construction_bridges: self.construction_bridges.into_all(),
            enumerations: self.enumerations.into_all(),
            contracts: self.contracts.into_all(),
            native_declarations: self.native_declarations.into_all(),
        }
    }
}

pub(super) struct Record<T> {
    pub value: T,
    pub modules: Vec<usize>,
}

impl<T> Record<T> {
    pub fn new(value: T, module: usize) -> Self {
        Self {
            value,
            modules: vec![module],
        }
    }
}

pub(super) struct IndexedRecords<T> {
    records: Arc<[T]>,
    by_module: Vec<Vec<usize>>,
}

impl<T> IndexedRecords<T> {
    pub fn new(
        records: impl IntoIterator<Item = Record<T>>,
        modules: usize,
        cancel: &CancellationToken,
    ) -> Result<Self, TypeTransformError> {
        let mut values = Vec::new();
        let mut by_module = vec![Vec::new(); modules];
        for record in records {
            for module in record.modules {
                check(cancel)?;
                by_module[module].push(values.len());
            }
            values.push(record.value);
        }
        Ok(Self {
            records: values.into(),
            by_module,
        })
    }

    fn select(
        &self,
        scope: &BTreeSet<usize>,
        cancel: &CancellationToken,
    ) -> Result<ScopedRecords<T>, TypeTransformError> {
        let mut selected = BTreeSet::new();
        for &module in scope {
            check(cancel)?;
            for &index in &self.by_module[module] {
                #[cfg(test)]
                super::preparation_tests::visit_view_record(cancel);
                check(cancel)?;
                selected.insert(index);
            }
        }
        // Keep preparation order (key order for maps) and validate a shared
        // record only once even if several selected modules carry it.
        Ok(ScopedRecords {
            records: self.records.clone(),
            selected: Some(selected.into_iter().collect()),
        })
    }

    fn into_all(self) -> ScopedRecords<T> {
        ScopedRecords {
            records: self.records,
            selected: None,
        }
    }
}

impl<K: Ord, V> IndexedRecords<(K, V)> {
    pub fn from_map(
        records: BTreeMap<K, Record<V>>,
        modules: usize,
        cancel: &CancellationToken,
    ) -> Result<Self, TypeTransformError> {
        Self::new(
            records.into_iter().map(|(key, record)| Record {
                value: (key, record.value),
                modules: record.modules,
            }),
            modules,
            cancel,
        )
    }
}

pub(super) struct ScopedRecords<T> {
    records: Arc<[T]>,
    selected: Option<Vec<usize>>,
}

impl<T> ScopedRecords<T> {
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        let count = self.selected.as_ref().map_or(self.records.len(), Vec::len);
        (0..count)
            .map(|index| &self.records[self.selected.as_ref().map_or(index, |ids| ids[index])])
    }
}

impl<K: Ord, V> ScopedRecords<(K, V)> {
    pub fn get(&self, key: &K) -> Option<&V> {
        let index = match &self.selected {
            Some(indices) => indices
                .binary_search_by(|&index| self.records[index].0.cmp(key))
                .ok()
                .map(|index| indices[index]),
            None => self
                .records
                .binary_search_by(|(candidate, _)| candidate.cmp(key))
                .ok(),
        }?;
        Some(&self.records[index].1)
    }

    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.iter().map(|(_, value)| value)
    }
}

fn check(cancel: &CancellationToken) -> Result<(), TypeTransformError> {
    cancel.check().map_err(|_| TypeTransformError::Cancelled)
}
