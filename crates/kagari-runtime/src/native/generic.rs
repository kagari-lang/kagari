//! Exact carrier schemas for open-generic Native adapters.

use std::sync::Arc;

use kagari_exec::{declarations::NativeDeclaration, native_import::NativeImport};
use kagari_types::{
    callable::Signature,
    language::binding::option_declaration,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use crate::{
    native::{
        binding::{
            NativeFault, NativeLinkFault, ResultEncoding,
            storage::{ManagedStorage, PreparedStorage},
        },
        managed::NativeTarget,
    },
    vm::native::generic::{GenericCtx, GenericOutput},
};

/// The exact carrier an open-generic provider expects after substitution.
#[derive(Clone, Copy, Debug)]
pub enum GenericParam {
    /// A concrete application argument at this zero-based index.
    TypeParam(usize),
    /// An exact builtin type, including `Unit` and the reference type `String`.
    Builtin(BuiltinType),
    /// An open Native storage application with the given type argument indices.
    Managed {
        target: NativeTarget,
        arguments: &'static [usize],
    },
}

impl GenericParam {
    fn valid(self, arity: usize) -> bool {
        match self {
            Self::TypeParam(index) => index < arity,
            Self::Builtin(builtin) => builtin != BuiltinType::Never,
            Self::Managed { arguments, .. } => {
                !arguments.is_empty() && arguments.iter().all(|&index| index < arity)
            }
        }
    }

    fn matches(self, ty: &Ty, arguments: &[Ty], storage: &ManagedStorage) -> bool {
        match self {
            Self::TypeParam(index) => arguments.get(index) == Some(ty),
            Self::Builtin(builtin) => {
                matches!(ty.kind(), TyKind::Builtin(actual) if *actual == builtin)
            }
            Self::Managed {
                target,
                arguments: indices,
            } => {
                let TyKind::NativeObject(nominal) = ty.kind() else {
                    return false;
                };
                nominal.declaration == target.declaration()
                    && nominal.associated_types.is_empty()
                    && nominal.arguments.len() == indices.len()
                    && nominal
                        .arguments
                        .iter()
                        .zip(indices)
                        .all(|(ty, &index)| arguments.get(index) == Some(ty))
                    && storage.generic(ty).is_some()
            }
        }
    }
}

/// A direct return or a Core `Option` constructed by the Runtime.
#[derive(Clone, Copy, Debug)]
pub enum GenericResult {
    Value(GenericParam),
    Option(GenericParam),
}

/// One synchronous checked Native implementation shared by its concrete applications.
///
/// The provider never receives raw reference slots. The linker checks the
/// carrier schema against the installed declaration and each verified import.
pub trait GenericNativeFn: 'static {
    const PARAMETERS: &'static [GenericParam];
    const RESULT: GenericResult;

    fn call<'call>(cx: &mut GenericCtx<'call, '_>) -> Result<GenericOutput<'call>, NativeFault>;
}

type Invoke =
    for<'call, 'vm> fn(&mut GenericCtx<'call, 'vm>) -> Result<GenericOutput<'call>, NativeFault>;

#[derive(Debug)]
pub(super) struct GenericAdapter {
    params: &'static [GenericParam],
    result: GenericResult,
    invoke: Invoke,
}

impl GenericAdapter {
    pub(super) fn new<N: GenericNativeFn>(
        decl: &NativeDeclaration,
    ) -> Result<Self, NativeLinkFault> {
        let signature = &decl.function.signature;
        let arity = signature.generic_params.len();
        let (GenericResult::Value(result) | GenericResult::Option(result)) = N::RESULT;
        if decl.function.host_policy.is_some()
            || decl.function.method_policy.receiver_access.is_some()
            || decl.concrete_result.is_some()
            || N::PARAMETERS.len() != signature.params.len()
            || !N::PARAMETERS.iter().all(|param| param.valid(arity))
            || !result.valid(arity)
        {
            return Err(NativeLinkFault::Mismatch);
        }
        Ok(Self {
            params: N::PARAMETERS,
            result: N::RESULT,
            invoke: N::call,
        })
    }

    pub(super) fn prepare(
        &self,
        import: &NativeImport,
        storage: &ManagedStorage,
    ) -> Option<(PreparedGenericCall, ResultEncoding)> {
        if import.result_adapter.is_some() || import.receiver_access.is_some() {
            return None;
        }
        let signature = &import.signature;
        let arguments = &import.instance.arguments;
        if self.params.len() != signature.params.len()
            || !self
                .params
                .iter()
                .zip(&signature.params)
                .all(|(param, ty)| param.matches(ty, arguments, storage))
        {
            return None;
        }
        let (schema, result_ty, encoding) = match self.result {
            GenericResult::Value(schema) => (schema, &signature.result, ResultEncoding::Direct),
            GenericResult::Option(schema) => {
                let TyKind::Enum(nominal) = signature.result.kind() else {
                    return None;
                };
                let [payload] = nominal.arguments.as_slice() else {
                    return None;
                };
                if nominal.declaration != option_declaration()
                    || !nominal.associated_types.is_empty()
                {
                    return None;
                }
                (schema, payload, ResultEncoding::Option)
            }
        };
        if !schema.matches(result_ty, arguments, storage) {
            return None;
        }
        let callbacks = import
            .callables
            .iter()
            .map(|callback| PreparedCallbackSignature::prepare(&callback.signature, storage))
            .collect::<Option<_>>()?;
        Some((
            PreparedGenericCall {
                invoke: self.invoke,
                params: prepare_values(&signature.params, storage)?,
                result: PreparedValue::prepare(result_ty, storage)?,
                callbacks,
            },
            encoding,
        ))
    }
}

#[derive(Debug)]
pub(crate) struct PreparedGenericCall {
    pub(crate) invoke: Invoke,
    pub(crate) params: Box<[PreparedValue]>,
    pub(crate) result: PreparedValue,
    pub(crate) callbacks: Box<[PreparedCallbackSignature]>,
}

#[derive(Debug)]
pub(crate) struct PreparedCallbackSignature {
    pub(crate) params: Box<[PreparedValue]>,
    pub(crate) result: PreparedValue,
}

impl PreparedCallbackSignature {
    fn prepare(signature: &Signature, storage: &ManagedStorage) -> Option<Self> {
        Some(Self {
            params: prepare_values(&signature.params, storage)?,
            result: PreparedValue::prepare(&signature.result, storage)?,
        })
    }
}

#[derive(Debug)]
pub(crate) struct PreparedValue {
    pub(crate) ty: Ty,
    pub(crate) token: u32,
    pub(crate) storage: Option<Arc<PreparedStorage>>,
}

impl PreparedValue {
    fn prepare(ty: &Ty, storage: &ManagedStorage) -> Option<Self> {
        if ty.is_never() || matches!(ty.kind(), TyKind::Host(_)) {
            return None;
        }
        Some(Self {
            ty: ty.clone(),
            token: storage.type_token(ty)?,
            storage: storage.generic(ty).cloned(),
        })
    }
}

fn prepare_values(types: &[Ty], storage: &ManagedStorage) -> Option<Box<[PreparedValue]>> {
    types
        .iter()
        .map(|ty| PreparedValue::prepare(ty, storage))
        .collect()
}
