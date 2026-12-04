//! Admission of fixed environments and body inputs from a checked dependency closure.

use self::source_registration::ProviderEvidence;
use crate::{
    CheckedAnalysis,
    collections::HashMap,
    compile_input::{
        body::{BodyKey, BodyRoot, CheckedBodyInput},
        declarations::{DeclarationHeaders, ImplementationInput},
        environment::CheckedEnvironment,
    },
    hir::{
        ids::{BodyOwner, HirOwner, ImplId, StaticId},
        item::{Item, function::FunctionImplementation as HirImplementation},
        origin::NodeOrigin,
    },
    imports::{SourceUnit, catalog::NamespaceCatalog},
    lower::LoweredModule,
    program::{CheckedProgram, exports::ProgramExports},
    semantic::signatures::FunctionImplementation,
    update_source::{self, SourceBudget, SourceEvidence},
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        ModuleIdentity,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences},
    },
    span::Span,
};
use kagari_source::source::SourceFile;
use kagari_types::declaration::{
    NativeDeclaration, TypeDeclaration, executable::ExecutableModule, path::HostPathDeclaration,
};

use std::{mem, sync::Arc};

mod source_paths;
mod source_registration;

/// Failure to admit a checked source closure for elaboration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmissionError {
    /// The caller interrupted admission; no compilation input is returned.
    Cancelled,
    /// The checked envelope lacks a required module/signature invariant.
    InvalidModule(&'static str),
    /// A source-declared Host type has no independent executable schema.
    MissingHostSchema(DefinitionId),
    /// A source-declared Native type has no independent executable storage evidence.
    MissingNativeStorage(DefinitionId),
    /// An authored Native implementation has no independent executable declaration.
    MissingNativeEvidence(DefinitionId),
    /// Static provenance exceeded its shared budget or contained a reference outside the checked closure.
    Provenance(DefinitionReferenceError),
    /// A source body lacks matching ownership or positive completion evidence.
    InvalidBody { key: BodyKey, reason: &'static str },
}

impl AdmissionError {
    pub(super) fn invalid_evidence(error: DefinitionReferenceError) -> Self {
        match error {
            DefinitionReferenceError::Cancelled => Self::Cancelled,
            DefinitionReferenceError::LimitExceeded => {
                Self::InvalidModule("definition reference limit exceeded")
            }
            DefinitionReferenceError::InvalidContract => {
                Self::InvalidModule("definition reference or contract missing from checked scope")
            }
        }
    }
}

fn require_definition(
    contains: &impl Fn(&DefinitionId) -> bool,
    id: &DefinitionId,
) -> Result<(), DefinitionReferenceError> {
    if contains(id) {
        Ok(())
    } else {
        Err(DefinitionReferenceError::InvalidContract)
    }
}

/// A module's fixed declaration environment and admitted body directory.
///
/// Function signatures explicitly distinguish script, native and required methods.
/// An absent body is never interpreted as native by lookup. Ordinary Script defaults
/// retain checked bodies; Native declarations retain only their static contracts.
pub struct CheckedModule<'a> {
    provider: ProviderEvidence,
    admitted_natives: Option<Arc<HashMap<DefinitionId, NativeDeclaration>>>,
    lowered: &'a LoweredModule,
    implementations: HashMap<ImplId, ImplementationInput<'a>>,
    environment: CheckedEnvironment<'a>,
    provenance: SourceEvidence,
    bodies: HashMap<BodyOwner, CheckedBodyInput<'a>>,
}

impl<'a> CheckedModule<'a> {
    /// Admitted Host schemas owned by this module, in checked definition scope.
    /// Other owners' schemas must be obtained from their defining modules.
    pub fn registered_host_schemas(&self) -> &[TypeDeclaration] {
        &self.provider.host_schemas
    }

    /// Admitted executable Host paths, not source member selections.
    pub fn registered_host_paths(&self) -> &[HostPathDeclaration] {
        &self.provider.host_paths
    }

    /// Executable evidence for an authored Native in the checked closure, keyed by its
    /// canonical definition. An inherited placement uses its authored default's ID.
    /// Bundled Core uses its separate binding contract.
    pub fn admitted_native_declaration(
        &self,
        declaration: &DefinitionId,
    ) -> Option<&NativeDeclaration> {
        self.admitted_natives.as_ref()?.get(declaration)
    }

    fn admit(
        module: &'a CheckedAnalysis,
        evidence: Option<&ExecutableModule>,
        contains: &impl Fn(&DefinitionId) -> bool,
        cancel: &CancellationToken,
        budget: &mut SourceBudget<'_>,
    ) -> Result<Self, AdmissionError> {
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        let unit = module.names.items.source_unit().copied();
        if unit != module.names.catalog.unit_for_lowering(&module.lowered) || unit.is_none() {
            return Err(AdmissionError::InvalidModule(
                "missing checked module source unit",
            ));
        }
        for declaration in &module.lowered.module.native_types {
            cancel.check().map_err(|_| AdmissionError::Cancelled)?;
            if !declaration.fields.is_empty() && !declaration.is_host {
                return Err(AdmissionError::InvalidModule(
                    "Native interface fields have no executable adapters",
                ));
            }
        }
        let provider = ProviderEvidence::admit(module, evidence, contains, cancel)?;
        let mut result = Self {
            provider,
            admitted_natives: None,
            lowered: &module.lowered,
            implementations: HashMap::default(),
            environment: CheckedEnvironment::new(module),
            provenance: SourceEvidence::default(),
            bodies: HashMap::default(),
        };
        result.admit_implementations(module, cancel)?;
        result.admit_functions(module, contains, cancel)?;
        result.admit_initializers(module, cancel)?;
        result.provenance = update_source::collect(module, budget)
            .and_then(|evidence| {
                evidence
                    .visit_definition_ids(&mut |id| require_definition(contains, id), cancel)?;
                Ok(evidence)
            })
            .map_err(|error| match error {
                DefinitionReferenceError::Cancelled => AdmissionError::Cancelled,
                error => AdmissionError::Provenance(error),
            })?;
        module
            .typed
            .type_table()
            .visit_body_definition_ids(|id| require_definition(contains, id), cancel)
            .map_err(AdmissionError::invalid_evidence)?;
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        Ok(result)
    }

    fn admit_implementations(
        &mut self,
        module: &'a CheckedAnalysis,
        cancel: &CancellationToken,
    ) -> Result<(), AdmissionError> {
        for implementation in &module.lowered.module.impls {
            cancel.check().map_err(|_| AdmissionError::Cancelled)?;
            let input = if implementation.trait_ref.is_some() {
                let declaration = module.declarations.impl_identity(implementation.id).ok_or(
                    AdmissionError::InvalidModule("implementation has no declaration identity"),
                )?;
                let signature = module
                    .aggregates
                    .implementation_signature(declaration)
                    .ok_or(AdmissionError::InvalidModule(
                        "implementation has no checked signature",
                    ))?;
                ImplementationInput::trait_implementation(signature)
            } else {
                ImplementationInput::inherent(
                    &module.lowered.module,
                    implementation,
                    &module.declarations,
                    module.typed.type_table(),
                )?
            };
            self.implementations.insert(implementation.id, input);
        }
        Ok(())
    }

    fn admit_functions(
        &mut self,
        module: &'a CheckedAnalysis,
        contains: &impl Fn(&DefinitionId) -> bool,
        cancel: &CancellationToken,
    ) -> Result<(), AdmissionError> {
        for function in &module.lowered.module.functions {
            cancel.check().map_err(|_| AdmissionError::Cancelled)?;
            let signature = module.typed.signatures().function(function.id).ok_or(
                AdmissionError::InvalidModule("function signature missing from checked module"),
            )?;
            let mut require_declaration = |id: &DefinitionId| require_definition(contains, id);
            for ty in signature
                .params
                .iter()
                .map(|param| &param.ty)
                .chain([&signature.return_type])
            {
                ty.visit_definition_ids(&mut require_declaration, cancel)
                    .map_err(AdmissionError::invalid_evidence)?;
            }
            if signature.return_type.is_unresolved()
                || signature
                    .params
                    .iter()
                    .any(|param| param.ty.is_unresolved())
            {
                return Err(AdmissionError::InvalidModule(
                    "unresolved callable signature",
                ));
            }
            let implementation_matches = match (&function.implementation, &signature.implementation)
            {
                (HirImplementation::Required, FunctionImplementation::Required)
                | (HirImplementation::Script(_), FunctionImplementation::Script) => true,
                (HirImplementation::Native(input), FunctionImplementation::Native(checked)) => {
                    input == checked
                }
                _ => false,
            };
            if !implementation_matches {
                return Err(AdmissionError::InvalidModule(
                    "function implementation and checked contract disagree",
                ));
            }
            let owner = BodyOwner::Function(function.id);
            if signature.params.len() != function.params.len()
                || signature
                    .params
                    .iter()
                    .zip(&function.params)
                    .any(|(typed, source)| {
                        typed.id != source.id
                            || typed.id.arena() != module.lowered.module.nodes.arena()
                            || typed.id.owner() != HirOwner::Body(owner)
                    })
            {
                return Err(AdmissionError::InvalidModule(
                    "parameter signature belongs to another body",
                ));
            }
            if let Some(root) = function.implementation.script_body() {
                if !module.typed.valid_bodies.contains(&function.id) {
                    return Err(AdmissionError::InvalidBody {
                        key: BodyKey::for_owner(module, owner),
                        reason: "function has no positive completion evidence",
                    });
                }
                self.bodies.insert(
                    owner,
                    CheckedBodyInput::new(module, owner, BodyRoot::Block(root))?,
                );
            }
        }
        Ok(())
    }

    fn admit_initializers(
        &mut self,
        module: &'a CheckedAnalysis,
        cancel: &CancellationToken,
    ) -> Result<(), AdmissionError> {
        for item in &module.lowered.module.statics {
            cancel.check().map_err(|_| AdmissionError::Cancelled)?;
            let owner = BodyOwner::Static(item.id);
            if !module.typed.valid_static_initializers.contains(&item.id) {
                return Err(AdmissionError::InvalidBody {
                    key: BodyKey::for_owner(module, owner),
                    reason: "static initializer has no positive completion evidence",
                });
            }
            self.bodies.insert(
                owner,
                CheckedBodyInput::new(module, owner, BodyRoot::Expression(item.initializer))?,
            );
        }
        for item in &module.lowered.module.consts {
            cancel.check().map_err(|_| AdmissionError::Cancelled)?;
            let owner = BodyOwner::Const(item.id);
            if self
                .environment
                .local_constant(item.id)
                .is_none_or(|constant| constant.ty.is_unresolved())
            {
                return Err(AdmissionError::InvalidBody {
                    key: BodyKey::for_owner(module, owner),
                    reason: "constant has no checked type and evaluated value",
                });
            }
            self.bodies.insert(
                owner,
                CheckedBodyInput::new(module, owner, BodyRoot::Expression(item.initializer))?,
            );
        }
        Ok(())
    }

    /// Borrows the authored source retained by this checked module.
    pub fn source(&self) -> &'a SourceFile {
        &self.lowered.source
    }

    /// Borrows immutable declaration contracts, separate from body nodes and facts.
    pub fn environment(&self) -> CheckedEnvironment<'a> {
        self.environment
    }

    /// Borrows declaration metadata without exposing the shared body node tables.
    pub fn headers(&self) -> DeclarationHeaders<'a> {
        DeclarationHeaders::new(&self.lowered.module)
    }

    /// Borrows authored ownership and checked static initializer evidence.
    ///
    /// HIR projects these facts once under the complete compilation's shared
    /// provenance budget. Function bodies contribute ownership only; static
    /// initializers retain lexical coordinates and local checked dependencies.
    /// Consumers validate this evidence against their emitted declaration inventory.
    pub fn provenance(&self) -> &SourceEvidence {
        &self.provenance
    }

    /// Returns the authored origin for an admitted declaration slot.
    pub fn declaration_origin(&self, item: Item) -> Option<NodeOrigin> {
        self.lowered.module.item_origin(item)
    }

    /// Returns a declaration's authored source extent, or `None` for an absent local slot.
    ///
    /// Plain item IDs require this module's context; they cannot detect a coincident
    /// numeric slot from another module. Use canonical identities across modules.
    pub fn declaration_span(&self, item: Item) -> Option<Span> {
        self.declaration_origin(item)?.source_span()
    }

    /// Borrows the checked receiver/binder contract of a local implementation header.
    ///
    /// Includes inherent implementations with no methods. `ImplId` is module-local;
    /// use the returned canonical declaration identity when crossing module boundaries.
    pub fn implementation(&self, id: ImplId) -> Option<&ImplementationInput<'a>> {
        self.implementations.get(&id)
    }

    /// Finds a source body; callers inspect the signature implementation for bodyless declarations.
    pub fn body(&self, key: BodyKey) -> Option<CheckedBodyInput<'a>> {
        let body = *self.bodies.get(&key.owner)?;
        let body = if let Some(closure) = key.closure {
            body.closure(closure)?
        } else {
            body
        };
        (body.key() == key).then_some(body)
    }

    /// Finds the admitted root body for a module-local declaration owner.
    ///
    /// Returns `None` for required/native declarations without a source body.
    /// Use [`Self::body`] with the resulting key for lowering-checked nested lookups.
    pub fn body_for(&self, owner: BodyOwner) -> Option<CheckedBodyInput<'a>> {
        self.bodies.get(&owner).copied()
    }

    /// Returns a static initializer's authored extent for stable lexical coordinates.
    ///
    /// This includes source grouping, which need not equal the lowered expression
    /// node's extent. Absent module-local static slots return `None`.
    pub fn static_initializer_span(&self, id: StaticId) -> Option<Span> {
        self.bodies.get(&BodyOwner::Static(id))?;
        self.lowered
            .module
            .statics
            .get(id.index())
            .filter(|item| item.id == id)?
            .initializer_span
    }

    /// Visits admitted bodies; order is unspecified and does not define execution order.
    pub fn bodies(&self) -> impl Iterator<Item = CheckedBodyInput<'a>> + '_ {
        self.bodies.values().copied()
    }
}

/// Fixed environments and source-body inputs for a complete checked dependency closure.
///
/// The borrowed lifetime retains the original immutable proof and source storage.
/// Construction accepts only a checked closure, then verifies body completion and
/// source ownership. It cannot be assembled from independent headers and body facts.
/// Native/required declarations keep their explicit signature implementation kind.
/// No source analysis, type inference or execution is performed by this object.
///
/// This is the HIR-to-elaboration contract; the compiler's short-lived expanded
/// body is a separate representation for MIR construction.
///
/// # Examples
///
/// Read a function's structural tail expression, checked type and original source
/// from the same admitted body. `echo` has a block root; the parameter reference
/// `value` is its tail expression. The type is a separate fact keyed by that
/// expression's ID, and its span indexes the retained source revision.
///
/// ```
/// use kagari_common::cancellation::CancellationToken;
/// use kagari_hir::{
///     analysis::AnalysisDatabase,
///     compile_input::{body::BodyRoot, program::CheckedCompilation},
///     hir::ids::BodyOwner,
///     types::TypeId,
/// };
/// use kagari_source::source_database::{SourceDatabase, SourceLayer};
/// use kagari_types::scalar::BuiltinType;
///
/// let mut sources = SourceDatabase::default();
/// let file = sources.set(
///     "echo.kgr",
///     "fn echo(value: i32) -> i32 { value }".into(),
///     SourceLayer::Base,
/// ).unwrap();
/// let cancel = CancellationToken::default();
/// let mut database = AnalysisDatabase::default();
/// let snapshot = database.snapshot(sources.snapshot(), &cancel).unwrap();
/// let program = snapshot.check_program(file, &cancel).unwrap();
/// let input = CheckedCompilation::from_program(&program, &cancel).unwrap();
/// let module = input.module(input.root()).unwrap();
/// let function = module.headers().functions.iter()
///     .find(|function| function.name == "echo").unwrap();
/// let body = module.body_for(BodyOwner::Function(function.id)).unwrap();
/// let BodyRoot::Block(root) = body.root() else { panic!("function block") };
/// let tail = body.block(root).unwrap().tail_expr.unwrap();
/// assert_eq!(body.expression_facts(tail).unwrap().ty,
///            Some(TypeId::Builtin(BuiltinType::I32)));
/// let span = body.expression_span(tail).unwrap();
/// assert_eq!(&module.source().text()[span.start..span.end], "value");
/// ```
///
/// Recovery analysis can still expose useful facts after errors, but cannot create
/// this input. Node lookups through an admitted body reject IDs from foreign owners
/// and lowerings instead of interpreting their numeric slots in the current module.
pub struct CheckedCompilation<'a> {
    catalog: &'a NamespaceCatalog,
    modules: Vec<CheckedModule<'a>>,
    root: &'a ModuleIdentity,
    by_identity: HashMap<&'a ModuleIdentity, usize>,
    dependencies: HashMap<&'a ModuleIdentity, &'a [ModuleIdentity]>,
    exports: &'a ProgramExports,
}

impl<'a> CheckedCompilation<'a> {
    /// Admits all bodies of an already checked source dependency closure.
    ///
    /// # Errors
    ///
    /// Returns [`AdmissionError::Cancelled`] if interrupted, or
    /// [`AdmissionError::MissingHostSchema`], [`AdmissionError::MissingNativeStorage`] or
    /// [`AdmissionError::MissingNativeEvidence`] for authored declarations that need
    /// independent evidence. Reserved owner-local Native bindings instead match the
    /// independent Runtime ABI. Inconsistent completion, signatures or ownership return
    /// invalid-module/body errors. Body fact references must name declarations in the
    /// consuming module's reachable closure. Static provenance validation shares one
    /// traversal budget across the closure; undeclared references or exhaustion return
    /// [`AdmissionError::Provenance`].
    ///
    /// Failure returns no partial input. Admission never drops invalid unreachable
    /// bodies to admit a program, and does not repeat source type checking.
    pub fn from_program(
        program: &'a CheckedProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, AdmissionError> {
        Self::from_program_with_provider_evidence(program, &[], cancel)
    }

    /// Admit a checked program against independent, callback-free provider evidence.
    ///
    /// Each key must be a unique source module identity in `program`'s checked closure.
    /// The record must name that canonical module and cover its authored Native
    /// implementations and Host schemas. References must name declarations in the checked dependency closure. Trait
    /// defaults have one record, regardless of inheriting impls.
    /// Names, exports and dependency edges come exclusively from `program`.
    /// Admission does not establish that a Runtime has a matching installation.
    ///
    /// # Errors
    ///
    /// In addition to the errors of [`Self::from_program`], rejects duplicate or foreign
    /// owners, mismatched signatures/schemas, and invalid callable or path contracts.
    pub fn from_program_with_provider_evidence(
        program: &'a CheckedProgram,
        evidence: &[(&ModuleIdentity, &ExecutableModule)],
        cancel: &CancellationToken,
    ) -> Result<Self, AdmissionError> {
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        let mut providers = HashMap::default();
        for &(owner, provider) in evidence {
            cancel.check().map_err(|_| AdmissionError::Cancelled)?;
            if program.dependencies(owner).is_none() {
                return Err(AdmissionError::InvalidModule(
                    "provider owner outside checked closure",
                ));
            }
            if providers.insert(owner, provider).is_some() {
                return Err(AdmissionError::InvalidModule("duplicate provider owner"));
            }
        }
        let mut modules = Vec::with_capacity(program.modules().len());
        let mut dependencies = HashMap::default();
        let mut by_identity = HashMap::default();
        let mut root = None;
        let mut budget = SourceBudget::new(cancel);
        for module in program.modules() {
            cancel.check().map_err(|_| AdmissionError::Cancelled)?;
            let identity = module.lowered.source.module_identity();
            if module
                .declarations
                .root()
                .is_none_or(|root| root.module() != identity)
            {
                return Err(AdmissionError::InvalidModule(
                    "module identity missing from checked scope",
                ));
            }
            let edges = program
                .dependencies(identity)
                .ok_or(AdmissionError::InvalidModule(
                    "dependency directory missing module",
                ))?;
            for edge in edges {
                cancel.check().map_err(|_| AdmissionError::Cancelled)?;
                if program.dependencies(edge).is_none() {
                    return Err(AdmissionError::InvalidModule(
                        "dependency outside checked closure",
                    ));
                }
            }
            if by_identity.insert(identity, modules.len()).is_some() {
                return Err(AdmissionError::InvalidModule(
                    "duplicate checked module identity",
                ));
            }
            dependencies.insert(identity, edges);
            let admitted = CheckedModule::admit(
                module,
                providers.get(identity).copied(),
                &|id| module.aggregates.includes_module(id.module()) && program.declares(id),
                cancel,
                &mut budget,
            )?;
            if module.lowered.source.id() == program.root().lowered.source.id() {
                root = Some(identity);
            }
            modules.push(admitted);
        }
        source_paths::validate(&modules, cancel)?;
        let mut admitted_natives = HashMap::default();
        for module in &mut modules {
            for (id, native) in mem::take(&mut module.provider.natives) {
                cancel.check().map_err(|_| AdmissionError::Cancelled)?;
                if admitted_natives.insert(id, native).is_some() {
                    return Err(AdmissionError::InvalidModule(
                        "duplicate authored Native owner",
                    ));
                }
            }
        }
        if !admitted_natives.is_empty() {
            let admitted_natives = Arc::new(admitted_natives);
            for module in &mut modules {
                module.admitted_natives = Some(Arc::clone(&admitted_natives));
            }
        }
        cancel.check().map_err(|_| AdmissionError::Cancelled)?;
        Ok(Self {
            catalog: &program.root().names.catalog,
            modules,
            root: root.ok_or(AdmissionError::InvalidModule("root absent from closure"))?,
            by_identity,
            dependencies,
            exports: program.exports(),
        })
    }

    /// Looks up a logical module only among the admitted members of this closure.
    pub fn module(&self, identity: &ModuleIdentity) -> Option<&CheckedModule<'a>> {
        self.modules.get(*self.by_identity.get(identity)?)
    }

    /// Looks up a source unit, rejecting stale or foreign source addresses before
    /// callers use its local declaration slots.
    pub fn source_module(&self, unit: SourceUnit) -> Option<&CheckedModule<'a>> {
        let module = self.module(self.catalog.module_for_unit(&unit)?)?;
        unit.matches(module.lowered, self.catalog).then_some(module)
    }

    /// Returns the root module's identity in this fixed closure.
    pub fn root(&self) -> &'a ModuleIdentity {
        self.root
    }

    /// Visits modules in the checked closure's deterministic order, including cycles once.
    pub fn modules(&self) -> &[CheckedModule<'a>] {
        &self.modules
    }

    /// Looks up direct dependency edges; foreign module identities return `None`.
    pub fn dependencies(&self, module: &ModuleIdentity) -> Option<&'a [ModuleIdentity]> {
        self.dependencies.get(module).copied()
    }

    /// Borrows checked public bindings and the separately selected root entry point.
    pub fn exports(&self) -> &'a ProgramExports {
        self.exports
    }
}

#[cfg(test)]
mod tests;
