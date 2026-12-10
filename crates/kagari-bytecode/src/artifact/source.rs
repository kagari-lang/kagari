//! Project source associations only from independently verified Compact facts.

use crate::{
    program::CompactProgram,
    source_package::{SourcePackageError, validation::validate_records},
    verify::VerifiedCompactProgram,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
        wire::{
            DefinitionEncoding, MAX_PORTABLE_IDENTITY_RECORDS, PortableDefinitionError,
            PortableDefinitionTable,
        },
    },
};
use kagari_exec::{
    source::{
        AuthoredDeclaration, ExecutableOrigin, ExecutableSource, MAX_SOURCE_BYTES, SourcePackage,
        manifest::SourceManifest,
    },
    updates::BodyClassification,
};
use std::collections::{HashMap, HashSet, hash_map::Entry};

pub(super) struct Inventory<'a> {
    program: &'a CompactProgram,
    pub(super) manifest: &'a SourceManifest,
    pub(super) executables: Vec<ExecutableSource>,
}

impl<'a> Inventory<'a> {
    pub(super) fn new(
        verified: &'a VerifiedCompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, SourcePackageError> {
        check_cancel(cancel)?;
        let program = verified.program();
        let manifest = program
            .source_manifest
            .as_ref()
            .ok_or(SourcePackageError::MissingManifest)?;
        Ok(Self {
            program,
            manifest,
            executables: executable_sources(program, manifest, cancel)?,
        })
    }

    pub(super) fn validate(
        &self,
        package: &SourcePackage,
        cancel: &CancellationToken,
    ) -> Result<(), SourcePackageError> {
        // Declaration extents may overlap. Bound total hash work in addition
        // to the distinct text size, before hashing any candidate extents.
        let mut extent_bytes = MAX_SOURCE_BYTES;
        for declaration in &package.declarations {
            check_cancel(cancel)?;
            extent_bytes = extent_bytes
                .checked_sub(
                    declaration
                        .range
                        .end
                        .saturating_sub(declaration.range.start),
                )
                .ok_or(DefinitionReferenceError::LimitExceeded)?;
        }
        validate_records(
            package,
            self.manifest,
            self.program.modules.iter().map(|module| &module.identity),
            &self.program.update_evidence.sources,
            &self.executables,
            cancel,
        )?;
        check_cancel(cancel)?;
        Ok(())
    }
}

fn executable_sources(
    program: &CompactProgram,
    manifest: &SourceManifest,
    cancel: &CancellationToken,
) -> Result<Vec<ExecutableSource>, SourcePackageError> {
    let evidence = &program.update_evidence;
    let mut owners = HashMap::new();
    for source in &evidence.sources {
        for body in &source.bodies {
            check_cancel(cancel)?;
            owners.insert(body, &source.declaration);
        }
    }
    let mut result = Vec::with_capacity(evidence.bodies.len());
    for body in &evidence.bodies {
        check_cancel(cancel)?;
        let target = &body.requirement.origin;
        // Both classification and the exact authored owner of a placement
        // (including a materialized default) were reconciled by verification.
        let origin = match body.classification {
            BodyClassification::Named(_) => ExecutableOrigin::Named,
            BodyClassification::Closure(_) => ExecutableOrigin::Closure,
            BodyClassification::Async(_) => ExecutableOrigin::Async,
            BodyClassification::Resume(_) => ExecutableOrigin::Resume,
            BodyClassification::StaticInitializer(_) => ExecutableOrigin::StaticInitializer,
            BodyClassification::IntrinsicAdapter(_) => ExecutableOrigin::Intrinsic,
            BodyClassification::Adapter(_) => return Err(SourcePackageError::OriginMismatch),
        };
        let authored = match (origin, owners.get(target)) {
            (ExecutableOrigin::Intrinsic, None) => None,
            (ExecutableOrigin::Intrinsic, Some(_)) | (_, None) => {
                return Err(SourcePackageError::OriginMismatch);
            }
            (_, Some(authored)) => Some((*authored).clone()),
        };
        result.push(ExecutableSource {
            target: target.clone(),
            authored,
            native_binding: None,
            origin,
        });
    }

    let mut authored = HashSet::new();
    for anchor in &manifest.declarations {
        check_cancel(cancel)?;
        authored.insert(&anchor.declaration);
    }
    let mut natives = HashMap::new();
    for module in &program.modules {
        for import in &module.native_imports {
            check_cancel(cancel)?;
            // The same checked application can be carried by multiple importers.
            match natives.entry(&import.instance) {
                Entry::Occupied(previous) if *previous.get() != &import.binding => {
                    return Err(SourcePackageError::OriginMismatch);
                }
                Entry::Occupied(_) => continue,
                Entry::Vacant(entry) => entry.insert(&import.binding),
            };
            result.push(ExecutableSource {
                target: import.instance.clone(),
                authored: authored
                    .contains(&import.instance.declaration)
                    .then(|| import.instance.declaration.clone()),
                native_binding: Some(import.binding.clone()),
                origin: ExecutableOrigin::Native,
            });
        }
    }
    Ok(result)
}

/// Both sides use the same implicit portable table. On read, derive it from the
/// verified executable, never a second candidate-supplied identity dictionary.
pub(super) fn encoding(
    declarations: &[AuthoredDeclaration],
    executables: &[ExecutableSource],
    cancel: &CancellationToken,
) -> Result<DefinitionEncoding, SourcePackageError> {
    let mut references = HashSet::new();
    let mut visit = |id: &DefinitionId| {
        check_cancel(cancel)?;
        let mut current = Some(id);
        while let Some(id) = current {
            if !references.insert(id.clone()) {
                break;
            }
            if references.len() > MAX_PORTABLE_IDENTITY_RECORDS {
                return Err(DefinitionReferenceError::LimitExceeded);
            }
            current = id.parent();
        }
        Ok(())
    };
    for declaration in declarations {
        visit(&declaration.declaration)?;
    }
    for executable in executables {
        executable.target.visit_definition_ids(&mut visit, cancel)?;
        for id in executable.authored.iter().chain(&executable.native_binding) {
            visit(id)?;
        }
    }
    let encoding = PortableDefinitionTable::encode(&references).map_err(definition_error)?;
    check_cancel(cancel)?;
    Ok(encoding)
}

pub(super) fn definition_error(error: PortableDefinitionError) -> DefinitionReferenceError {
    match error {
        PortableDefinitionError::RecordLimit | PortableDefinitionError::InvalidIdentity(_) => {
            DefinitionReferenceError::LimitExceeded
        }
        PortableDefinitionError::InvalidRecord | PortableDefinitionError::InvalidReference => {
            DefinitionReferenceError::InvalidContract
        }
    }
}
