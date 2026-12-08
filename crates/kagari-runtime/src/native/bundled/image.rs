//! Exact selector correspondence for one independently verified bundled image.
#[cfg(any(test, feature = "legacy-test-support"))]
use crate::native::assembly::authoring::PendingBinding;
use crate::{
    error::RuntimeError,
    native::{
        binding::NativeResult,
        bundled::{Binding, CompactBinding, Target},
        catalog::{DeclarationCatalog, source::check_cancel},
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity,
        definition::{DefinitionId, DefinitionSegment},
    },
};
use kagari_exec::declarations::NativeDeclaration;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Display,
};

#[derive(Default)]
pub(super) struct ImageMap {
    pub(super) providers: BTreeSet<ModuleIdentity>,
    bindings: BTreeMap<(ModuleIdentity, Target), DefinitionId>,
}

impl ImageMap {
    pub(super) fn parse(text: &str) -> NativeResult<(u64, Self)> {
        let mut lines = text
            .lines()
            .enumerate()
            .filter(|(_, line)| !line.starts_with('#'));
        let fingerprint = lines
            .next()
            .and_then(|(_, line)| line.strip_prefix("image\t"))
            .and_then(|hash| u64::from_str_radix(hash, 16).ok())
            .ok_or_else(|| conflict("missing binding map image fingerprint"))?;
        let mut map = Self::default();
        for (index, line) in lines {
            let invalid = || {
                conflict(format!(
                    "invalid or repeated map entry at line {}",
                    index + 1
                ))
            };
            let fields = line.split('\t').collect::<Vec<_>>();
            let [kind, package, module, rest @ ..] = fields.as_slice() else {
                return Err(invalid());
            };
            let owner = ModuleIdentity::new(*package, module.split("::"))
                .map_err(|error| conflict(format!("map entry at line {}: {error}", index + 1)))?;
            owner.validate_source().map_err(|_| invalid())?;
            let inserted = match (*kind, rest) {
                ("provider", []) => map.providers.insert(owner),
                ("fn", [name, occurrence]) if map.providers.contains(&owner) => {
                    let target = Target::Function((*name).into());
                    let function =
                        segment(DefinitionKind::Function, name, occurrence).ok_or_else(invalid)?;
                    map.bind(owner, target, [function])
                }
                ("method", [header, method, occurrence, member])
                    if map.providers.contains(&owner) =>
                {
                    let target = Target::Method {
                        header: (*header).into(),
                        method: (*method).into(),
                    };
                    let implementation =
                        segment(DefinitionKind::Impl, "", occurrence).ok_or_else(invalid)?;
                    let method =
                        segment(DefinitionKind::Method, method, member).ok_or_else(invalid)?;
                    map.bind(owner, target, [implementation, method])
                }
                _ => false,
            };
            if !inserted {
                return Err(invalid());
            }
        }
        Ok((fingerprint, map))
    }

    fn bind<'a>(
        &mut self,
        owner: ModuleIdentity,
        target: Target,
        segments: impl IntoIterator<Item = DefinitionSegment<'a>>,
    ) -> bool {
        let Ok(declaration) = DefinitionId::from_segments(owner.clone(), segments) else {
            return false;
        };
        self.bindings.insert((owner, target), declaration).is_none()
    }
}

fn segment<'a>(
    kind: DefinitionKind,
    name: &'a str,
    occurrence: &str,
) -> Option<DefinitionSegment<'a>> {
    Some(DefinitionSegment {
        kind,
        name,
        occurrence: occurrence.parse().ok()?,
    })
}

pub(super) fn conflict(message: impl Display) -> RuntimeError {
    RuntimeError::metadata_conflict(format!("bundled provider image: {message}"))
}

pub(super) struct SelectedBinding {
    pub(super) target: Target,
    pub(super) declaration: NativeDeclaration,
    #[cfg(any(test, feature = "legacy-test-support"))]
    pub(super) pending: PendingBinding,
    pub(super) compact: Option<CompactBinding>,
}

impl ImageMap {
    pub(super) fn omit(&mut self, owner: &ModuleIdentity) {
        self.providers.remove(owner);
        self.bindings.retain(|(module, _), _| module != owner);
    }

    // An omitted optional owner grants no adapter authority, but the map must
    // still correspond exactly to that owner's declarations in the image.
    pub(super) fn omit_checked(
        &mut self,
        owner: &ModuleIdentity,
        targets: &mut BTreeMap<DefinitionId, NativeDeclaration>,
        cancel: &CancellationToken,
    ) -> NativeResult<()> {
        for ((module, _), id) in &self.bindings {
            check_cancel(cancel)?;
            if module == owner && targets.remove(id).is_none() {
                return Err(conflict(format_args!(
                    "missing or repeated omitted Native target {id:?}"
                )));
            }
        }
        if targets.keys().any(|id| id.module() == owner) {
            return Err(conflict(format_args!(
                "unmatched omitted Native targets for {owner}"
            )));
        }
        self.omit(owner);
        Ok(())
    }

    #[cfg(any(test, feature = "legacy-test-support"))]
    pub(super) fn select(
        self,
        adapters: impl IntoIterator<Item = (ModuleIdentity, Vec<Binding>)>,
        targets: BTreeMap<DefinitionId, NativeDeclaration>,
        catalog: &DeclarationCatalog,
        cancel: &CancellationToken,
    ) -> NativeResult<Vec<(NativeDeclaration, PendingBinding)>> {
        Ok(self
            .authorize(adapters, targets, catalog, cancel)?
            .into_iter()
            .map(|selected| (selected.declaration, selected.pending))
            .collect())
    }

    pub(super) fn authorize(
        mut self,
        adapters: impl IntoIterator<Item = (ModuleIdentity, Vec<Binding>)>,
        mut targets: BTreeMap<DefinitionId, NativeDeclaration>,
        catalog: &DeclarationCatalog,
        cancel: &CancellationToken,
    ) -> NativeResult<Vec<SelectedBinding>> {
        let mut bindings = Vec::new();
        for (owner, adapters) in adapters {
            check_cancel(cancel)?;
            if !self.providers.contains(&owner) {
                return Err(conflict(format!("missing provider owner {owner}")));
            }
            for Binding {
                target,
                pending,
                requirements,
                host_policy,
                compact,
            } in adapters
            {
                check_cancel(cancel)?;
                let key = (owner.clone(), target);
                let path = self.bindings.remove(&key).ok_or_else(|| {
                    conflict(format!("unmapped selector {:?} in {}", key.1, key.0))
                })?;
                let declaration = targets.remove(&path).ok_or_else(|| {
                    conflict(format!(
                        "missing or repeated checked Native target {path:?}"
                    ))
                })?;
                if host_policy != declaration.function.host_policy {
                    return Err(conflict(format!("Host policy mismatch for {path:?}")));
                }
                let expected = match requirements {
                    Some(configure) => configure(&declaration.function.signature, catalog)?,
                    None => Vec::new(),
                };
                if expected != declaration.callable_requirements {
                    return Err(conflict(format!(
                        "callable requirements mismatch for {path:?}"
                    )));
                }
                #[cfg(not(any(test, feature = "legacy-test-support")))]
                drop(pending);
                bindings.push(SelectedBinding {
                    target: key.1,
                    declaration,
                    #[cfg(any(test, feature = "legacy-test-support"))]
                    pending,
                    compact,
                });
            }
        }
        if !(self.bindings.is_empty() && targets.is_empty()) {
            return Err(conflict("unmatched selectors or checked Native targets"));
        }
        Ok(bindings)
    }
}
