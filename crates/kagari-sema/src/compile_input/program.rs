//! Checked declaration environments and body inputs from a source dependency closure.

use crate::{
    CheckedAnalysis,
    analysis::error::AnalysisError,
    compile_input::{
        body::{BodyKey, CheckedBodyInput},
        declarations::ImplementationInput,
        environment::CheckedEnvironment,
    },
    program::CheckedProgram,
    semantic::signatures::FunctionImplementation,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences},
    },
    observe,
    parallel::try_for_each_ordered,
    span::Span,
};
use kagari_hir::{
    collections::HashMap,
    hir::{
        ids::{BodyOwner, HirOwner, ImplId, StaticId},
        item::{
            Item, Module, ModuleItems,
            function::{Function, FunctionImplementation as HirImplementation},
        },
    },
    imports::{SourceItem, declared::DeriveRequest},
};
use kagari_source::source::SourceFile;
use std::{borrow::Cow, num::NonZeroUsize};

/// Failure to form compiler-facing source inputs from a checked program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceInputError {
    /// The caller interrupted validation; no source inputs are returned.
    Cancelled,
    /// The checked envelope lacks a required module or signature invariant.
    InvalidModule(&'static str),
    /// A source signature query failed to prepare its semantic environment.
    Preparation(AnalysisError),
    /// A source body lacks matching ownership or positive completion evidence.
    InvalidBody { key: BodyKey, reason: &'static str },
}

impl From<AnalysisError> for SourceInputError {
    fn from(error: AnalysisError) -> Self {
        match error {
            AnalysisError::Cancelled => Self::Cancelled,
            error => Self::Preparation(error),
        }
    }
}

impl SourceInputError {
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

/// A source module's fixed declaration environment and checked body directory.
///
/// It borrows one member of a checked program, not independent headers and body
/// facts. Function signatures distinguish script, native and required methods;
/// an absent source body does not determine the implementation kind.
/// Body lookups reject IDs from foreign owners and lowerings.
///
/// # Example
///
/// `echo` has a block root whose tail is the parameter reference `value`. Its type
/// is a separate fact keyed by the expression ID; its span indexes the same source.
///
/// ```
/// use kagari_base::cancellation::CancellationToken;
/// use kagari_hir::hir::ids::BodyOwner;
/// use kagari_sema::{db::SemanticDb, compile_input::{body::BodyRoot, program::CheckedSourceModule}};
/// use kagari_source::source_database::{SourceDatabase, SourceLayer};
/// use kagari_types::{scalar::BuiltinType, ty::Ty};
///
/// let mut sources = SourceDatabase::default();
/// let file = sources.set(
///     "echo.kgr",
///     "fn echo(value: i32) -> i32 { value }".into(),
///     SourceLayer::Base,
/// ).unwrap();
/// let cancel = CancellationToken::default();
/// let mut database = SemanticDb::default();
/// let snapshot = database.snapshot(sources.snapshot(), &cancel).unwrap();
/// let program = snapshot.check_program(file, &cancel).unwrap();
/// let modules = CheckedSourceModule::for_program(&program, &cancel).unwrap();
/// let module = modules.iter().find(|module| module.source().id() == file).unwrap();
/// let function = module.headers().functions.iter()
///     .find(|function| function.name == "echo").unwrap();
/// let body = module.body_for(BodyOwner::Function(function.id)).unwrap();
/// let BodyRoot::Block(root) = body.root() else { panic!("function block") };
/// let tail = body.block(root).unwrap().tail_expr().unwrap();
/// assert_eq!(body.expression_facts(tail).unwrap().ty,
///            Some(Ty::builtin(BuiltinType::I32)));
/// let span = body.expression_span(tail).unwrap();
/// assert_eq!(&module.source().text()[span.start..span.end], "value");
/// ```
pub struct CheckedSourceModule<'a> {
    analysis: &'a CheckedAnalysis,
    implementations: HashMap<ImplId, ImplementationInput<'a>>,
    environment: CheckedEnvironment<'a>,
}

/// A generated body borrows the checked implementation, Core slot and
/// original type sites from one defining module. It has no authored body ID.
pub struct DerivedMethod<'a> {
    pub request: &'a DeriveRequest,
    pub implementation: &'a DefinitionId,
    pub slot: &'a DefinitionId,
    module: &'a Module,
}

impl DerivedMethod<'_> {
    /// Type site of a declared struct field or an enum payload in declaration order.
    /// Both indices must come from this receiver's checked aggregate signature.
    pub fn member_span(&self, variant: Option<usize>, slot: usize) -> Span {
        let headers = &self.module.headers;
        let ty = match (self.request.owner, variant) {
            (SourceItem::Struct(id), None) => headers.structs[id.index()].fields[slot].ty,
            (SourceItem::Enum(id), Some(arm)) => {
                headers.enums[id.index()].variants[arm].payload[slot]
            }
            _ => unreachable!("member of the checked derive receiver"),
        };
        self.module.type_ref_span(ty)
    }

    /// Declaration site of the checked enum variant at this ordinal.
    pub fn variant_span(&self, variant: usize) -> Span {
        let SourceItem::Enum(id) = self.request.owner else {
            unreachable!("variant of a checked enum")
        };
        let variant = &self.module.headers.enums[id.index()].variants[variant];
        self.module.variant_site(variant.id).full
    }
}

impl<'a> CheckedSourceModule<'a> {
    /// Verifies source inputs for all members in [`CheckedProgram::modules`] order.
    ///
    /// No partial input is returned. This verifies signatures, body completion and
    /// ownership without rechecking source types. References in callable signatures
    /// and body facts must name declarations reachable from their owning module.
    ///
    /// # Errors
    ///
    /// Returns [`SourceInputError::Cancelled`] if interrupted, or an invalid-module
    /// or invalid-body error if the checked program lacks required source facts.
    pub fn for_program(
        program: &'a CheckedProgram,
        cancel: &CancellationToken,
    ) -> Result<Vec<Self>, SourceInputError> {
        Self::for_program_with_jobs(program, NonZeroUsize::MIN, cancel)
    }

    /// Check all members with the current compiler request's worker budget.
    pub fn for_program_with_jobs(
        program: &'a CheckedProgram,
        jobs: NonZeroUsize,
        cancel: &CancellationToken,
    ) -> Result<Vec<Self>, SourceInputError> {
        let _stage = observe::span("sema.admit");
        cancel.check().map_err(|_| SourceInputError::Cancelled)?;
        let mut modules = Vec::with_capacity(program.modules().len());
        try_for_each_ordered(
            jobs,
            program.modules().iter(),
            |_: &mut (), module| Self::member(program, module, cancel),
            |module| {
                modules.push(module);
                Ok(())
            },
        )?;
        cancel.check().map_err(|_| SourceInputError::Cancelled)?;
        observe::count("sema.admitted_modules", modules.len());
        let _ = program.admitted.set(());
        Ok(modules)
    }

    /// Check selected members against their own complete dependency scopes.
    /// Partial projections do not certify an executable program or update baseline.
    pub fn for_members(
        program: &'a CheckedProgram,
        mut selected: impl FnMut(&CheckedAnalysis) -> bool,
        cancel: &CancellationToken,
    ) -> Result<Vec<Self>, SourceInputError> {
        let _stage = observe::span("sema.admit");
        let mut modules = Vec::new();
        for module in program.modules() {
            cancel.check().map_err(|_| SourceInputError::Cancelled)?;
            if selected(module) {
                modules.push(Self::member(program, module, cancel)?);
            }
        }
        cancel.check().map_err(|_| SourceInputError::Cancelled)?;
        observe::count("sema.admitted_modules", modules.len());
        Ok(modules)
    }

    fn member(
        program: &'a CheckedProgram,
        module: &'a CheckedAnalysis,
        cancel: &CancellationToken,
    ) -> Result<Self, SourceInputError> {
        cancel.check().map_err(|_| SourceInputError::Cancelled)?;
        let file = module.lowered.source.id();
        let fresh = program
            .pending
            .as_ref()
            .is_none_or(|owners| owners.contains_key(&file));
        let pending = program
            .pending
            .as_ref()
            .map(|owners| owners.get(&file).map_or(&[][..], Vec::as_slice));
        let scope = if pending.is_some_and(<[_]>::is_empty) {
            None
        } else {
            Some(
                program
                    .definition_scope_from(module, cancel)
                    .map_err(|_| SourceInputError::Cancelled)?,
            )
        };
        Self::check(
            module,
            &|id| scope.as_ref().is_some_and(|contains| contains(id)),
            pending,
            fresh,
            cancel,
        )
    }

    fn check(
        module: &'a CheckedAnalysis,
        contains: &impl Fn(&DefinitionId) -> bool,
        pending: Option<&[BodyOwner]>,
        fresh: bool,
        cancel: &CancellationToken,
    ) -> Result<Self, SourceInputError> {
        cancel.check().map_err(|_| SourceInputError::Cancelled)?;
        let unit = module.names.items.source_unit().copied();
        if unit != module.names.catalog.unit_for_lowering(&module.lowered) || unit.is_none() {
            return Err(SourceInputError::InvalidModule(
                "missing checked module source unit",
            ));
        }
        if module
            .declarations
            .root()
            .is_none_or(|root| root.module() != module.lowered.source.module_identity())
        {
            return Err(SourceInputError::InvalidModule(
                "module identity missing from checked scope",
            ));
        }
        let mut result = Self {
            analysis: module,
            implementations: HashMap::default(),
            environment: CheckedEnvironment::new(module),
        };
        if fresh {
            for header in &module.lowered.module.headers.impls {
                cancel.check().map_err(|_| SourceInputError::Cancelled)?;
                let input = result.project_implementation(header.id)?;
                result.implementations.insert(header.id, input);
            }
        }
        if let Some(owners) = pending {
            for &owner in owners {
                cancel.check().map_err(|_| SourceInputError::Cancelled)?;
                if let BodyOwner::Function(id) = owner {
                    result.check_function(
                        &module.lowered.module.headers.functions[id.index()],
                        contains,
                        cancel,
                    )?;
                } else {
                    result.check_initializer(owner)?;
                }
                if let Some(body) = module.typed.body(owner) {
                    body.visit_definition_ids(|id| require_definition(contains, id), cancel)
                        .map_err(SourceInputError::invalid_evidence)?;
                }
            }
        } else {
            for function in &module.lowered.module.headers.functions {
                result.check_function(function, contains, cancel)?;
            }
            for owner in result.initializers() {
                cancel.check().map_err(|_| SourceInputError::Cancelled)?;
                result.check_initializer(owner)?;
            }
            module
                .typed
                .type_table()
                .visit_body_definition_ids(|id| require_definition(contains, id), cancel)
                .map_err(SourceInputError::invalid_evidence)?;
        }
        Ok(result)
    }

    fn project_implementation(
        &self,
        id: ImplId,
    ) -> Result<ImplementationInput<'a>, SourceInputError> {
        let module = self.analysis;
        let implementation = module
            .lowered
            .module
            .headers
            .impls
            .get(id.index())
            .ok_or(SourceInputError::InvalidModule("unknown implementation"))?;
        Ok(if implementation.trait_ref.is_some() {
            let declaration = module.declarations.impl_identity(implementation.id).ok_or(
                SourceInputError::InvalidModule("implementation has no declaration identity"),
            )?;
            let signature = module
                .aggregates
                .implementation_signature(declaration)
                .ok_or(SourceInputError::InvalidModule(
                    "implementation has no checked signature",
                ))?;
            ImplementationInput::trait_implementation(signature)
        } else {
            ImplementationInput::inherent(
                &module.lowered.module,
                implementation,
                &module.declarations,
                module.typed.type_table().signature_facts(),
            )?
        })
    }

    fn check_function(
        &self,
        function: &Function,
        contains: &impl Fn(&DefinitionId) -> bool,
        cancel: &CancellationToken,
    ) -> Result<(), SourceInputError> {
        let module = self.analysis;
        cancel.check().map_err(|_| SourceInputError::Cancelled)?;
        let signature = module.typed.signatures().function(function.id).ok_or(
            SourceInputError::InvalidModule("function signature missing from checked module"),
        )?;
        if signature.has_unresolved_types() {
            return Err(SourceInputError::InvalidModule(
                "unresolved callable signature",
            ));
        }
        let mut require_declaration = |id: &DefinitionId| require_definition(contains, id);
        // Walk the original bound targets: generic targets keep their declaring binder,
        // including inherited binders shadowed by the callable's own parameters.
        for ty in signature
            .params
            .iter()
            .map(|param| &param.ty)
            .chain([&signature.return_type])
            .chain(signature.bounds.keys())
        {
            ty.visit_definition_ids(&mut require_declaration, cancel)
                .map_err(SourceInputError::invalid_evidence)?;
        }
        for bound in signature.bounds.values().flatten() {
            bound
                .visit_definition_ids(&mut require_declaration, cancel)
                .map_err(SourceInputError::invalid_evidence)?;
        }

        let implementation_matches = matches!(
            (function.implementation, signature.implementation),
            (
                HirImplementation::Required,
                FunctionImplementation::Required
            ) | (HirImplementation::Script, FunctionImplementation::Script)
                | (HirImplementation::Native, FunctionImplementation::Native)
        );
        if !implementation_matches {
            return Err(SourceInputError::InvalidModule(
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
            return Err(SourceInputError::InvalidModule(
                "parameter signature belongs to another body",
            ));
        }
        if function.implementation == HirImplementation::Script {
            if !module.typed.body_is_valid(BodyOwner::Function(function.id)) {
                return Err(SourceInputError::InvalidBody {
                    key: BodyKey::for_owner(module, owner),
                    reason: "function has no positive completion evidence",
                });
            }
            CheckedBodyInput::new(module, owner)?;
        } else if module.lowered.module.nodes.body_root(owner).is_some() {
            return Err(SourceInputError::InvalidBody {
                key: BodyKey::for_owner(module, owner),
                reason: "non-script function has a declaration body root",
            });
        }
        Ok(())
    }

    fn initializers(&self) -> impl Iterator<Item = BodyOwner> + '_ {
        let headers = self.headers();
        headers
            .statics
            .iter()
            .map(|s| BodyOwner::Static(s.id))
            .chain(headers.consts.iter().map(|c| BodyOwner::Const(c.id)))
    }

    fn check_initializer(&self, owner: BodyOwner) -> Result<(), SourceInputError> {
        let module = self.analysis;
        let reason = match owner {
            BodyOwner::Static(_) if !module.typed.body_is_valid(owner) => {
                Some("static initializer has no positive completion evidence")
            }
            BodyOwner::Const(id)
                if self
                    .environment
                    .local_constant(id)
                    .is_none_or(|c| c.ty.is_unresolved()) =>
            {
                Some("constant has no checked type and evaluated value")
            }
            _ => None,
        };
        if let Some(reason) = reason {
            return Err(SourceInputError::InvalidBody {
                key: BodyKey::for_owner(module, owner),
                reason,
            });
        }
        CheckedBodyInput::new(module, owner)?;
        Ok(())
    }

    /// Borrows the authored source retained by this checked module.
    pub fn source(&self) -> &'a SourceFile {
        &self.analysis.lowered.source
    }

    /// Borrows the underlying immutable analysis for consumers that need the exact checked owner.
    pub fn checked_analysis(&self) -> &'a CheckedAnalysis {
        self.analysis
    }

    /// Borrows immutable declaration contracts, separate from body nodes and facts.
    pub fn environment(&self) -> CheckedEnvironment<'a> {
        self.environment
    }

    /// Borrows declaration metadata without exposing the shared body node tables.
    pub fn headers(&self) -> &'a ModuleItems {
        &self.analysis.lowered.module.headers
    }

    /// Resolves an impl-owned method definition to its generated body input.
    /// A marker, an authored method or a definition from another module has no such input.
    pub fn derived_method(&self, target: &DefinitionId) -> Option<DerivedMethod<'a>> {
        let declarations = self.environment.declarations();
        let request = declarations.derived_impl(target.parent()?)?;
        let (implementation, slot) = declarations.implicit_slot(target)?;
        Some(DerivedMethod {
            request,
            implementation,
            slot,
            module: &self.analysis.lowered.module,
        })
    }

    /// Function-local cells in this source arena, independent of current reads.
    pub fn local_statics(&self, owner: BodyOwner) -> &'a [StaticId] {
        self.analysis.lowered.module.nodes.local_statics(owner)
    }

    /// Returns a declaration's authored source extent, or `None` for an absent local slot.
    ///
    /// Plain item IDs require this module's context; they cannot detect a coincident
    /// numeric slot from another module. Use canonical identities across modules.
    pub fn declaration_span(&self, item: Item) -> Option<Span> {
        Some(self.analysis.lowered.module.get_item_site(item)?.full)
    }

    /// Returns the checked receiver/binder contract of a local implementation header.
    ///
    /// Includes inherent implementations with no methods. `ImplId` is module-local;
    /// use the returned canonical declaration identity when crossing module boundaries.
    /// An unchanged input projects the requested header from its original
    /// checked facts on demand. Unknown or incomplete headers are rejected.
    pub fn implementation(
        &self,
        id: ImplId,
    ) -> Result<Cow<'_, ImplementationInput<'a>>, SourceInputError> {
        match self.implementations.get(&id) {
            Some(checked) => Ok(Cow::Borrowed(checked)),
            None => self.project_implementation(id).map(Cow::Owned),
        }
    }

    /// Finds a source body; callers inspect the signature implementation for bodyless declarations.
    pub fn body(&self, key: BodyKey) -> Option<CheckedBodyInput<'a>> {
        let body = self.body_for(key.owner)?;
        let body = if let Some(closure) = key.closure {
            body.closure(closure)?
        } else {
            body
        };
        (body.key() == key).then_some(body)
    }

    /// Finds the checked root body for a module-local declaration owner.
    ///
    /// Returns `None` for required/native declarations without a source body.
    /// Use [`Self::body`] with the resulting key for lowering-checked nested lookups.
    pub fn body_for(&self, owner: BodyOwner) -> Option<CheckedBodyInput<'a>> {
        CheckedBodyInput::new(self.analysis, owner).ok()
    }

    /// Returns a static initializer's authored extent for stable lexical coordinates.
    ///
    /// This includes source grouping, which need not equal the lowered expression
    /// node's extent. Absent module-local static slots return `None`.
    pub fn static_initializer_span(&self, id: StaticId) -> Option<Span> {
        self.body_for(BodyOwner::Static(id))?;
        self.analysis.lowered.module.static_initializer_span(id)
    }

    /// Visits checked bodies; order is unspecified and does not define execution order.
    pub fn bodies(&self) -> impl Iterator<Item = CheckedBodyInput<'a>> + '_ {
        self.headers()
            .functions
            .iter()
            .filter(|f| f.implementation == HirImplementation::Script)
            .map(|f| BodyOwner::Function(f.id))
            .chain(self.initializers())
            .map(|owner| self.body_for(owner).expect("admitted body"))
    }
}

#[cfg(test)]
mod tests;
