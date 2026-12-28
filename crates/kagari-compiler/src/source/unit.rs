//! Canonical library metadata derived from admitted source, before concrete
//! instance scheduling. Imported metadata is compared with a fresh projection
//! of the independently rechecked unit. It is never executable evidence.

pub mod receiving;

use crate::source::{
    admission::{AdmissionError, CheckedCompilation, CheckedModule},
    lower::{MirLoweringError, module_contract},
    provenance::update::{SourceBodyKind, SourceEvidence, library},
};
use blake3::Hasher;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        ModuleIdentity, PackageId,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
        wire::{DefinitionEncoding, PortableDefinitionError, PortableDefinitionTable},
    },
};
use kagari_exec::{
    canonical,
    exec_types::{ModuleContract, wire::module::ModuleContractRecord},
    record_io::Buffer,
    type_wire::WireType,
};
use kagari_hir::{
    hir::{item::function::FunctionKind, writeability::Writeability},
    imports::{BindingOrigin, NamespaceId, ResolvedTarget, bindings::LookupOutcome},
};
use kagari_sema::resolver::resolved::ResolvedName;
use kagari_types::{names::NameNamespace, ty::Ty, visibility::Visibility};
use serde::Serialize;
use std::collections::BTreeSet;

/// Canonical compiler records and the subset digest used for semantic reuse.
#[derive(Debug)]
pub struct Projection {
    /// Ordered declaration and template sections.
    pub metadata: Vec<u8>,
    /// Ordinary implementation edges in the same module order.
    pub implementation: Vec<u8>,
    /// Digest of declaration and template sections only. Dependency selections,
    /// configuration and implementation identity remain separate inputs.
    pub interface: [u8; 32],
}

/// No metadata is returned on cancellation, missing inputs or failed projection.
#[derive(Debug, thiserror::Error)]
pub enum UnitError {
    #[error("checked library admission failed: {0:?}")]
    Admission(AdmissionError),
    #[error("library metadata projection cancelled")]
    Cancelled,
    #[error("selected library root is absent from the checked program")]
    MissingPackage,
    #[error("library metadata exceeds compiler limits")]
    Limit,
    #[error("invalid checked library metadata")]
    Invalid,
    #[error("library declaration projection failed: {0:?}")]
    Lowering(Box<MirLoweringError>),
}

impl From<AdmissionError> for UnitError {
    fn from(error: AdmissionError) -> Self {
        Self::Admission(error)
    }
}

impl From<DefinitionReferenceError> for UnitError {
    fn from(error: DefinitionReferenceError) -> Self {
        match error {
            DefinitionReferenceError::Cancelled => Self::Cancelled,
            DefinitionReferenceError::LimitExceeded => Self::Limit,
            DefinitionReferenceError::InvalidContract => Self::Invalid,
        }
    }
}

impl From<PortableDefinitionError> for UnitError {
    fn from(error: PortableDefinitionError) -> Self {
        match error {
            PortableDefinitionError::RecordLimit => Self::Limit,
            PortableDefinitionError::Cancelled => Self::Cancelled,
            _ => Self::Invalid,
        }
    }
}

/// Project one checked package, including private requirements of its templates.
///
/// The interface conservatively retains all nonlocal declarations and all
/// generic and default method templates. Ordinary functions contribute their
/// signatures to the interface and their checked references only to the
/// implementation section. Consumers must still validate the paired records.
/// Returns an error on missing root, inconsistent evidence, limits or cancellation.
pub fn project(
    checked: &CheckedCompilation<'_>,
    package: &PackageId,
    cancel: &CancellationToken,
) -> Result<Projection, UnitError> {
    check_cancel(cancel)?;
    if checked
        .module(&ModuleIdentity::root(package.clone()))
        .is_none()
    {
        return Err(UnitError::MissingPackage);
    }
    let mut modules = Vec::new();
    for module in checked.modules() {
        check_cancel(cancel)?;
        if module.source().module_identity().package() == package {
            modules.push(module);
        }
    }
    render(modules, |owner| checked.dependencies(owner), cancel)
}

fn render<'a>(
    mut modules: Vec<&CheckedModule<'_>>,
    dependencies: impl Fn(&ModuleIdentity) -> Option<&'a [ModuleIdentity]>,
    cancel: &CancellationToken,
) -> Result<Projection, UnitError> {
    modules.sort_unstable_by_key(|module| module.source().module_identity());
    let mut metadata = Output(Vec::new());
    let mut implementation = Output(Vec::new());
    let mut interface = Hasher::new_derive_key("kagari library checked interface");
    metadata.record(&modules.len())?;
    for module in modules {
        check_cancel(cancel)?;
        let owner = module.source().module_identity();
        let (templates, mut ordinary) = library::collect(module.checked_analysis(), cancel)?;
        let start = metadata.0.len();
        metadata.declarations(module, &templates, cancel)?;
        for chunk in metadata.0[start..].chunks(64 * 1024) {
            check_cancel(cancel)?;
            interface.update(chunk);
        }
        for body in &module.provenance().bodies {
            check_cancel(cancel)?;
            if body.kind == SourceBodyKind::StaticInitializer {
                ordinary.bodies.push(body.clone());
            }
        }
        let dependencies = dependencies(owner).ok_or(UnitError::Invalid)?;
        implementation.implementation(dependencies, &ordinary, cancel)?;
    }
    check_cancel(cancel)?;
    Ok(Projection {
        metadata: metadata.0,
        implementation: implementation.0,
        interface: *interface.finalize().as_bytes(),
    })
}

fn root(owner: &ModuleIdentity) -> Result<DefinitionId, UnitError> {
    DefinitionId::root(owner.clone()).map_err(|_| UnitError::Limit)
}

// Executable exports only include runtime-bindable leaves reachable from
// the entry package. Preserve compiler-visible names in every library module,
// including re-exported constants, variants and open type aliases. A unit
// constructor is the Value entry for the same struct definition.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Export {
    name: String,
    namespace: NameNamespace,
    target: DefinitionId,
}

fn exports(
    module: &CheckedModule<'_>,
    cancel: &CancellationToken,
) -> Result<BTreeSet<Export>, UnitError> {
    let checked = module.checked_analysis();
    let catalog = &checked.names.catalog;
    let unit = catalog
        .unit_for_lowering(&checked.lowered)
        .ok_or(UnitError::Invalid)?;
    let (_, names) = catalog
        .namespace_scope(&NamespaceId::Module(unit))
        .ok_or(UnitError::Invalid)?;
    let mut exports = BTreeSet::new();
    for name in names.spellings() {
        check_cancel(cancel)?;
        for namespace in NameNamespace::ALL {
            let Some((candidates, _)) = names.candidates(name, namespace) else {
                continue;
            };
            for candidate in candidates {
                check_cancel(cancel)?;
                if candidate.visibility != Visibility::Public
                    || matches!(
                        candidate.origin,
                        BindingOrigin::Package(_) | BindingOrigin::Prelude(_)
                    )
                {
                    continue;
                }
                let LookupOutcome::Resolved(target) = &candidate.resolution else {
                    return Err(UnitError::Invalid);
                };
                let target = match target {
                    ResolvedTarget::Source(source)
                    | ResolvedTarget::UnitConstructor(source)
                    | ResolvedTarget::Namespace(NamespaceId::Associated(source)) => catalog
                        .source_definition(source)
                        .ok_or(UnitError::Invalid)?
                        .clone(),
                    ResolvedTarget::Namespace(id) => {
                        root(catalog.module_for_namespace(id).ok_or(UnitError::Invalid)?)?
                    }
                };
                exports.insert(Export {
                    name: name.to_owned(),
                    namespace,
                    target,
                });
            }
        }
    }
    Ok(exports)
}

fn declarations(
    module: &CheckedModule<'_>,
    cancel: &CancellationToken,
) -> Result<ModuleContract, UnitError> {
    let mut contract = module_contract(module, cancel).map_err(|error| match error {
        MirLoweringError::Cancelled => UnitError::Cancelled,
        other => UnitError::Lowering(Box::new(other)),
    })?;
    // Local function identities belong to their enclosing body template.
    let mut locals = BTreeSet::new();
    for function in &module.headers().functions {
        check_cancel(cancel)?;
        if matches!(function.kind, FunctionKind::Local { .. }) {
            locals.insert(
                module
                    .environment()
                    .definition(ResolvedName::Function(function.id))
                    .ok_or(UnitError::Invalid)?,
            );
        }
    }
    contract
        .named_declarations
        .retain(|item| !locals.contains(&item.declaration));
    Ok(contract)
}

// Keep the two definition dictionaries independent. Adding a reference to
// an ordinary function must never renumber a template's symbolic operands.
#[derive(Default)]
struct Names(BTreeSet<DefinitionId>);

impl Names {
    fn collect(
        &mut self,
        value: &impl DefinitionReferences,
        cancel: &CancellationToken,
    ) -> Result<(), UnitError> {
        value.visit_definition_ids(
            &mut |id| {
                self.0.insert(id.clone());
                Ok(())
            },
            cancel,
        )?;
        Ok(())
    }

    fn encode(&self) -> Result<DefinitionEncoding, UnitError> {
        Ok(PortableDefinitionTable::encode(&self.0)?)
    }
}

struct Output(Vec<u8>);

impl Output {
    fn record(&mut self, value: &impl Serialize) -> Result<(), UnitError> {
        canonical::write(&mut Buffer::new(&mut self.0, usize::MAX), value)
            .map_err(|_| UnitError::Limit)
    }

    fn declarations(
        &mut self,
        module: &CheckedModule<'_>,
        templates: &SourceEvidence,
        cancel: &CancellationToken,
    ) -> Result<(), UnitError> {
        let owner = root(module.source().module_identity())?;
        let items = declarations(module, cancel)?;
        let exports = exports(module, cancel)?;
        let mut names = Names::default();
        names.0.insert(owner.clone());
        names
            .0
            .extend(exports.iter().map(|item| item.target.clone()));
        names.collect(&items, cancel)?;
        names.collect(templates, cancel)?;
        // The executable ABI stores only public statics. A template can also
        // access a private cell, including its checked mutability and type.
        let mut statics = Vec::new();
        for item in &module.headers().statics {
            check_cancel(cancel)?;
            if item.owner.is_some() || item.visibility == Visibility::Public {
                continue;
            }
            let env = module.environment();
            let id = env
                .definition(ResolvedName::Static(item.id))
                .ok_or(UnitError::Invalid)?;
            let ty = env
                .signatures()
                .static_type(item.id)
                .ok_or(UnitError::Invalid)?;
            names.0.insert(id.clone());
            names.collect(ty, cancel)?;
            statics.push((id, item, ty));
        }
        let encoding = names.encode()?;
        self.record(&encoding.table)?;
        self.record(&encoding.reference(&owner)?)?;
        self.record(&ModuleContractRecord::encode(&items, &encoding, cancel)?)?;
        self.record(&exports.len())?;
        for item in exports {
            check_cancel(cancel)?;
            self.record(&(
                item.name,
                item.namespace as u8,
                encoding.reference(&item.target)?,
            ))?;
        }
        self.record(&statics.len())?;
        for (id, item, ty) in statics {
            self.record(&(
                encoding.reference(id)?,
                item.visibility,
                item.writeability == Writeability::Var,
            ))?;
            self.ty(ty, &encoding, cancel)?;
        }
        self.bodies(templates, &encoding, cancel)
    }

    fn implementation(
        &mut self,
        dependencies: &[ModuleIdentity],
        ordinary: &SourceEvidence,
        cancel: &CancellationToken,
    ) -> Result<(), UnitError> {
        let mut edges = BTreeSet::new();
        for dependency in dependencies {
            check_cancel(cancel)?;
            edges.insert(root(dependency)?);
        }
        let mut names = Names::default();
        names.0.extend(edges.iter().cloned());
        names.collect(ordinary, cancel)?;
        let encoding = names.encode()?;
        self.record(&encoding.table)?;
        self.record(&edges.len())?;
        for edge in edges {
            check_cancel(cancel)?;
            self.record(&encoding.reference(&edge)?)?;
        }
        self.bodies(ordinary, &encoding, cancel)
    }

    fn ty(
        &mut self,
        ty: &Ty,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<(), UnitError> {
        let ty = WireType::encode(ty, encoding, cancel).map_err(DefinitionReferenceError::from)?;
        self.record(&ty)
    }

    fn bodies(
        &mut self,
        evidence: &SourceEvidence,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<(), UnitError> {
        self.record(&evidence.bodies.len())?;
        for body in &evidence.bodies {
            check_cancel(cancel)?;
            self.record(&(
                encoding.reference(&body.declaration)?,
                body.kind as u8,
                body.tokens.len(),
            ))?;
            for token in &body.tokens {
                check_cancel(cancel)?;
                self.record(&(token.kind.clone() as u32, &token.text))?;
            }
            self.record(&body.facts.len())?;
            for fact in &body.facts {
                check_cancel(cancel)?;
                self.record(&(
                    fact.site.start,
                    fact.site.end,
                    fact.kind as u8,
                    fact.targets.len(),
                ))?;
                for target in &fact.targets {
                    self.record(&encoding.reference(target)?)?;
                }
                self.record(&fact.types.len())?;
                for ty in &fact.types {
                    self.ty(ty, encoding, cancel)?;
                }
                self.record(&fact.related.len())?;
                for related in &fact.related {
                    self.record(&(related.start, related.end))?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::common::{bare_compilation, bare_program};

    #[test]
    fn specialization_and_symbolic_calls_have_distinct_dependencies() {
        let source = include_str!("../../tests/fixtures/library-unit.kgr");
        let compile = |text: &str| {
            let program = bare_program(text);
            let checked = bare_compilation(&program);
            project(
                &checked,
                checked.root().package(),
                &CancellationToken::default(),
            )
            .unwrap()
        };
        let initial = compile(source);
        let trivia = compile(
            &source
                .replace("adjust(value)", "adjust( /* argument */ value )")
                .replace("hidden::POINTS", "hidden:: /* constant */ POINTS"),
        );
        assert_eq!(initial.metadata, trivia.metadata);
        assert_eq!(initial.implementation, trivia.implementation);
        assert_eq!(initial.interface, trivia.interface);

        let ordinary = compile(&source.replace(
            "    hidden::POINTS",
            "    fn fallback() -> i32 { 2 } fallback()",
        ));
        assert_eq!(initial.interface, ordinary.interface);
        assert_eq!(initial.metadata, ordinary.metadata);
        assert_ne!(initial.implementation, ordinary.implementation);
        for (before, after) in [
            ("score();", "score() + 2;"),
            ("score() + 1", "score() + 2"),
            ("as REWARD", "as AWARD"),
        ] {
            let revised = compile(&source.replace(before, after));
            assert_ne!(initial.interface, revised.interface, "{before}");
        }
    }
}
