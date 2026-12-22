use crate::source::{
    admission::{CheckedCompilation, CheckedModule},
    lower::{
        BoxingProofs, MirLoweringError, ModuleLoweringInputs, ScopedCatalog,
        changes::Applications,
        instances::{lexical_sites::LexicalSites, state::InstanceState},
        layouts::LayoutRoot,
        recursion::{CallAncestry, ForeignCallOrigins, MAX_RECURSIVE_APPLICATIONS},
        scope_module_catalog,
    },
};
use indexmap::IndexMap;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId, references::DefinitionReferenceError},
    observe,
    span::Span,
};
use kagari_exec::{
    abi::representation::{ValueType, semantic_representation},
    exec_types::{
        ClosureKind, ConcreteFunctionIdentity, GeneratedEntry, InterfaceTableApplication,
        MAX_EXECUTABLE_NESTING,
        bridges::{InterfaceTableKey, ProtocolHelper},
    },
    native_import::NativeImport,
    statics::StaticDescriptor,
    updates::BodyClassification,
};
use kagari_hir::hir::{
    ids::{BodyOwner, ExprId, FunctionId, StaticId},
    item::Item,
};
use kagari_mir::{
    ids::InstanceId,
    passes::{OptLevel, PassOptions},
};
use kagari_sema::{
    aggregates::{
        CatalogView,
        implementations::{
            ImplementationSearchContext, ImplementationSearchError, ImplementationSearchLimits,
        },
        traits::MethodDefault,
    },
    resolver::resolved::ResolvedName,
    semantic::signatures::FunctionImplementation,
    typeck::GenericBounds,
    types::{NamedGenericParam, NominalTyExt, TyExt, TypeSubstitution},
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{
    arithmetic::OverflowPolicy,
    language::Protocol,
    ty::{NominalTy, Ty, TyKind},
};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    ptr,
};

use key::InstanceKey;

mod callables;
mod calls;
mod coercions;
mod constants;
mod constructions;
mod function_values;
mod host_fields;
mod interface_coercions;
mod key;
mod lexical_sites;
pub(crate) mod methods;
mod native;
mod native_methods;
mod operation_dependencies;
mod requests;
mod results;
pub(crate) mod selection;
pub(super) mod state;
mod statics;

#[derive(Debug, Clone)]
pub struct MirLoweringOptions {
    /// Runtime integer semantics, resolved independently of optimization.
    pub overflow: OverflowPolicy,
    /// Bounded optimization of the normalized SSA product.
    pub optimization: PassOptions,
    pub max_type_nodes: usize,
    pub max_type_depth: usize,
    pub cancel: CancellationToken,
}

impl MirLoweringOptions {
    pub(crate) fn check_application(
        &self,
        catalog: &CatalogView<'_>,
        parameters: &[NamedGenericParam],
        bounds: &GenericBounds,
        arguments: &[Ty],
    ) -> Result<(), MirLoweringError> {
        let limits = ImplementationSearchLimits {
            max_checks: self.max_type_nodes,
            max_depth: self.max_type_depth,
        };
        if !catalog.closed_application_valid(parameters, bounds, arguments, limits, &self.cancel)? {
            return Err(MirLoweringError::MissingBinding(
                "requested application does not satisfy source bounds",
            ));
        }
        Ok(())
    }

    pub(crate) fn resolve_application(
        &self,
        catalog: &CatalogView<'_>,
        ty: &Ty,
    ) -> Result<Ty, ImplementationSearchError> {
        if !ty.contains_projection() {
            return Ok(ty.clone());
        }
        catalog.normalize_application(
            ty,
            ImplementationSearchContext {
                assumptions: &GenericBounds::default(),
                limits: ImplementationSearchLimits {
                    max_checks: self.max_type_nodes,
                    max_depth: self.max_type_depth,
                },
                cancel: &self.cancel,
            },
        )
    }
}

impl Default for MirLoweringOptions {
    fn default() -> Self {
        Self {
            overflow: OverflowPolicy::Checked,
            optimization: PassOptions {
                level: OptLevel::None,
            },
            max_type_nodes: 8192,
            max_type_depth: 64,
            cancel: CancellationToken::default(),
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct Instance {
    pub classification: InstanceClassification,
    pub callable: Option<CallableInstance>,
    /// Declaring module for a named body, or the originating adapter call site.
    pub origin: Option<ModuleIdentity>,
    pub id: InstanceId,
    pub body: InstanceBody,
    pub key: InstanceKey,
    pub substitution: TypeSubstitution,
    pub closure: Option<ExprId>,
    pub protocol: Option<(Protocol, Ty)>,
}

/// Chosen at source/planner creation, never from capture count or generated spelling.
#[derive(Debug, Clone)]
pub(super) enum InstanceClassification {
    Named(DefinitionId),
    Closure(ConcreteFunctionIdentity),
    Async(ConcreteFunctionIdentity),
    Resume(ConcreteFunctionIdentity),
    Adapter(ConcreteFunctionIdentity),
    IntrinsicAdapter,
    StaticInitializer(DefinitionId),
}

impl InstanceClassification {
    pub fn lower(&self, identity: &ConcreteFunctionIdentity) -> BodyClassification {
        match self {
            Self::Named(id) => BodyClassification::Named(id.clone()),
            Self::Closure(owner) => BodyClassification::Closure(owner.clone()),
            Self::Async(owner) => BodyClassification::Async(owner.clone()),
            Self::Resume(owner) => BodyClassification::Resume(owner.clone()),
            Self::Adapter(owner) => BodyClassification::Adapter(owner.clone()),
            Self::IntrinsicAdapter => BodyClassification::IntrinsicAdapter(identity.clone()),
            Self::StaticInitializer(id) => BodyClassification::StaticInitializer(id.clone()),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) enum InstanceBody {
    Function(FunctionId),
    Derived(Span),
    Static(StaticId),
    Protocol(Span),
}

impl InstanceBody {
    pub fn owner(self) -> Option<BodyOwner> {
        match self {
            Self::Function(id) => Some(BodyOwner::Function(id)),
            Self::Static(id) => Some(BodyOwner::Static(id)),
            Self::Derived(_) | Self::Protocol(_) => None,
        }
    }

    pub fn function(self) -> Option<FunctionId> {
        match self {
            Self::Function(id) => Some(id),
            Self::Derived(_) | Self::Static(_) | Self::Protocol(_) => None,
        }
    }

    /// An authored location when available, otherwise an unlocated diagnostic anchor.
    /// The fallback must never be used as authored-source or debug-origin evidence.
    pub fn diagnostic_span(self, module: &CheckedModule<'_>) -> Span {
        let item = match self {
            Self::Function(id) => Item::Function(id),
            Self::Static(id) => Item::Static(id),
            Self::Derived(span) | Self::Protocol(span) => return span,
        };
        module
            .declaration_span(item)
            .expect("admitted instance declaration")
    }
}

/// The binders used to request a named function and, for Script, its body.
/// Inherited defaults need a separate substitution into the declaring trait.
struct NamedFunction<'a> {
    generic_params: &'a [NamedGenericParam],
    bounds: &'a GenericBounds,
    script: Option<InstanceBody>,
}

impl<'a> NamedFunction<'a> {
    fn lookup(
        module: &CheckedModule<'a>,
        catalog: &CatalogView<'a>,
        declaration: &DefinitionId,
    ) -> Result<Option<Self>, MirLoweringError> {
        if let Some(ResolvedName::Function(id)) = module
            .environment()
            .declarations()
            .definition_target(declaration)
        {
            return Self::authored(module, id).map(Some);
        }
        let Some(derived) = module.derived_method(declaration) else {
            return Ok(None);
        };
        let implementation = catalog
            .implementation_signature(derived.implementation)
            .ok_or(MirLoweringError::MissingBinding("derived implementation"))?;
        Ok(Some(Self {
            generic_params: &implementation.generic_params,
            bounds: &implementation.bounds,
            script: Some(InstanceBody::Derived(derived.request.site)),
        }))
    }

    fn authored(
        module: &CheckedModule<'a>,
        function: FunctionId,
    ) -> Result<Self, MirLoweringError> {
        let typed = module
            .environment()
            .signatures()
            .function(function)
            .ok_or(MirLoweringError::MissingTypedFunction(function))?;
        Ok(Self {
            generic_params: &typed.generic_params,
            bounds: &typed.bounds,
            script: (typed.implementation == FunctionImplementation::Script)
                .then_some(InstanceBody::Function(function)),
        })
    }
}

#[derive(Debug, Clone)]
pub(super) struct CallableInstance {
    pub receiver: Ty,
    pub interface: NominalTy,
    pub span: Span,
}

#[derive(Clone)]
pub(super) struct InterfaceBridgeRequest {
    pub origin: Option<ModuleIdentity>,
    pub key: InterfaceTableKey,
    pub receiver: Ty,
    pub interface: NominalTy,
    pub span: Span,
}

pub(super) struct InstancePlanner<'a> {
    module: &'a CheckedModule<'a>,
    // A default body's spans belong to its trait. Synthetic requests have no
    // authored location even when their placement has a source document.
    pub span_origin: Option<ModuleIdentity>,
    pub catalog: &'a CatalogView<'a>,
    pub module_catalog: &'a CatalogView<'a>,
    compilation: &'a CheckedCompilation<'a>,
    pub(super) changes: Option<&'a Applications<'a>>,
    pub options: &'a MirLoweringOptions,
    pub instances: Vec<Instance>,
    pub static_slots: IndexMap<DefinitionId, StaticDescriptor<InstanceId>>,
    pub layout_roots: Vec<LayoutRoot>,
    pub host_types: BTreeSet<DefinitionId>,
    pub interface_bridges: Vec<InterfaceBridgeRequest>,
    pub native_targets: Vec<NativeImport>,
    native_indices: HashMap<ConcreteFunctionIdentity, usize>,
    pub interface_instances: Vec<InterfaceTableApplication>,
    pub(super) boxing_proofs: Vec<BoxingProofs>,
    keys: HashMap<InstanceKey, InstanceId>,

    lexical_sites: LexicalSites,
    operation_depth: usize,
    pub(super) ancestry: CallAncestry,
    pub(super) pending_ancestry: HashMap<usize, CallAncestry>,
    pub(super) foreign_calls: Option<ForeignCallOrigins>,
    interfaces: HashSet<(DefinitionId, Vec<Ty>)>,
}

impl<'a> InstancePlanner<'a> {
    fn next_specialization_id(
        &mut self,
        declaration: &DefinitionId,
        span: Span,
    ) -> Result<InstanceId, MirLoweringError> {
        if !self.ancestry.admit(declaration) {
            return Err(MirLoweringError::diagnostic(limit_diagnostic(
                "recursive specialization applications",
                MAX_RECURSIVE_APPLICATIONS,
                span,
            )));
        }
        self.next_instance_id(span)
    }

    fn next_instance_id(&mut self, span: Span) -> Result<InstanceId, MirLoweringError> {
        let index = self.instances.len();
        if index >= u32::MAX as usize {
            return Err(MirLoweringError::diagnostic(limit_diagnostic(
                "function instances",
                u32::MAX as usize,
                span,
            )));
        }
        self.instances
            .try_reserve(1)
            .map_err(|_| DefinitionReferenceError::LimitExceeded)?;
        self.keys
            .try_reserve(1)
            .map_err(|_| DefinitionReferenceError::LimitExceeded)?;
        Ok(InstanceId::new(index))
    }

    /// Encode value types after source substitution and implementation selection.
    pub fn encode_type(&self, ty: &Ty) -> Ty {
        self.catalog.canonical_value_type(ty)
    }

    /// Encode an applied declaration without turning its constraints into a value view.
    pub fn encode_nominal(&self, nominal: &NominalTy) -> NominalTy {
        self.catalog.canonical_interface_application(nominal)
    }

    fn declaration_module(&self, id: &DefinitionId) -> Option<&'a CheckedModule<'a>> {
        self.compilation.module(id.module())
    }

    fn installed(
        &self,
        declaration: &DefinitionId,
        arguments: &[Ty],
    ) -> Result<bool, MirLoweringError> {
        let Some(changes) = self.changes else {
            return Ok(false);
        };
        changes.installed(
            &ConcreteFunctionIdentity {
                declaration: declaration.clone(),
                arguments: arguments.iter().map(|ty| self.encode_type(ty)).collect(),
                generated: None,
            },
            &self.options.cancel,
        )
    }

    fn owns(&self, id: &DefinitionId) -> bool {
        self.declaration_module(id)
            .is_some_and(|module| ptr::eq(module, self.module))
    }

    fn output_root(&self) -> &'a DefinitionId {
        self.module
            .environment()
            .declarations()
            .root()
            .expect("checked output module")
    }

    pub fn owner_identity(&self) -> &'a ModuleIdentity {
        self.module.source().module_identity()
    }

    pub fn enqueue_resume(
        &mut self,
        parent: &Instance,
        span: Span,
    ) -> Result<InstanceId, MirLoweringError> {
        self.check()?;
        let factory = parent.lower(self.catalog, self.options, span)?;
        let key = self.generated_key(
            GeneratedEntry::AsyncResume {
                factory: factory.clone().into(),
            },
            parent.key.arguments.clone(),
            span,
        )?;
        if let Some(id) = self.keys.get(&key) {
            return Ok(*id);
        }
        let mut resume = parent.clone();
        resume.id = self.next_instance_id(span)?;
        resume.key = key.clone();
        resume.classification = InstanceClassification::Resume(factory);
        self.keys.insert(key, resume.id);
        self.instances.push(resume);
        Ok(InstanceId::new(self.instances.len() - 1))
    }

    pub fn new(
        module: &'a CheckedModule<'a>,
        options: &'a MirLoweringOptions,
        inputs: &'a ModuleLoweringInputs<'a>,
        module_catalog: &'a CatalogView<'a>,
        state: InstanceState,
    ) -> Self {
        Self {
            catalog: inputs.catalog(),
            module_catalog,
            compilation: inputs.compilation,
            changes: inputs.changes.as_ref(),
            span_origin: Some(module.source().module_identity().clone()),
            module,
            options,
            instances: state.instances,
            static_slots: state.static_slots,
            layout_roots: state.layout_roots,
            host_types: state.host_types,
            interface_bridges: state.interface_bridges,
            interface_instances: state.interface_instances,
            boxing_proofs: state.boxing_proofs,
            native_targets: state.native_targets,
            native_indices: state.native_indices,
            keys: state.keys,

            lexical_sites: state.lexical_sites,
            operation_depth: 0,
            ancestry: CallAncestry::default(),
            pending_ancestry: HashMap::new(),
            foreign_calls: None,
            interfaces: state.interfaces,
        }
    }

    pub fn into_state(self) -> InstanceState {
        debug_assert_eq!(self.operation_depth, 0);
        debug_assert!(self.ancestry.is_empty());
        debug_assert!(self.pending_ancestry.is_empty());
        debug_assert!(self.foreign_calls.is_none());
        InstanceState {
            instances: self.instances,
            static_slots: self.static_slots,
            layout_roots: self.layout_roots,
            host_types: self.host_types,
            interface_bridges: self.interface_bridges,
            interface_instances: self.interface_instances,
            boxing_proofs: self.boxing_proofs,
            native_targets: self.native_targets,
            native_indices: self.native_indices,
            keys: self.keys,

            lexical_sites: self.lexical_sites,
            interfaces: self.interfaces,
        }
    }

    pub fn source_module(
        &self,
        origin: &ModuleIdentity,
    ) -> Result<&'a CheckedModule<'a>, MirLoweringError> {
        self.compilation
            .module(origin)
            .ok_or(MirLoweringError::MissingBinding("instance source module"))
    }

    pub fn origin(&self, instance: &Instance) -> Result<&'a CheckedModule<'a>, MirLoweringError> {
        match &instance.origin {
            Some(origin) => self.source_module(origin),
            None => Ok(self.module),
        }
    }

    pub fn source_catalog(
        &self,
        module: &'a CheckedModule<'_>,
    ) -> Result<ScopedCatalog<'a>, MirLoweringError> {
        if ptr::eq(module, self.module) {
            return Ok(ScopedCatalog::Borrowed(self.module_catalog));
        }
        scope_module_catalog(module, self.compilation, self.catalog, &self.options.cancel)
    }

    pub fn definition_catalog(
        &self,
        declaration: &DefinitionId,
    ) -> Result<ScopedCatalog<'a>, MirLoweringError> {
        match self.declaration_module(declaration) {
            Some(module) => self.source_catalog(module),
            None => Ok(ScopedCatalog::Borrowed(self.catalog)),
        }
    }

    pub fn enqueue_protocol(
        &mut self,
        parent: &Instance,
        protocol: Protocol,
        ty: &Ty,
        span: Span,
    ) -> Result<InstanceId, MirLoweringError> {
        self.enqueue_protocol_body(parent.origin.clone(), protocol, ty, span, None)
    }

    pub(super) fn enqueue_selected_protocol(
        &mut self,
        protocol: Protocol,
        ty: &Ty,
        interface: &NominalTy,
        span: Span,
    ) -> Result<InstanceId, MirLoweringError> {
        self.enqueue_protocol_body(
            self.span_origin.clone(),
            protocol,
            ty,
            span,
            Some(interface),
        )
    }

    fn enqueue_protocol_body(
        &mut self,
        origin: Option<ModuleIdentity>,
        protocol: Protocol,
        ty: &Ty,
        span: Span,
        interface: Option<&NominalTy>,
    ) -> Result<InstanceId, MirLoweringError> {
        self.check()?;
        let root = self.output_root();
        let receiver = self.encode_type(ty);
        if !receiver.is_concrete() || !receiver.within_wire_limits() {
            return Err(unresolved_type(ty, span));
        }
        let interface = if ProtocolHelper::requires_application(protocol) {
            Some(
                self.encode_nominal(interface.ok_or(MirLoweringError::MissingBinding(
                    "protocol helper application",
                ))?),
            )
        } else {
            None
        };
        let key = InstanceKey {
            generated: Some(
                GeneratedEntry::ProtocolHelper(ProtocolHelper::Closed {
                    protocol,
                    receiver,
                    interface,
                })
                .into(),
            ),
            declaration: root.clone(),
            arguments: vec![],
        };
        if let Some(id) = self.keys.get(&key) {
            return Ok(*id);
        }
        let id = self.next_instance_id(span)?;
        self.keys.insert(key.clone(), id);
        self.instances.push(Instance {
            classification: InstanceClassification::IntrinsicAdapter,
            callable: None,
            origin,
            id,
            body: InstanceBody::Protocol(span),
            key,
            substitution: Default::default(),
            closure: None,
            protocol: Some((protocol, ty.clone())),
        });
        self.record_layout_root(ty, &Default::default(), span)?;
        Ok(id)
    }

    pub fn enqueue_declaration(
        &mut self,
        declaration: &DefinitionId,
        arguments: Vec<Ty>,
        span: Span,
    ) -> Result<InstanceId, MirLoweringError> {
        let named = NamedFunction::lookup(self.module, self.module_catalog, declaration)?;
        self.enqueue_resolved(declaration, named, arguments, span)
    }

    fn enqueue_resolved(
        &mut self,
        declaration: &DefinitionId,
        named: Option<NamedFunction<'_>>,
        arguments: Vec<Ty>,
        span: Span,
    ) -> Result<InstanceId, MirLoweringError> {
        if let Some(named) = named {
            return self.enqueue_named(declaration, named, arguments, span);
        }
        let (implementation, method) =
            self.catalog
                .default_method(declaration)
                .ok_or(MirLoweringError::MissingBinding(
                    "default method declaration",
                ))?;
        if method.default != Some(MethodDefault::Script) {
            return Err(MirLoweringError::MissingBinding(
                "inherited method requires a Script default",
            ));
        }
        let contract = self
            .catalog
            .trait_(&method.owner)
            .ok_or(MirLoweringError::MissingBinding("default trait contract"))?;
        let count = implementation.generic_params.len();
        let method_params = &method.generic_params[contract.generic_params.len()..];
        if arguments.len() != count + method_params.len() || !arguments.iter().all(Ty::is_concrete)
        {
            return Err(MirLoweringError::MissingBinding("default method arguments"));
        }
        let key = InstanceKey {
            generated: None,
            declaration: declaration.clone(),
            arguments,
        };
        if let Some(id) = self.keys.get(&key) {
            return Ok(*id);
        }
        let impl_substitution = implementation
            .generic_params
            .iter()
            .cloned()
            .zip(key.arguments[..count].iter().cloned())
            .collect();
        let receiver = implementation.for_type.substitute(&impl_substitution);
        let applied = implementation.trait_type.substitute(&impl_substitution);
        let mut substitution: TypeSubstitution = contract
            .generic_params
            .iter()
            .cloned()
            .zip(applied.arguments)
            .chain(
                method_params
                    .iter()
                    .cloned()
                    .zip(key.arguments[count..].iter().cloned()),
            )
            .collect();
        substitution.insert_receiver(contract.id.clone(), receiver);
        let limits = ImplementationSearchLimits {
            max_checks: self.options.max_type_nodes,
            max_depth: self.options.max_type_depth,
        };
        if !self.catalog.closed_bounds_valid(
            &implementation.bounds,
            &impl_substitution,
            limits,
            &self.options.cancel,
        )? || !self.catalog.closed_bounds_valid(
            &method.bounds,
            &substitution,
            limits,
            &self.options.cancel,
        )? {
            return Err(MirLoweringError::MissingBinding(
                "unsatisfied default method application",
            ));
        }
        let origin =
            self.declaration_module(&method.id)
                .ok_or(MirLoweringError::MissingBinding(
                    "default body source module",
                ))?;
        let Some(ResolvedName::Function(function)) = origin
            .environment()
            .declarations()
            .definition_target(&method.id)
        else {
            return Err(MirLoweringError::MissingBinding(
                "default body source function",
            ));
        };
        let origin = Some(origin.source().module_identity().clone());
        let id = self.next_specialization_id(&method.id, span)?;
        self.keys.insert(key.clone(), id);
        self.instances.push(Instance {
            classification: InstanceClassification::Named(declaration.clone()),
            callable: None,
            origin,
            id,
            body: InstanceBody::Function(function),
            key,
            substitution,
            closure: None,
            protocol: None,
        });
        Ok(id)
    }

    pub fn check(&self) -> Result<(), MirLoweringError> {
        self.options
            .cancel
            .check()
            .map_err(|_| MirLoweringError::Cancelled)
    }

    pub fn intrinsic_interface_bridge(
        &mut self,
        receiver: &Ty,
        interface: &NominalTy,
        span: Span,
    ) -> Result<InterfaceTableKey, MirLoweringError> {
        self.check()?;
        let id = InterfaceTableKey::intrinsic(
            self.owner_identity().clone(),
            self.encode_type(receiver),
            self.encode_nominal(interface),
        );
        if self
            .interface_bridges
            .iter()
            .any(|request| request.key == id)
        {
            return Ok(id);
        }
        if !id.valid() {
            return Err(MirLoweringError::MissingBinding(
                "closed intrinsic bridge key",
            ));
        }
        self.interface_bridges.push(InterfaceBridgeRequest {
            origin: self.span_origin.clone(),
            key: id.clone(),
            receiver: receiver.clone(),
            interface: interface.clone(),
            span,
        });
        self.interface_instances.push(InterfaceTableApplication {
            key: id.clone(),
            arguments: vec![],
        });
        Ok(id)
    }

    pub(super) fn record_interface(
        &mut self,
        declaration: &DefinitionId,
        arguments: &[Ty],
        span: Span,
    ) -> Result<(), MirLoweringError> {
        self.check()?;
        if !arguments.iter().all(Ty::is_concrete) {
            return Err(MirLoweringError::MissingBinding(
                "closed interface table arguments",
            ));
        }
        if self
            .interfaces
            .insert((declaration.clone(), arguments.to_vec()))
        {
            self.interface_instances.push(InterfaceTableApplication {
                key: declaration.clone().into(),
                arguments: arguments.iter().map(|ty| self.encode_type(ty)).collect(),
            });

            // An importer requests the application. Only its supplier selects
            // and emits the ancestor rows, including owner-local wrappers.
            if !self.owns(declaration) {
                return Ok(());
            }
            if let Some(contract) = self.catalog.implementation_signature(declaration) {
                let substitution = contract
                    .generic_params
                    .iter()
                    .cloned()
                    .zip(arguments.iter().cloned())
                    .collect();
                let receiver = contract.for_type.substitute(&substitution);
                let interface = contract.trait_type.substitute(&substitution);
                let assumptions = contract
                    .bounds
                    .iter()
                    .map(|(ty, constraints)| {
                        (
                            ty.substitute(&substitution),
                            constraints
                                .iter()
                                .map(|parent| parent.substitute(&substitution))
                                .collect(),
                        )
                    })
                    .collect();
                self.require_parent_interfaces(&receiver, &interface, &assumptions, span)?;
                for method in self.catalog.implementation_methods(contract) {
                    let named = NamedFunction::lookup(self.module, self.module_catalog, &method)?;
                    self.enqueue_interface_method(&method, named, arguments, span)?;
                }
            }
        }
        Ok(())
    }

    pub fn require_parent_interfaces(
        &mut self,
        receiver: &Ty,
        interface: &NominalTy,
        assumptions: &GenericBounds,
        span: Span,
    ) -> Result<(), MirLoweringError> {
        let parents = self
            .catalog
            .trait_closure(interface, receiver, &self.options.cancel)?;
        for parent in parents.into_iter().skip(1) {
            let TyKind::Trait(parent) =
                self.normalize_instance(&Ty::interface(parent))?.into_kind()
            else {
                return Err(MirLoweringError::MissingBinding("parent interface type"));
            };
            let selected = self.catalog.concrete_interface_implementation(
                &parent,
                receiver,
                assumptions,
                ImplementationSearchLimits {
                    max_checks: 100_000,
                    max_depth: 64,
                },
                &self.options.cancel,
            )?;
            let Some((declaration, arguments)) = selected else {
                // Static-only parents keep operation evidence. A compatible
                // parent additionally needs a table for dynamic upcasts.
                if self.catalog.intrinsic_implementation(
                    &parent,
                    receiver,
                    assumptions,
                    &self.options.cancel,
                ) {
                    if self
                        .catalog
                        .interface_incompatibility(&parent, &self.options.cancel)?
                        .is_none()
                    {
                        self.intrinsic_interface_bridge(receiver, &parent, span)?;
                    }
                    continue;
                }
                return Err(MirLoweringError::MissingBinding(
                    "parent interface implementation",
                ));
            };
            self.record_interface(&declaration, &arguments, span)?;
        }
        Ok(())
    }

    pub(super) fn record_layout_root(
        &mut self,
        ty: &Ty,
        substitution: &TypeSubstitution,
        span: Span,
    ) -> Result<(), MirLoweringError> {
        let concrete = self.argument(ty, substitution, span)?;
        self.record_concrete_layout(concrete, span);
        Ok(())
    }

    pub(super) fn record_concrete_layout(&mut self, concrete: Ty, span: Span) {
        self.layout_roots.push((
            concrete,
            self.span_origin.clone().map(|origin| (origin, span)),
        ));
    }

    pub fn enqueue(
        &mut self,
        function: FunctionId,
        arguments: Vec<Ty>,
        span: Span,
    ) -> Result<InstanceId, MirLoweringError> {
        self.enqueue_script(self.module, function, arguments, span)
    }

    /// Instantiates a checked script callable from its owning source module.
    fn enqueue_script(
        &mut self,
        module: &'a CheckedModule<'a>,
        function: FunctionId,
        arguments: Vec<Ty>,
        span: Span,
    ) -> Result<InstanceId, MirLoweringError> {
        let declaration = module
            .environment()
            .definition(ResolvedName::Function(function))
            .ok_or(MirLoweringError::MissingBinding("function declaration"))?;
        let named = NamedFunction::authored(module, function)?;
        self.enqueue_named(declaration, named, arguments, span)
    }

    fn enqueue_named(
        &mut self,
        declaration: &DefinitionId,
        named: NamedFunction<'_>,
        arguments: Vec<Ty>,
        span: Span,
    ) -> Result<InstanceId, MirLoweringError> {
        self.check()?;
        let body = named.script.ok_or(MirLoweringError::MissingBinding(
            "script body implementation",
        ))?;
        if arguments.len() != named.generic_params.len() {
            return Err(MirLoweringError::MissingBinding("checked type arguments"));
        }
        for argument in &arguments {
            if !argument.is_concrete() {
                return Err(unresolved_type(argument, span));
            }
        }
        observe::count("instances.script_requests", 1);
        let key = if self.owns(declaration) {
            InstanceKey {
                generated: None,
                declaration: declaration.clone(),
                arguments,
            }
        } else {
            self.generated_key(
                GeneratedEntry::RelocatedLocal {
                    authored: declaration.clone(),
                },
                arguments,
                span,
            )?
        };
        if let Some(id) = self.keys.get(&key) {
            return Ok(*id);
        }
        observe::count("instances.script_distinct", 1);
        if !key.arguments.is_empty() {
            observe::count("instances.generic_distinct", 1);
        }
        let id = self.next_specialization_id(declaration, span)?;
        let substitution = named
            .generic_params
            .iter()
            .cloned()
            .zip(key.arguments.iter().cloned())
            .collect();
        self.keys.insert(key.clone(), id);
        self.instances.push(Instance {
            classification: InstanceClassification::Named(declaration.clone()),
            callable: None,
            origin: Some(declaration.module().clone()),
            id,
            body,
            key,
            substitution,
            closure: None,
            protocol: None,
        });
        Ok(id)
    }

    pub fn enqueue_closure(
        &mut self,
        parent: &Instance,
        closure: ExprId,
        kind: ClosureKind,
        span: Span,
    ) -> Result<InstanceId, MirLoweringError> {
        let position = self.lexical_position(parent, span)?;
        let owner = parent.lower(self.catalog, self.options, span)?;
        let key = self.generated_key(
            GeneratedEntry::Closure {
                owner: owner.clone().into(),
                site: position,
                kind,
            },
            parent.key.arguments.clone(),
            span,
        )?;
        if let Some(id) = self.keys.get(&key) {
            return Ok(*id);
        }
        let id = self.next_instance_id(span)?;
        self.keys.insert(key.clone(), id);
        let classification = match kind {
            ClosureKind::Sync => InstanceClassification::Closure(owner),
            ClosureKind::AsyncFactory | ClosureKind::AsyncBlock => {
                InstanceClassification::Async(owner)
            }
        };
        self.instances.push(Instance {
            classification,
            callable: None,
            origin: parent.origin.clone(),
            id,
            body: parent.body,
            key,
            substitution: parent.substitution.clone(),
            closure: Some(closure),
            protocol: None,
        });
        Ok(id)
    }

    fn generated_key(
        &self,
        entry: GeneratedEntry,
        arguments: Vec<Ty>,
        span: Span,
    ) -> Result<InstanceKey, MirLoweringError> {
        let mut depth = 1;
        let mut parent = entry.enclosing();
        while let Some(owner) = parent {
            if depth == MAX_EXECUTABLE_NESTING {
                return Err(MirLoweringError::diagnostic(limit_diagnostic(
                    "executable nesting",
                    MAX_EXECUTABLE_NESTING,
                    span,
                )));
            }
            depth += 1;
            parent = owner.enclosing();
        }
        Ok(InstanceKey {
            declaration: self.output_root().clone(),
            arguments,
            generated: Some(entry.into()),
        })
    }

    pub fn arguments(
        &self,
        arguments: &[Ty],
        substitution: &TypeSubstitution,
        span: Span,
    ) -> Result<Vec<Ty>, MirLoweringError> {
        let mut remaining = self.options.max_type_nodes;
        arguments
            .iter()
            .map(|ty| {
                instantiate(
                    ty,
                    Some(substitution),
                    self.options,
                    &mut remaining,
                    0,
                    span,
                )
                .and_then(|ty| self.normalize_instance(&ty).map_err(Into::into))
            })
            .collect()
    }

    /// A single independently budgeted type. Argument lists share their
    /// node budget across the entire application through `arguments`.
    pub(super) fn argument(
        &self,
        ty: &Ty,
        substitution: &TypeSubstitution,
        span: Span,
    ) -> Result<Ty, MirLoweringError> {
        let mut remaining = self.options.max_type_nodes;
        let ty = instantiate(
            ty,
            Some(substitution),
            self.options,
            &mut remaining,
            0,
            span,
        )?;
        Ok(self.normalize_instance(&ty)?)
    }

    pub fn value_type(
        &self,
        ty: &Ty,
        substitution: &TypeSubstitution,
        span: Span,
    ) -> Result<ValueType, MirLoweringError> {
        Ok(semantic_representation(&self.concrete_argument(
            ty,
            substitution,
            span,
        )?))
    }

    pub(super) fn concrete_argument(
        &self,
        ty: &Ty,
        substitution: &TypeSubstitution,
        span: Span,
    ) -> Result<Ty, MirLoweringError> {
        let ty = self.argument(ty, substitution, span)?;
        if !ty.is_concrete() {
            return Err(unresolved_type(&ty, span));
        }
        Ok(ty)
    }
}

pub(super) fn limit_diagnostic(resource: &'static str, limit: usize, span: Span) -> Diagnostic {
    Diagnostic::error(DiagnosticKind::CompileLimitExceeded { resource, limit }).with_span(span)
}

fn unresolved_type(ty: &Ty, span: Span) -> MirLoweringError {
    MirLoweringError::diagnostic(
        Diagnostic::error(DiagnosticKind::UnresolvedConcreteType {
            type_name: ty.display_name(),
        })
        .with_span(span),
    )
}

// Count while cloning, including replacement trees. Growing recursive instances
// cannot allocate an unbounded type before discovering that the limit was crossed.
fn instantiate(
    ty: &Ty,
    substitution: Option<&TypeSubstitution>,
    options: &MirLoweringOptions,
    remaining: &mut usize,
    depth: usize,
    span: Span,
) -> Result<Ty, MirLoweringError> {
    options
        .cancel
        .check()
        .map_err(|_| MirLoweringError::Cancelled)?;
    if depth > options.max_type_depth {
        return Err(MirLoweringError::diagnostic(limit_diagnostic(
            "instantiated type depth",
            options.max_type_depth,
            span,
        )));
    }
    if let TyKind::Parameter(parameter) = ty.kind()
        && let Some(replacement) = substitution.and_then(|substitution| substitution.get(parameter))
    {
        return instantiate(replacement, None, options, remaining, depth, span);
    }
    if let TyKind::SelfType(owner) = ty.kind()
        && let Some(replacement) =
            substitution.and_then(|substitution| substitution.receiver(owner))
    {
        return instantiate(replacement, None, options, remaining, depth, span);
    }
    if *remaining == 0 {
        return Err(MirLoweringError::diagnostic(limit_diagnostic(
            "instantiated type nodes",
            options.max_type_nodes,
            span,
        )));
    }
    *remaining -= 1;
    let mut child = |ty| instantiate(ty, substitution, options, remaining, depth + 1, span);
    Ok(match ty.kind() {
        TyKind::Tuple(elements) => {
            Ty::tuple(elements.iter().map(&mut child).collect::<Result<_, _>>()?)
        }
        TyKind::Function { params, result } => Ty::new(TyKind::Function {
            params: params.iter().map(&mut child).collect::<Result<_, _>>()?,
            result: Box::new(child(result)?),
        }),
        TyKind::Range(element, kind) => Ty::range(Box::new(child(element)?), *kind),

        TyKind::Array(element) => Ty::array(Box::new(child(element)?)),

        TyKind::NativeObject(nominal)
        | TyKind::Struct(nominal)
        | TyKind::ValueStruct(nominal)
        | TyKind::Enum(nominal)
        | TyKind::Trait(nominal) => {
            let instance = NominalTy {
                associated_types: nominal
                    .associated_types
                    .iter()
                    .map(|(id, ty)| Ok((id.clone(), child(ty)?)))
                    .collect::<Result<_, MirLoweringError>>()?,
                declaration: nominal.declaration.clone(),
                arguments: nominal
                    .arguments
                    .iter()
                    .map(&mut child)
                    .collect::<Result<_, _>>()?,
            };
            match ty.kind() {
                TyKind::NativeObject(_) => Ty::native_object(instance),
                TyKind::Struct(_) => Ty::structure(instance),
                TyKind::ValueStruct(_) => Ty::value_struct(instance),
                TyKind::Enum(_) => Ty::enumeration(instance),
                _ => Ty::interface(instance),
            }
        }
        TyKind::Projection {
            receiver,
            interface,
            member,
            arguments,
        } => Ty::new(TyKind::Projection {
            arguments: arguments.iter().map(&mut child).collect::<Result<_, _>>()?,
            receiver: Box::new(child(receiver)?),
            interface: Box::new(NominalTy {
                declaration: interface.declaration.clone(),
                arguments: interface
                    .arguments
                    .iter()
                    .map(&mut child)
                    .collect::<Result<_, _>>()?,
                associated_types: interface
                    .associated_types
                    .iter()
                    .map(|(id, ty)| Ok((id.clone(), child(ty)?)))
                    .collect::<Result<_, MirLoweringError>>()?,
            }),
            member: member.clone(),
        }),
        _ => ty.clone(),
    })
}
