use crate::source::{
    admission::{CheckedCompilation, CheckedModule},
    lower::{
        MirLoweringError, ModuleLoweringInputs, ScopedCatalog,
        instances::{lexical_sites::LexicalSites, state::InstanceState},
        scope_module_catalog,
    },
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_exec::{
    abi::representation::{ValueType, semantic_representation},
    declarations::NativeDeclaration,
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
use kagari_mir::{ids::InstanceId, passes::PassOptions};
use kagari_sema::{
    aggregates::{CatalogView, implementations::ImplementationSearchLimits, traits::MethodDefault},
    declarations::DeclarationId,
    resolver::resolved::ResolvedName,
    semantic::signatures::{FunctionImplementation, TypedFunction},
    typeck::GenericBounds,
    types::{NominalTyExt, TyExt, TypeSubstitution},
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{
    language::Protocol,
    ty::{
        GenericParam, NominalTy, Ty, TyKind,
        binder::{BinderOwner, TupleBinder, TupleBinderRole},
    },
};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    num::NonZeroU32,
    ptr, slice,
};

use key::InstanceKey;

mod adapters;
mod callables;
mod calls;
mod coercions;
mod constants;
mod constructions;
mod host_paths;
mod interface_coercions;
mod key;
mod lexical_sites;
mod locals;
pub(crate) mod methods;
mod native;
mod native_methods;
mod operation_dependencies;
mod requests;
mod results;
pub(crate) mod selection;
mod shared;
pub(super) mod state;
mod statics;
pub(super) mod tuple_bridges;
mod views;

use tuple_bridges::{bare_tuple_protocol, tuple_protocol};

#[derive(Debug, Clone)]
pub struct MirLoweringOptions {
    /// Optional bounded MIR simplification; None preserves the diagnostic lowering form.
    pub optimization: Option<PassOptions>,
    pub max_generic_instances: usize,
    pub max_type_nodes: usize,
    pub max_type_depth: usize,
    pub max_instructions: usize,
    pub cancel: CancellationToken,
}

impl Default for MirLoweringOptions {
    fn default() -> Self {
        Self {
            optimization: None,
            max_generic_instances: 1024,
            max_type_nodes: 8192,
            max_type_depth: 64,
            max_instructions: 1_000_000,
            cancel: CancellationToken::default(),
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct Instance {
    pub classification: InstanceClassification,
    pub callable: Option<CallableInstance>,
    pub origin: ModuleIdentity,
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
    Static(StaticId),
    Protocol(Span),
}

impl InstanceBody {
    pub fn owner(self) -> Option<BodyOwner> {
        match self {
            Self::Function(id) => Some(BodyOwner::Function(id)),
            Self::Static(id) => Some(BodyOwner::Static(id)),
            Self::Protocol(_) => None,
        }
    }

    pub fn function(self) -> Option<FunctionId> {
        match self {
            Self::Function(id) => Some(id),
            Self::Static(_) | Self::Protocol(_) => None,
        }
    }

    /// An authored location when available, otherwise an unlocated diagnostic anchor.
    /// The fallback must never be used as authored-source or debug-origin evidence.
    pub fn diagnostic_span(self, module: &CheckedModule<'_>) -> Span {
        let item = match self {
            Self::Function(id) => Item::Function(id),
            Self::Static(id) => Item::Static(id),
            Self::Protocol(span) => return span,
        };
        module
            .declaration_span(item)
            .expect("admitted instance declaration")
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
    pub origin: ModuleIdentity,
    pub key: InterfaceTableKey,
    pub parameters: Vec<GenericParam>,
    pub receiver: Ty,
    pub interface: NominalTy,
    pub span: Span,
}

pub(super) struct InstancePlanner<'a> {
    module: &'a CheckedModule<'a>,
    // A default body's spans belong to its trait, not its impl-owned placement.
    pub span_origin: ModuleIdentity,
    pub catalog: &'a CatalogView<'a>,
    pub module_catalog: &'a CatalogView<'a>,
    compilation: &'a CheckedCompilation<'a>,
    native_declarations: &'a HashMap<DefinitionId, NativeDeclaration>,
    pub options: &'a MirLoweringOptions,
    pub instances: Vec<Instance>,
    pub static_slots: Vec<StaticDescriptor<InstanceId>>,
    pub layout_roots: Vec<(Ty, Span)>,
    pub host_types: BTreeSet<DefinitionId>,
    pub interface_bridges: Vec<InterfaceBridgeRequest>,
    pub native_targets: Vec<NativeImport>,
    pub interface_instances: Vec<InterfaceTableApplication>,
    // Append-only table positions introduced by program construction closure,
    // not module-local layout obligations. Their debit follows all module checks.
    pub closed_bridge_instances: HashSet<usize>,
    keys: HashMap<InstanceKey, InstanceId>,

    lexical_sites: LexicalSites,
    generic_count: usize,
    operation_depth: usize,
    interfaces: HashSet<(DefinitionId, Vec<Ty>)>,
    instruction_count: usize,
    failure: Option<Diagnostic>,
}

impl<'a> InstancePlanner<'a> {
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
        self.charge_layout_instance(span)?;
        let mut resume = parent.clone();
        resume.id = InstanceId::new(self.instances.len());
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
            span_origin: module.source().module_identity().clone(),
            native_declarations: &inputs.native_declarations,
            module,
            options,
            instances: state.instances,
            static_slots: state.static_slots,
            layout_roots: state.layout_roots,
            host_types: state.host_types,
            interface_bridges: state.interface_bridges,
            interface_instances: state.interface_instances,
            native_targets: state.native_targets,
            keys: state.keys,

            lexical_sites: state.lexical_sites,
            generic_count: state.generic_count,
            closed_bridge_instances: state.closed_bridge_instances,
            operation_depth: 0,
            interfaces: state.interfaces,
            instruction_count: state.instruction_count,
            failure: state.failure,
        }
    }

    pub fn into_state(self) -> InstanceState {
        debug_assert_eq!(self.operation_depth, 0);
        InstanceState {
            instances: self.instances,
            static_slots: self.static_slots,
            layout_roots: self.layout_roots,
            host_types: self.host_types,
            interface_bridges: self.interface_bridges,
            interface_instances: self.interface_instances,
            native_targets: self.native_targets,
            keys: self.keys,

            lexical_sites: self.lexical_sites,
            generic_count: self.generic_count,
            closed_bridge_instances: self.closed_bridge_instances,
            interfaces: self.interfaces,
            instruction_count: self.instruction_count,
            failure: self.failure,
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
        self.source_module(&instance.origin)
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
        self.enqueue_protocol_body(parent.origin.clone(), protocol, ty, span, None, false)
    }

    pub(super) fn enqueue_selected_protocol(
        &mut self,
        protocol: Protocol,
        ty: &Ty,
        interface: &NominalTy,
        span: Span,
        shared_tuple: bool,
    ) -> Result<InstanceId, MirLoweringError> {
        self.enqueue_protocol_body(
            self.span_origin.clone(),
            protocol,
            ty,
            span,
            Some(interface),
            shared_tuple,
        )
    }

    fn enqueue_protocol_body(
        &mut self,
        origin: ModuleIdentity,
        protocol: Protocol,
        ty: &Ty,
        span: Span,
        interface: Option<&NominalTy>,
        shared_tuple: bool,
    ) -> Result<InstanceId, MirLoweringError> {
        self.check()?;
        let root = self.output_root();
        let template = match (ty.kind(), protocol) {
            (TyKind::Tuple(items), Protocol::PartialEq | Protocol::Hash)
                if !items.is_empty() && (shared_tuple || !ty.is_concrete()) =>
            {
                let tuple_protocol =
                    tuple_protocol(protocol).expect("shared tuple helper protocol");
                if let Some(interface) = interface
                    && bare_tuple_protocol(interface) != Some((protocol, tuple_protocol))
                {
                    return Err(MirLoweringError::MissingBinding("tuple helper protocol"));
                }
                Some(TupleBinder {
                    module: root.module().clone(),
                    protocol: tuple_protocol,
                    arity: u32::try_from(items.len())
                        .map_err(|_| MirLoweringError::MissingBinding("tuple helper arity"))?,
                    role: TupleBinderRole::Helper,
                })
            }
            _ => None,
        };
        let helper = if let Some(binder) = &template {
            ProtocolHelper::SharedTuple {
                protocol: binder.protocol,
                arity: NonZeroU32::new(binder.arity).expect("nonempty tuple helper"),
            }
        } else {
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
            ProtocolHelper::Closed {
                protocol,
                receiver,
                interface,
            }
        };
        let template = template.map(|binder| BinderOwner::Tuple(Box::new(binder)));
        let shared_arguments = template.as_ref().map(|owner| {
            let TyKind::Tuple(items) = ty.kind() else {
                unreachable!("a shared tuple helper has a tuple receiver");
            };
            (0..items.len())
                .map(|position| {
                    Ty::parameter(GenericParam {
                        owner: owner.clone(),
                        position,
                    })
                })
                .collect::<Vec<_>>()
        });
        let receiver = shared_arguments
            .as_ref()
            .map(|arguments| Ty::tuple(arguments.clone()))
            .unwrap_or_else(|| ty.clone());
        // A shared adapter owns its binders even when first requested by a
        // concrete call. Its body must not depend on the requester's binders.
        let substitution = shared_arguments
            .as_ref()
            .map(|arguments| {
                arguments
                    .iter()
                    .map(|argument| {
                        let TyKind::Parameter(parameter) = argument.kind() else {
                            unreachable!("canonical tuple adapter parameter");
                        };
                        (parameter.clone(), argument.clone())
                    })
                    .collect()
            })
            .unwrap_or_default();
        let key = InstanceKey {
            generated: Some(GeneratedEntry::ProtocolHelper(helper).into()),
            declaration: root.clone(),
            arguments: shared_arguments.unwrap_or_default(),
        };
        if let Some(id) = self.keys.get(&key) {
            return Ok(*id);
        }
        if self.generic_count >= self.options.max_generic_instances {
            return Err(MirLoweringError::diagnostic(limit_diagnostic(
                "generic instances",
                self.options.max_generic_instances,
                span,
            )));
        }
        self.generic_count += 1;
        let id = InstanceId::new(self.instances.len());
        self.keys.insert(key.clone(), id);
        self.instances.push(Instance {
            classification: InstanceClassification::IntrinsicAdapter,
            callable: None,
            origin,
            id,
            body: InstanceBody::Protocol(span),
            key,
            substitution,
            closure: None,
            protocol: Some((protocol, receiver)),
        });
        self.record_layout_root(ty, &Default::default(), span)?;
        Ok(id)
    }

    pub fn native_function(&self, declaration: &DefinitionId) -> Option<&TypedFunction> {
        let module = self.declaration_module(declaration)?;
        let ResolvedName::Function(id) = module
            .environment()
            .declarations()
            .definition_target(declaration)?
        else {
            return None;
        };
        module
            .environment()
            .signatures()
            .functions()
            .iter()
            .find(|function| {
                function.id == id
                    && matches!(function.implementation, FunctionImplementation::Native)
            })
    }

    pub fn enqueue_declaration(
        &mut self,
        declaration: &DefinitionId,
        arguments: Vec<Ty>,
        span: Span,
    ) -> Result<InstanceId, MirLoweringError> {
        if let Some(ResolvedName::Function(function)) = self
            .module
            .environment()
            .declarations()
            .definition_target(declaration)
        {
            return self.enqueue(function, arguments, span);
        }
        let (implementation, method) =
            self.catalog
                .default_method(declaration)
                .ok_or(MirLoweringError::MissingBinding(
                    "default method declaration",
                ))?;
        if method.default != Some(MethodDefault::Script) {
            return Err(MirLoweringError::MissingBinding(
                "native default requires template selection",
            ));
        }
        let contract = self
            .catalog
            .trait_(&method.owner)
            .ok_or(MirLoweringError::MissingBinding("default trait contract"))?;
        let count = implementation.generic_params.len();
        let method_params = &method.generic_params[contract.generic_params.len()..];
        if arguments.len() != count + method_params.len()
            || arguments.iter().any(|ty| {
                !ty.is_concrete()
                    && !matches!((ty).kind(), TyKind::Parameter(parameter) if parameter.owner.authored() == Some(declaration))
            })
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
        let origin = origin.source().module_identity().clone();
        if !key.arguments.is_empty() {
            self.charge_layout_instance(span)?;
        }
        let id = InstanceId::new(self.instances.len());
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
            .map_err(|_| MirLoweringError::Cancelled)?;
        if let Some(error) = &self.failure {
            return Err(MirLoweringError::diagnostic(error.clone()));
        }
        Ok(())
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
        self.interface_bridges.push(InterfaceBridgeRequest {
            origin: self.span_origin.clone(),
            key: id.clone(),
            parameters: Vec::new(),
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

    pub fn charge_instruction(&mut self, span: Span) {
        if self.instruction_count >= self.options.max_instructions {
            self.failure.get_or_insert_with(|| {
                limit_diagnostic(
                    "generated instructions",
                    self.options.max_instructions,
                    span,
                )
            });
        } else {
            self.instruction_count += 1;
        }
    }

    pub(super) fn charge_layout_instance(&mut self, span: Span) -> Result<(), MirLoweringError> {
        self.check()?;
        if self.generic_count >= self.options.max_generic_instances {
            return Err(MirLoweringError::diagnostic(limit_diagnostic(
                "generic instances",
                self.options.max_generic_instances,
                span,
            )));
        }
        self.generic_count += 1;
        Ok(())
    }

    pub(super) fn record_interface(
        &mut self,
        declaration: &DefinitionId,
        arguments: &[Ty],
        span: Span,
    ) -> Result<(), MirLoweringError> {
        let canonical;
        let arguments = if arguments.iter().all(Ty::is_concrete) {
            arguments
        } else {
            let contract = self.catalog.implementation_signature(declaration).ok_or(
                MirLoweringError::MissingBinding("shared interface template"),
            )?;
            canonical = contract
                .generic_params
                .iter()
                .map(|param| param.as_type())
                .collect::<Vec<_>>();
            canonical.as_slice()
        };
        if self
            .interfaces
            .insert((declaration.clone(), arguments.to_vec()))
        {
            if !arguments.is_empty() {
                self.charge_layout_instance(span)?;
            }
            self.interface_instances.push(InterfaceTableApplication {
                key: declaration.clone().into(),
                arguments: arguments.iter().map(|ty| self.encode_type(ty)).collect(),
            });
            self.require_iterator_view(declaration, arguments, span)?;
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
            }
            if self.owns(declaration)
                && let Some(contract) = self.catalog.implementation_signature(declaration)
            {
                for method in self.catalog.implementation_methods(contract) {
                    self.enqueue_interface_method(&method, arguments, span)?;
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
            .trait_closure(interface, receiver, &self.options.cancel)
            .map_err(|_| MirLoweringError::MissingBinding("checked inheritance closure"))?;
        for parent in parents.into_iter().skip(1) {
            let selected = self
                .catalog
                .concrete_interface_implementation(
                    &parent,
                    receiver,
                    assumptions,
                    ImplementationSearchLimits {
                        max_checks: 100_000,
                        max_depth: 64,
                    },
                    &self.options.cancel,
                )
                .map_err(|_| MirLoweringError::MissingBinding("parent interface search"))?;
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
                        .interface_incompatibility(&parent, &self.options.cancel)
                        .map_err(|_| {
                            MirLoweringError::MissingBinding("parent interface compatibility")
                        })?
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
            if self.owns(&declaration) {
                let signature = self.catalog.implementation_signature(&declaration).ok_or(
                    MirLoweringError::MissingBinding("parent interface contract"),
                )?;
                let methods = self.catalog.implementation_methods(signature);
                for method in methods {
                    self.enqueue_interface_method(&method, &arguments, span)?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn record_layout_root(
        &mut self,
        ty: &Ty,
        substitution: &TypeSubstitution,
        span: Span,
    ) -> Result<(), MirLoweringError> {
        let concrete = self
            .arguments(slice::from_ref(ty), substitution, span)?
            .remove(0);
        self.layout_roots.push((concrete, span));
        Ok(())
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
        self.check()?;
        let declaration = module
            .environment()
            .declarations()
            .target(ResolvedName::Function(function))
            .ok_or(MirLoweringError::MissingBinding("function declaration"))?;
        let DeclarationId::Definition(declaration) = &declaration.id else {
            return Err(MirLoweringError::MissingBinding("function identity"));
        };
        let typed = module
            .environment()
            .signatures()
            .functions()
            .iter()
            .find(|typed| typed.id == function)
            .ok_or(MirLoweringError::MissingTypedFunction(function))?;
        if typed.implementation != FunctionImplementation::Script {
            return Err(MirLoweringError::MissingBinding(
                "script body implementation",
            ));
        }
        if arguments.len() != typed.generic_params.len() {
            return Err(MirLoweringError::MissingBinding("checked type arguments"));
        }
        for argument in &arguments {
            if !argument.is_concrete()
                && !matches!((argument).kind(), TyKind::Parameter(parameter) if parameter.owner.authored() == Some(declaration))
            {
                return Err(unresolved_type(argument, span));
            }
        }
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
        if !typed.generic_params.is_empty() {
            if self.generic_count >= self.options.max_generic_instances {
                return Err(MirLoweringError::diagnostic(limit_diagnostic(
                    "generic instances",
                    self.options.max_generic_instances,
                    span,
                )));
            }
            self.generic_count += 1;
        }
        if self.instances.len() >= u32::MAX as usize {
            return Err(MirLoweringError::diagnostic(limit_diagnostic(
                "function instances",
                u32::MAX as usize,
                span,
            )));
        }
        let id = InstanceId::new(self.instances.len());
        let substitution = typed
            .generic_params
            .iter()
            .cloned()
            .zip(key.arguments.iter().cloned())
            .collect();
        self.keys.insert(key.clone(), id);
        self.instances.push(Instance {
            classification: InstanceClassification::Named(declaration.clone()),
            callable: None,
            origin: module.source().module_identity().clone(),
            id,
            body: InstanceBody::Function(function),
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
        if self.instances.len() >= u32::MAX as usize {
            return Err(MirLoweringError::diagnostic(limit_diagnostic(
                "function instances",
                u32::MAX as usize,
                span,
            )));
        }
        let id = InstanceId::new(self.instances.len());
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
                .map(|ty| self.catalog.normalize_type(&ty))
            })
            .collect()
    }

    pub fn value_type(
        &self,
        ty: &Ty,
        substitution: &TypeSubstitution,
        span: Span,
    ) -> Result<ValueType, MirLoweringError> {
        self.check()?;
        let mut remaining = self.options.max_type_nodes;
        let ty = instantiate(
            ty,
            Some(substitution),
            self.options,
            &mut remaining,
            0,
            span,
        )?;
        let ty = self.catalog.normalize_type(&ty);
        if !ty.is_concrete()
            && !substitution
                .values()
                .any(|value| matches!((value).kind(), TyKind::Parameter(_)))
        {
            return Err(unresolved_type(&ty, span));
        }
        Ok(semantic_representation(&ty))
    }
}

fn limit_diagnostic(resource: &'static str, limit: usize, span: Span) -> Diagnostic {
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
