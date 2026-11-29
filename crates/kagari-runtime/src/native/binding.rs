//! Checked Rust conversion views prepared once for a concrete executable import.
use crate::{
    Runtime,
    error::RuntimeError,
    execution::roots::SessionId,
    execution_metadata::managed::sources::MetadataSource,
    frame::types::{
        TypeEnvironment, arguments::ScopedSignature, compatibility::TypeView,
        operations::OperationBindings,
    },
    module::ExecutableModule,
    native::{
        context::{LinkedCallable, LinkedOperation, NativeCall},
        conversion::context::ConversionContext,
        declarations::SelectedCall,
        host::path::LinkedPathOperation,
        primitive::NativePrimitive,
        result::LinkedResultAdapter,
        types::{Type, same_definition},
    },
    value::view::ValueView,
};
use kagari_common::identity::{
    scoped::DefinitionReferences,
    table::{DefinitionId, DefinitionTable},
};
use kagari_contract::callable::receiver::accepts_owned;
use kagari_types::{
    callable::Signature,
    declaration::{
        FnDecl,
        host::{HostCallPolicy, requires_host_policy},
    },
    reference::ReferenceAccess,
    ty::Ty,
};
use std::{
    fmt, slice,
    sync::{Arc, OnceLock},
};

pub type NativeResult<T> = Result<T, RuntimeError>;

pub(crate) type NativeStatus = Result<(), Box<RuntimeError>>;

type ErasedNativeEntry = dyn for<'call> Fn(&mut NativeCall<'call>) -> NativeStatus + Send + Sync;

pub(crate) type MappingPreparation =
    dyn Fn(&ConversionContext<'_>, &ScopedSignature) -> NativeResult<()> + Send + Sync;

/// Exact conversions retain scoped semantic types; generic views inherit their declared slot.
#[derive(Debug, Clone)]
pub enum Codec {
    Exact(Type),
    Value,
    Object {
        declaration: DefinitionId,
        definitions: DefinitionTable,
    },

    Callable,
}

impl Codec {
    /// Receiver overrides must retain exact type/identity or the same generic view codec.
    pub(crate) fn receiver_shape_matches(&self, method: &Self) -> bool {
        match (self, method) {
            (Self::Exact(left), Self::Exact(right)) => left.same_type(right),
            (
                Self::Object {
                    declaration: left,
                    definitions: left_scope,
                },
                Self::Object {
                    declaration: right,
                    definitions: right_scope,
                },
            ) => same_definition(*left, left_scope, *right, right_scope),
            (Self::Value, Self::Value) | (Self::Callable, Self::Callable) => true,
            _ => false,
        }
    }

    pub(crate) fn accepts(&self, ty: &Ty, definitions: &DefinitionTable) -> bool {
        match self {
            Self::Exact(expected) => Type::from_semantic(ty.clone(), definitions)
                .is_ok_and(|actual| expected.same_type(&actual)),
            Self::Value => true,
            Self::Object {
                declaration,
                definitions: source,
            } => {
                matches!(ty, Ty::NativeObject(nominal) if same_definition(*declaration, source, nominal.declaration, definitions))
            }

            Self::Callable => matches!(ty, Ty::Function { .. }),
        }
    }
}

/// Shared native registration. Captured services must support shared use across
/// independent runtimes; mutable Send-only state belongs in a runtime payload.
///
/// ```compile_fail
/// use std::rc::Rc;
/// use kagari_runtime::{native::binding::{Codec, NativeBinding}, value::view::ValueView};
/// let local = Rc::new(1);
/// let binding = NativeBinding::new(Vec::<Codec>::new(), Codec::Value, move |_| {
///     Ok(ValueView::from(*local))
/// });
/// ```
#[derive(Clone)]
pub struct NativeBinding {
    pub(crate) prepare_mapping: Option<Arc<MappingPreparation>>,
    pub(crate) host_policy: Option<HostCallPolicy>,
    pub(crate) arguments: Box<[Codec]>,
    pub(crate) result: Codec,
    pub(crate) entry: BindingEntry,
    pub(crate) converted_result: bool,
    pub(crate) requirement_owner: Option<(DefinitionId, DefinitionTable)>,
    pub(crate) receiver_access: Option<ReferenceAccess>,
}

/// Primitive authority owns the implementation; a callback cannot claim its effects.
#[derive(Clone)]
pub(crate) enum BindingEntry {
    Callback(Arc<ErasedNativeEntry>),
    Primitive(NativePrimitive),
    PathOperation,
}

impl fmt::Debug for NativeBinding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativeBinding")
            .field("arguments", &self.arguments)
            .field("result", &self.result)
            .finish_non_exhaustive()
    }
}

impl NativeBinding {
    /// Explicit low-level conversion contract. The body remains trusted Rust;
    /// dynamic values are checked at the return boundary.
    pub fn new(
        arguments: impl Into<Box<[Codec]>>,
        result: Codec,
        entry: impl for<'call> Fn(&mut NativeCall<'call>) -> NativeResult<ValueView<'call>>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self::scoped(arguments, result, move |call| {
            let value = entry(call)?;
            call.set_result(value)
        })
    }

    /// Bind an entry which stages its result in the protected call context.
    /// All authoring forms enter this one erased protocol; script Result::Err
    /// remains an ordinary staged value rather than an invocation error.
    pub fn scoped(
        arguments: impl Into<Box<[Codec]>>,
        result: Codec,
        entry: impl for<'call> Fn(&mut NativeCall<'call>) -> NativeResult<()> + Send + Sync + 'static,
    ) -> Self {
        Self {
            prepare_mapping: None,
            host_policy: None,
            arguments: arguments.into(),
            result,
            entry: BindingEntry::Callback(Arc::new(move |call| entry(call).map_err(Box::new))),
            converted_result: false,
            requirement_owner: None,
            receiver_access: None,
        }
    }

    pub(crate) fn path_operation(declaration: &FnDecl) -> NativeResult<Self> {
        let policy = declaration.host_policy.clone().ok_or_else(|| {
            RuntimeError::metadata_conflict(
                "native path operation requires an explicit Host policy",
            )
        })?;
        Ok(Self {
            arguments: vec![Codec::Value; declaration.params.len()].into(),
            result: Codec::Value,
            host_policy: Some(policy),
            entry: BindingEntry::PathOperation,
            converted_result: true,
            receiver_access: None,
            requirement_owner: None,
            prepare_mapping: None,
        })
    }

    pub(crate) fn check_policies(&self, declaration: &FnDecl) -> NativeResult<()> {
        if self.host_policy.is_none() && requires_host_policy(declaration) {
            return Err(RuntimeError::metadata_conflict(
                "external handle signature requires a Host policy on the binding",
            ));
        }
        if self.receiver_access != declaration.method_policy.receiver_access
            || self.host_policy != declaration.host_policy
            || self
                .host_policy
                .as_ref()
                .is_some_and(|policy| policy.passing.len() != declaration.params.len())
        {
            return Err(RuntimeError::metadata_conflict(
                "binding differs from declared native access policy",
            ));
        }
        Ok(())
    }

    pub(crate) fn check(
        &self,
        signature: &Signature,
        definitions: &DefinitionTable,
    ) -> NativeResult<()> {
        signature
            .visit_definition_ids(
                &mut |id| Ok(definitions.resolve(*id).map(|_| ())?),
                &Default::default(),
            )
            .map_err(|cause| RuntimeError::metadata_conflict(cause.to_string()))?;
        if let Some(access) = self.receiver_access
            && !signature
                .params
                .first()
                .is_some_and(|receiver| accepts_owned(Some(access), receiver))
        {
            return Err(RuntimeError::metadata_conflict(
                "receiver loan requires native storage",
            ));
        }
        if self.arguments.len() != signature.params.len()
            || self
                .arguments
                .iter()
                .zip(&signature.params)
                .any(|(codec, ty)| !codec.accepts(ty, definitions))
            || !self.result.accepts(&signature.result, definitions)
        {
            return Err(RuntimeError::metadata_conflict(
                "native codec does not match the Kagari declaration",
            ));
        }
        if let BindingEntry::Primitive(primitive) = self.entry
            && !primitive.accepts_signature(signature)
        {
            return Err(RuntimeError::metadata_conflict(
                "native primitive signature relationship",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct LinkedNativeFunction {
    pub(crate) declaration: DefinitionId,
    pub(crate) binding: NativeBinding,
    pub(crate) path_operation: Option<LinkedPathOperation>,
    pub(crate) signature: Signature,
    pub(crate) prepared_signature: OnceLock<ScopedSignature>,
    pub(crate) selected: Box<[LinkedOperation]>,
    pub(crate) result_adapter: Option<LinkedResultAdapter>,
}

impl LinkedNativeFunction {
    /// Prepare closed facts before candidate publication. Their immutable provenance
    /// creates neither an executable retention lease nor a program ownership cycle.
    pub(crate) fn prepare_signature(
        &self,
        runtime: &mut Runtime,
        owner: &ExecutableModule,
    ) -> NativeResult<()> {
        let params = runtime.type_arguments(owner, None, &self.signature.params)?;
        let result = runtime
            .type_arguments(owner, None, slice::from_ref(&self.signature.result))?
            .pop()
            .ok_or_else(|| RuntimeError::module_validation("native result type scope"))?;
        let signature = ScopedSignature { params, result };
        self.prepare_mapping(runtime, owner, &signature)?;
        for (index, operation) in self.selected.iter().enumerate() {
            if index.is_multiple_of(1024) {
                runtime.resources().poll_execution()?;
            }
            if let LinkedOperation::Ready(callable) = operation {
                callable.prepare_signature(runtime, owner)?;
            }
        }
        self.prepared_signature
            .set(signature)
            .map_err(|_| RuntimeError::module_validation("duplicate native signature preparation"))
    }

    pub(crate) fn type_signature(&self) -> NativeResult<&ScopedSignature> {
        self.prepared_signature
            .get()
            .ok_or_else(|| RuntimeError::module_validation("native signature is not prepared"))
    }

    fn prepare_mapping(
        &self,
        runtime: &mut Runtime,
        owner: &ExecutableModule,
        signature: &ScopedSignature,
    ) -> NativeResult<()> {
        if let Some(prepare) = &self.binding.prepare_mapping {
            prepare(&ConversionContext::for_mapping(runtime, owner)?, signature)?;
        }
        Ok(())
    }

    pub(crate) fn check_requirement(
        &self,
        owner: &ExecutableModule,
        key: &SelectedCall,
    ) -> NativeResult<()> {
        let (declaration, definitions) = match &self.binding.requirement_owner {
            Some((declaration, definitions)) => (*declaration, definitions),
            None => (self.declaration, owner.definitions()),
        };
        if !same_definition(declaration, definitions, key.declaration, &key.definitions) {
            return Err(RuntimeError::module_validation(
                "foreign native callable requirement",
            ));
        }
        Ok(())
    }

    pub(crate) fn apply(
        &self,
        runtime: &mut Runtime,
        execution: SessionId,
        owner: &ExecutableModule,
        environment: TypeEnvironment,
        operations: &OperationBindings,
        protected: &mut Vec<MetadataSource<'_>>,
    ) -> NativeResult<Self> {
        let snapshot = runtime.environment_snapshot_in(protected, &environment)?;
        let params = runtime.type_arguments(
            owner,
            Some(environment.types.clone()),
            &self.signature.params,
        )?;
        let result = runtime
            .type_arguments(
                owner,
                Some(environment.types.clone()),
                slice::from_ref(&self.signature.result),
            )?
            .pop()
            .ok_or_else(|| RuntimeError::module_validation("native return type"))?;
        let scoped = ScopedSignature { params, result };
        self.prepare_mapping(runtime, owner, &scoped)?;
        let signature = Signature {
            params: scoped
                .params
                .iter()
                .map(|argument| argument.ty().clone())
                .collect(),
            result: scoped.result.ty().clone(),
        };
        Ok(Self {
            declaration: self.declaration,
            binding: self.binding.clone(),
            path_operation: self.path_operation.clone(),
            signature,
            prepared_signature: OnceLock::from(scoped),
            result_adapter: self
                .result_adapter
                .as_ref()
                .map(|adapter| adapter.apply(runtime, owner, environment.clone()))
                .transpose()?,
            selected: self
                .selected
                .iter()
                .map(|operation| match operation {
                    LinkedOperation::Ready(callable) => {
                        callable.prepare_signature(runtime, owner)?;
                        Ok(LinkedOperation::Ready(callable.clone()))
                    }
                    LinkedOperation::Forward(required) => {
                        let receiver = TypeView::new(
                            &required.receiver,
                            owner,
                            Some(environment.types.as_ref()),
                        )
                        .identity()
                        .ok_or_else(|| {
                            RuntimeError::module_validation("native operation receiver identity")
                        })?;
                        let resolved = environment.types.resolve_requirement(required)?;
                        let resolved = owner.identity_admission().runtime_in(
                            &resolved,
                            &runtime.definition_context().snapshot(),
                            &Default::default(),
                        )?;
                        let operation = operations
                            .operation(&snapshot.groups, &resolved, &receiver)
                            .ok_or_else(|| {
                                RuntimeError::module_validation(
                                    "native constraint operation environment",
                                )
                            })?;
                        Ok(LinkedOperation::Ready(LinkedCallable::prepare(
                            runtime, execution, owner, &snapshot, required, operation, protected,
                        )?))
                    }
                })
                .collect::<NativeResult<Vec<_>>>()?
                .into_boxed_slice(),
        })
    }
}
