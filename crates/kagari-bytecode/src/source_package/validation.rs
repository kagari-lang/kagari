//! Reconcile complete source inventories with verified body and native origins.
use crate::source_package::SourcePackageError;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity, definition::DefinitionId, references::check_cancel,
    },
};
use kagari_exec::{
    source::{
        AuthoredDeclaration, AuthoredKind, ExecutableOrigin, ExecutableSource, SourcePackage,
        checked_text_fingerprint, manifest::SourceManifest,
    },
    updates::SourceRecord,
};
use std::collections::{HashMap, HashSet};

/// Check common authored records and associations against backend-owned provenance.
pub(crate) fn validate_records<'a>(
    package: &SourcePackage,
    manifest: &SourceManifest,
    modules: impl Iterator<Item = &'a ModuleIdentity>,
    sources: &[SourceRecord],
    expected: &[ExecutableSource],
    cancel: &CancellationToken,
) -> Result<(), SourcePackageError> {
    let modules = modules.collect::<HashSet<_>>();
    let mut origins = HashSet::new();
    let mut document_modules = Vec::with_capacity(package.documents.len());
    for document in &package.documents {
        check_cancel(cancel)?;
        if document.uri.is_empty()
            || document.modules.is_empty()
            || document.fingerprint != checked_text_fingerprint(&document.text, cancel)?
        {
            return Err(SourcePackageError::InvalidDocument);
        }
        let mut modules = HashSet::new();
        for module in &document.modules {
            check_cancel(cancel)?;
            if !modules.insert(module) || !origins.insert((module, &document.uri)) {
                return Err(SourcePackageError::InvalidDocument);
            }
        }
        document_modules.push(modules);
    }
    let mut declarations = HashMap::new();
    let mut used_origins = HashSet::new();
    for declaration in &package.declarations {
        check_cancel(cancel)?;
        let document = package
            .documents
            .get(declaration.document as usize)
            .ok_or(SourcePackageError::InvalidDocument)?;

        let text = document
            .text
            .get(declaration.range.start..declaration.range.end)
            .filter(|text| !text.is_empty())
            .ok_or(SourcePackageError::InvalidDocument)?;
        if checked_text_fingerprint(text, cancel)? != declaration.fingerprint {
            return Err(SourcePackageError::InvalidDocument);
        }
        let view = &declaration.declaration;
        if !document_modules[declaration.document as usize].contains(view.module()) {
            return Err(SourcePackageError::InvalidDocument);
        }
        if !modules.contains(view.module())
            || !kind_matches(declaration.kind, view.kind())
            || declarations
                .insert(&declaration.declaration, declaration)
                .is_some()
        {
            return Err(SourcePackageError::DeclarationMismatch);
        }
        used_origins.insert((view.module(), &document.uri));
    }
    if used_origins != origins {
        return Err(SourcePackageError::InvalidDocument);
    }
    for source in sources {
        check_cancel(cancel)?;
        if !declarations.contains_key(&source.declaration) {
            return Err(SourcePackageError::DeclarationMismatch);
        }
    }
    if manifest.documents.len() != package.documents.len()
        || manifest.declarations.len() != package.declarations.len()
    {
        return Err(SourcePackageError::DeclarationMismatch);
    }
    for (anchor, document) in manifest.documents.iter().zip(&package.documents) {
        check_cancel(cancel)?;
        if anchor.modules != document.modules
            || anchor.uri != document.uri
            || anchor.byte_length != document.text.len() as u64
            || anchor.fingerprint != document.fingerprint
        {
            return Err(SourcePackageError::InvalidDocument);
        }
    }
    for anchor in &manifest.declarations {
        check_cancel(cancel)?;
        if declarations.get(&anchor.declaration).copied() != Some(anchor) {
            return Err(SourcePackageError::DeclarationMismatch);
        }
    }
    let expected = expected
        .iter()
        .map(|record| {
            (
                (&record.target, record.origin),
                (record.authored.as_ref(), record.native_binding.as_ref()),
            )
        })
        .collect::<HashMap<_, _>>();
    if expected.len() != package.executables.len() {
        return Err(SourcePackageError::OriginMismatch);
    }
    let mut seen = HashSet::new();
    for record in &package.executables {
        check_cancel(cancel)?;
        let key = (&record.target, record.origin);
        if !seen.insert(key)
            || expected.get(&key)
                != Some(&(record.authored.as_ref(), record.native_binding.as_ref()))
        {
            return Err(SourcePackageError::OriginMismatch);
        }
        if let Some(authored) = &record.authored {
            validate_body_owner(&declarations, authored, record.origin)?;
        } else if !matches!(
            record.origin,
            ExecutableOrigin::Native | ExecutableOrigin::Intrinsic
        ) {
            return Err(SourcePackageError::OriginMismatch);
        }
    }
    Ok(())
}

fn kind_matches(kind: AuthoredKind, identity: Option<DefinitionKind>) -> bool {
    match kind {
        AuthoredKind::Function
        | AuthoredKind::AsyncFunction
        | AuthoredKind::Native
        | AuthoredKind::Required => matches!(
            identity,
            Some(DefinitionKind::Function | DefinitionKind::Method)
        ),
        AuthoredKind::Constant => identity == Some(DefinitionKind::Const),
        AuthoredKind::StaticInitializer => identity == Some(DefinitionKind::Static),
        AuthoredKind::Declaration => !matches!(
            identity,
            None | Some(
                DefinitionKind::Function
                    | DefinitionKind::Method
                    | DefinitionKind::Const
                    | DefinitionKind::Static
            )
        ),
    }
}

fn validate_body_owner(
    declarations: &HashMap<&DefinitionId, &AuthoredDeclaration>,
    authored: &DefinitionId,
    origin: ExecutableOrigin,
) -> Result<(), SourcePackageError> {
    let kind = declarations
        .get(&authored)
        .ok_or(SourcePackageError::OriginMismatch)?
        .kind;
    let valid = match origin {
        ExecutableOrigin::Native => kind == AuthoredKind::Native,
        ExecutableOrigin::Intrinsic => false,
        ExecutableOrigin::StaticInitializer => kind == AuthoredKind::StaticInitializer,
        ExecutableOrigin::Named => {
            matches!(kind, AuthoredKind::Function | AuthoredKind::AsyncFunction)
        }
        ExecutableOrigin::Closure
        | ExecutableOrigin::Async
        | ExecutableOrigin::Resume
        | ExecutableOrigin::Adapter => matches!(
            kind,
            AuthoredKind::Function | AuthoredKind::AsyncFunction | AuthoredKind::StaticInitializer
        ),
    };
    if valid {
        Ok(())
    } else {
        Err(SourcePackageError::OriginMismatch)
    }
}
