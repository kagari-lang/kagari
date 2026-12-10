//! Exact carrier schemas for open-generic Native adapters.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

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
    /// An exact authored function carrier, with dependent parameter and result types.
    Function {
        params: &'static [GenericParam],
        result: &'static GenericParam,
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
            Self::Function { params, result } => {
                params.iter().all(|param| param.valid(arity)) && result.valid(arity)
            }
        }
    }

    fn matches(
        self,
        ty: &Ty,
        argument_matches: impl Fn(usize, &Ty) -> bool + Copy,
        is_managed: impl Fn(&Ty) -> bool + Copy,
    ) -> bool {
        match self {
            Self::TypeParam(index) => argument_matches(index, ty),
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
                        .all(|(ty, &index)| argument_matches(index, ty))
                    && is_managed(ty)
            }
            Self::Function { params, result } => {
                let TyKind::Function {
                    params: actual,
                    result: actual_result,
                } = ty.kind()
                else {
                    return false;
                };
                params.len() == actual.len()
                    && params
                        .iter()
                        .zip(actual)
                        .all(|(param, ty)| param.matches(ty, argument_matches, is_managed))
                    && result.matches(actual_result, argument_matches, is_managed)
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

impl GenericResult {
    fn payload(self, ty: &Ty) -> Option<(GenericParam, &Ty, ResultEncoding)> {
        match self {
            Self::Value(schema) => Some((schema, ty, ResultEncoding::Direct)),
            Self::Option(schema) => {
                let TyKind::Enum(nominal) = ty.kind() else {
                    return None;
                };
                let [payload] = nominal.arguments.as_slice() else {
                    return None;
                };
                (nominal.declaration == option_declaration() && nominal.associated_types.is_empty())
                    .then_some((schema, payload, ResultEncoding::Option))
            }
        }
    }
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
        let authored_function_matches = |schema: GenericParam, ty: &Ty| {
            !matches!(schema, GenericParam::Function { .. })
                || schema.matches(
                    ty,
                    |index, ty| {
                        matches!(ty.kind(), TyKind::Parameter(actual)
                            if signature.generic_params.get(index) == Some(actual))
                    },
                    |_| true,
                )
        };
        if decl.function.host_policy.is_some()
            || decl.function.method_policy.receiver_access.is_some()
            || decl.concrete_result.is_some()
            || N::PARAMETERS.len() != signature.params.len()
            || !N::PARAMETERS.iter().all(|param| param.valid(arity))
            || !result.valid(arity)
            || !N::PARAMETERS
                .iter()
                .zip(&signature.params)
                .all(|(&schema, param)| authored_function_matches(schema, &param.ty))
            || (matches!(result, GenericParam::Function { .. })
                && !N::RESULT
                    .payload(&signature.return_type)
                    .is_some_and(|(schema, ty, _)| authored_function_matches(schema, ty)))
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
        let matches = |schema: GenericParam, ty: &Ty| {
            schema.matches(
                ty,
                |index, ty| import.instance.arguments.get(index) == Some(ty),
                |ty| storage.generic(ty).is_some(),
            )
        };
        let (schema, result_ty, encoding) = self.result.payload(&signature.result)?;
        if self.params.len() != signature.params.len()
            || !self
                .params
                .iter()
                .zip(&signature.params)
                .all(|(&schema, ty)| matches(schema, ty))
            || !matches(schema, result_ty)
        {
            return None;
        }
        let closures = prepare_closures(
            signature.params.iter().chain([result_ty]).chain(
                import
                    .callables
                    .iter()
                    .flat_map(|call| call.signature.params.iter().chain([&call.signature.result])),
            ),
            storage,
        );
        if self
            .params
            .iter()
            .copied()
            .zip(&signature.params)
            .chain([(schema, result_ty)])
            .any(|(schema, ty)| {
                matches!(schema, GenericParam::Function { .. })
                    && !storage
                        .type_token(ty)
                        .is_some_and(|token| closures.contains_key(&token))
            })
        {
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
                closures,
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
    pub(crate) closures: HashMap<u32, PreparedCallbackSignature>,
}

#[derive(Debug)]
pub(crate) struct PreparedCallbackSignature {
    pub(crate) params: Box<[PreparedValue]>,
    pub(crate) result: PreparedValue,
}

impl PreparedCallbackSignature {
    fn prepare(signature: &Signature, storage: &ManagedStorage) -> Option<Self> {
        Self::prepare_types(&signature.params, &signature.result, storage)
    }

    fn prepare_types(params: &[Ty], result: &Ty, storage: &ManagedStorage) -> Option<Self> {
        Some(Self {
            params: prepare_values(params, storage)?,
            result: PreparedValue::prepare(result, storage)?,
        })
    }
}

/// Only function values reachable through this context's exact carriers can be invoked.
/// A value such as `T = fn(Host) -> Unit` may still be transported opaquely.
fn prepare_closures<'a>(
    types: impl Iterator<Item = &'a Ty>,
    storage: &'a ManagedStorage,
) -> HashMap<u32, PreparedCallbackSignature> {
    let mut pending: Vec<_> = types.collect();
    let mut seen = HashSet::new();
    let mut closures = HashMap::new();
    while let Some(ty) = pending.pop() {
        let Some(token) = storage.type_token(ty).filter(|&token| seen.insert(token)) else {
            continue;
        };
        match ty.kind() {
            TyKind::Function { params, result } => {
                if let Some(signature) =
                    PreparedCallbackSignature::prepare_types(params, result, storage)
                {
                    closures.insert(token, signature);
                    pending.extend(params);
                    pending.push(result);
                }
            }
            TyKind::NativeObject(_) => {
                if let Some(owner) = storage.generic(ty) {
                    pending.extend(&owner.lanes);
                }
            }
            _ => {}
        }
    }
    closures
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

#[cfg(test)]
mod tests {
    use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
    use kagari_exec::{
        declarations::{FnDecl, callable::CallableImplementation},
        exec_types::ConcreteFunctionIdentity,
        native_import::binding_id,
    };
    use kagari_types::{
        declaration::{FnSignatureCore, Param},
        ty::GenericParam as TypeParameter,
    };

    use super::*;

    struct KeySelector;

    impl GenericNativeFn for KeySelector {
        const PARAMETERS: &'static [GenericParam] = &[GenericParam::Function {
            params: &[GenericParam::TypeParam(0)],
            result: &GenericParam::TypeParam(1),
        }];
        const RESULT: GenericResult =
            GenericResult::Value(GenericParam::Builtin(BuiltinType::Unit));

        fn call<'call>(_: &mut GenericCtx<'call, '_>) -> Result<GenericOutput<'call>, NativeFault> {
            unreachable!("schema test does not execute the provider")
        }
    }

    #[test]
    fn function_schema_checks_authored_binders_and_prepares_exact_application_tokens() {
        let cancel = CancellationToken::default();
        let binding = binding_id(
            &ModuleIdentity::single_file("generic-function-schema"),
            "key",
        )
        .unwrap();
        let [t, k] = [0, 1].map(|position| TypeParameter {
            owner: binding.clone().into(),
            position,
        });
        let unit = Ty::builtin(BuiltinType::Unit);
        let function = |param, result| {
            Ty::new(TyKind::Function {
                params: vec![param],
                result: Box::new(result),
            })
        };
        let mut decl = NativeDeclaration {
            declaration: binding.clone(),
            concrete_result: None,
            callable_requirements: vec![],
            function: FnDecl {
                host_policy: None,
                method_policy: Default::default(),
                implementation: CallableImplementation::Native(binding.clone()),
                signature: FnSignatureCore {
                    name: "key".into(),
                    generic_params: vec![t.clone(), k.clone()],
                    bounds: vec![],
                    params: vec![Param {
                        name: "selector".into(),
                        ty: function(t.as_type(), k.as_type()),
                        mutable: false,
                    }],
                    return_type: unit.clone(),
                },
            },
        };
        let adapter = GenericAdapter::new::<KeySelector>(&decl).unwrap();
        decl.function.signature.params[0].ty = function(k.as_type(), t.as_type());
        assert!(matches!(
            GenericAdapter::new::<KeySelector>(&decl),
            Err(NativeLinkFault::Mismatch)
        ));

        let element = Ty::builtin(BuiltinType::I32);
        let key = Ty::builtin(BuiltinType::U32);
        let callable = function(element.clone(), key.clone());
        let reversed = function(key.clone(), element.clone());
        let mut storage = ManagedStorage::default();
        for ty in [&unit, &element, &key, &callable, &reversed] {
            storage.prepare_type_token(ty, &cancel).unwrap();
        }
        let mut import = NativeImport {
            receiver_access: None,
            result_adapter: None,
            instance: ConcreteFunctionIdentity {
                declaration: binding.clone(),
                arguments: vec![element.clone(), key.clone()],
                generated: None,
            },
            binding,
            signature: Signature {
                params: vec![callable],
                result: unit,
            },
            requirements: vec![],
            callables: vec![],
        };
        let (prepared, _) = adapter.prepare(&import, &storage).unwrap();
        let signature = &prepared.closures[&prepared.params[0].token];
        assert_eq!(
            Some(signature.params[0].token),
            storage.type_token(&element)
        );
        assert_eq!(Some(signature.result.token), storage.type_token(&key));
        assert_ne!(signature.params[0].token, signature.result.token);
        import.signature.params[0] = reversed;
        assert!(adapter.prepare(&import, &storage).is_none());
    }
}
