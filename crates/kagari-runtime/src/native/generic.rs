//! Exact carrier schemas for open-generic Native adapters.

pub(crate) mod indexed;
pub(crate) mod nominal;

use self::{indexed::IndexOperation, nominal::Shape};

use std::{
    any::TypeId,
    collections::{HashMap, HashSet},
    fmt,
    sync::Arc,
};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::program::SlotBank;
use kagari_exec::{declarations::NativeDeclaration, native_import::NativeImport};
use kagari_types::{
    callable::Signature,
    language::binding::option_declaration,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

use crate::{
    code::aggregate::{AggregateContracts, field_position},
    native::{
        binding::{
            NativeFault, NativeLinkFault, ReferenceType, ResultEncoding,
            storage::{ManagedStorage, NativeStorageFault},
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
    /// An array whose exact element type is the application argument at this index.
    Array(usize),
    /// An exact builtin type, including `Unit` and the reference type `String`.
    Builtin(BuiltinType),
    /// An exact closed reference type built by [`Self::exact`].
    #[non_exhaustive]
    Exact { ty: fn() -> Ty, carrier: TypeId },
    /// A lane-backed Native storage application with the given type argument indices.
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
    /// Bind an exact closed reference such as `NativeEnum<Schema>`, including
    /// as a callback result. Both installation and linking check its full type.
    #[allow(private_bounds, reason = "Native reference carriers are sealed")]
    pub const fn exact<T: ReferenceType>() -> Self {
        Self::Exact {
            ty: T::ty,
            carrier: TypeId::of::<T>(),
        }
    }

    fn valid(self, arity: usize) -> bool {
        match self {
            Self::Exact { .. } => true,
            Self::TypeParam(index) | Self::Array(index) => index < arity,
            Self::Builtin(builtin) => builtin != BuiltinType::Never,
            Self::Managed { arguments, .. } => arguments.iter().all(|&index| index < arity),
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
            Self::Exact { ty: expected, .. } => expected() == *ty,
            Self::TypeParam(index) => argument_matches(index, ty),
            Self::Array(index) => {
                matches!(ty.kind(), TyKind::Array(element) if argument_matches(index, element))
            }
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
    /// Core Option of an ordered pair of application arguments or two scalars.
    OptionPair(&'static [GenericParam; 2]),
}

impl GenericResult {
    fn valid(self, arity: usize) -> bool {
        match self {
            Self::Value(schema) | Self::Option(schema) => schema.valid(arity),
            Self::OptionPair(fields) => match fields {
                [GenericParam::TypeParam(a), GenericParam::TypeParam(b)] => {
                    *a < arity && *b < arity
                }
                [GenericParam::Builtin(a), GenericParam::Builtin(b)] => [a, b]
                    .into_iter()
                    .all(|ty| !matches!(ty, BuiltinType::String | BuiltinType::Never)),
                _ => false,
            },
        }
    }

    fn matches_payload(
        self,
        ty: &Ty,
        argument_matches: impl Fn(usize, &Ty) -> bool + Copy,
        is_managed: impl Fn(&Ty) -> bool + Copy,
    ) -> bool {
        match self {
            Self::Value(schema) | Self::Option(schema) => {
                schema.matches(ty, argument_matches, is_managed)
            }
            Self::OptionPair(schemas) => pair_fields(ty).is_some_and(|fields| {
                schemas
                    .iter()
                    .zip(fields)
                    .all(|(schema, field)| schema.matches(field, argument_matches, is_managed))
            }),
        }
    }

    fn payload(self, ty: &Ty) -> Option<(&Ty, ResultEncoding)> {
        match self {
            Self::Value(_) => Some((ty, ResultEncoding::Direct)),
            Self::Option(_) | Self::OptionPair(..) => {
                let TyKind::Enum(nominal) = ty.kind() else {
                    return None;
                };
                let [payload] = nominal.arguments.as_slice() else {
                    return None;
                };
                (nominal.declaration == option_declaration() && nominal.associated_types.is_empty())
                    .then_some((payload, ResultEncoding::Option))
            }
        }
    }
}

fn pair_fields(ty: &Ty) -> Option<&[Ty; 2]> {
    let TyKind::Tuple(fields) = ty.kind() else {
        return None;
    };
    fields.as_slice().try_into().ok()
}

type Bound = dyn for<'call, 'vm> Fn(&mut GenericCtx<'call, 'vm>) -> Result<GenericOutput<'call>, NativeFault>
    + Send
    + Sync;

#[derive(Clone)]
pub(crate) enum Invoke {
    Plain(Plain),
    Bound(Arc<Bound>),
    Indexed(IndexOperation),
}

impl fmt::Debug for Invoke {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Plain(_) => "Plain",
            Self::Bound(_) => "Bound",
            Self::Indexed(_) => "Indexed",
        })
    }
}

impl Invoke {
    pub(crate) fn call<'call>(
        &self,
        cx: &mut GenericCtx<'call, '_>,
    ) -> Result<GenericOutput<'call>, NativeFault> {
        match self {
            Self::Plain(f) => f(cx),
            Self::Bound(f) => f(cx),
            Self::Indexed(operation) => cx.indexed(*operation),
        }
    }
}

type Plain =
    for<'call, 'vm> fn(&mut GenericCtx<'call, 'vm>) -> Result<GenericOutput<'call>, NativeFault>;

#[derive(Debug)]
/// A scoped provider with installation-owned configuration. Its signature is
/// checked against the authorized declaration and each concrete import.
pub struct GenericAdapter {
    nested: &'static [GenericParam],
    params: &'static [GenericParam],
    result: GenericResult,
    invoke: Invoke,
}

impl GenericAdapter {
    /// Register a scoped function pointer without captured state.
    pub fn plain(
        params: &'static [GenericParam],
        result: GenericResult,
        call: for<'call, 'vm> fn(
            &mut GenericCtx<'call, 'vm>,
        ) -> Result<GenericOutput<'call>, NativeFault>,
    ) -> Self {
        Self {
            params,
            result,
            nested: &[],
            invoke: Invoke::Plain(call),
        }
    }

    /// Capture provider state once. The closure receives a fresh scope on every call.
    pub fn configured(
        params: &'static [GenericParam],
        result: GenericResult,
        call: impl for<'call, 'vm> Fn(
            &mut GenericCtx<'call, 'vm>,
        ) -> Result<GenericOutput<'call>, NativeFault>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            params,
            result,
            nested: &[],
            invoke: Invoke::Bound(Arc::new(call)),
        }
    }

    /// Bind additional exact enum or struct carriers reached through payloads or
    /// public fields. Linking rejects duplicate, private or unreachable nested layouts.
    /// Exact carriers already named in the signature need no extra registration.
    pub fn with_nominals(mut self, nested: &'static [GenericParam]) -> Self {
        self.nested = nested;
        self
    }

    pub(super) fn validate(&self, decl: &NativeDeclaration) -> Result<(), NativeLinkFault> {
        let signature = &decl.function.signature;
        let arity = signature.generic_params.len();
        let authored_argument = |index, ty: &Ty| {
            matches!(ty.kind(), TyKind::Parameter(actual)
                if signature.generic_params.get(index) == Some(actual))
        };
        if matches!(self.invoke, Invoke::Indexed(_))
            && !matches!(
                self.params,
                [
                    GenericParam::Managed { .. },
                    GenericParam::Builtin(BuiltinType::U64),
                    ..
                ]
            )
        {
            return Err(NativeLinkFault::Mismatch);
        }
        if decl.function.host_policy.is_some()
            || decl.function.method_policy.receiver_access.is_some()
            || decl.concrete_result.is_some()
            || self.params.len() != signature.params.len()
            || !self.params.iter().all(|param| param.valid(arity))
            || !self.result.valid(arity)
            || !self
                .params
                .iter()
                .zip(&signature.params)
                .all(|(&schema, param)| schema.matches(&param.ty, authored_argument, |_| true))
            || !self
                .result
                .payload(&signature.return_type)
                .is_some_and(|(ty, _)| self.result.matches_payload(ty, authored_argument, |_| true))
        {
            return Err(NativeLinkFault::Mismatch);
        }
        Ok(())
    }

    fn match_application<'a>(
        &self,
        import: &'a NativeImport,
        storage: &ManagedStorage,
    ) -> Option<(&'a Ty, ResultEncoding)> {
        if import.result_adapter.is_some() || import.receiver_access.is_some() {
            return None;
        }
        let signature = &import.signature;
        let argument_matches = |index, ty: &Ty| import.instance.arguments.get(index) == Some(ty);
        let is_managed = |ty: &Ty| storage.generic(ty).is_some();
        let (result_ty, encoding) = self.result.payload(&signature.result)?;
        if self.params.len() != signature.params.len()
            || !self
                .params
                .iter()
                .zip(&signature.params)
                .all(|(&schema, ty)| schema.matches(ty, argument_matches, is_managed))
            || !self
                .result
                .matches_payload(result_ty, argument_matches, is_managed)
        {
            return None;
        }
        Some((result_ty, encoding))
    }

    pub(super) fn prepare(
        &self,
        import: &NativeImport,
        storage: &mut ManagedStorage,
        layouts: &AggregateContracts,
        cancel: &CancellationToken,
    ) -> Result<(PreparedGenericCall, ResultEncoding), NativeLinkFault> {
        let (result_ty, encoding) = self
            .match_application(import, storage)
            .ok_or(NativeLinkFault::Mismatch)?;
        let signature = &import.signature;
        let nominals = self.nominals(&signature.params, result_ty, storage, layouts, cancel)?;
        let Access { closures, arrays } = prepare_access(
            signature.params.iter().chain([result_ty]).chain(
                import
                    .callables
                    .iter()
                    .flat_map(|call| call.signature.params.iter().chain([&call.signature.result])),
            ),
            &nominals,
            storage,
            cancel,
        )?;
        let access_prepared = |schema, ty: &Ty| match schema {
            GenericParam::Function { .. } => storage
                .type_token(ty)
                .is_some_and(|token| closures.contains_key(&token)),
            GenericParam::Array(_) => storage
                .type_token(ty)
                .is_some_and(|token| arrays.contains_key(&token)),
            _ => true,
        };
        if !self
            .params
            .iter()
            .zip(&signature.params)
            .all(|(&schema, ty)| access_prepared(schema, ty))
        {
            return Err(NativeLinkFault::Mismatch);
        }
        let result = match self.result {
            GenericResult::Value(schema) | GenericResult::Option(schema) => {
                if !access_prepared(schema, result_ty) {
                    return Err(NativeLinkFault::Mismatch);
                }
                PreparedGenericResult::Single(
                    PreparedValue::prepare(result_ty, storage).ok_or(NativeLinkFault::Mismatch)?,
                )
            }
            GenericResult::OptionPair(..) => PreparedGenericResult::OptionPair(
                PreparedPair::prepare(
                    pair_fields(result_ty).ok_or(NativeLinkFault::Mismatch)?,
                    storage,
                )
                .ok_or(NativeLinkFault::Mismatch)?,
            ),
        };
        let callbacks = import
            .callables
            .iter()
            .map(|callback| PreparedCallbackSignature::prepare(&callback.signature, storage))
            .collect::<Option<_>>()
            .ok_or(NativeLinkFault::Mismatch)?;
        Ok((
            PreparedGenericCall {
                invoke: self.invoke.clone(),
                nominals,
                params: prepare_parameters(&signature.params, storage)
                    .ok_or(NativeLinkFault::Mismatch)?,
                result,
                callbacks,
                closures,
                arrays,
            },
            encoding,
        ))
    }
}

#[derive(Debug)]
pub(crate) struct PreparedGenericCall {
    pub(crate) invoke: Invoke,
    pub(crate) nominals: nominal::Nominals,
    pub(crate) params: Box<[PreparedParameter]>,
    pub(crate) result: PreparedGenericResult,
    pub(crate) callbacks: Box<[PreparedCallbackSignature]>,
    pub(crate) closures: HashMap<u32, PreparedCallbackSignature>,
    pub(crate) arrays: HashMap<u32, PreparedValue>,
}

#[derive(Debug)]
pub(crate) enum PreparedGenericResult {
    Single(PreparedValue),
    OptionPair(PreparedPair),
}

impl PreparedGenericResult {
    pub(crate) fn single(&self) -> Option<&PreparedValue> {
        match self {
            Self::Single(value) => Some(value),
            Self::OptionPair(_) => None,
        }
    }
}

/// A structural tuple has no nominal layout record. Derive its offsets by
/// the same rule as verified tuple construction and field access.
#[derive(Debug)]
pub(crate) struct PreparedPair {
    pub(crate) fields: [PreparedValue; 2],
    pub(crate) positions: [(SlotBank, usize); 2],
    pub(crate) counts: [usize; 2],
}

impl PreparedPair {
    fn prepare([first, second]: &[Ty; 2], storage: &ManagedStorage) -> Option<Self> {
        let mut counts = [0; 2];
        Some(Self {
            fields: [
                PreparedValue::prepare(first, storage)?,
                PreparedValue::prepare(second, storage)?,
            ],
            positions: [first, second].map(|ty| field_position(&mut counts, ty)),
            counts,
        })
    }
}

#[derive(Debug)]
pub(crate) struct PreparedCallbackSignature {
    pub(crate) reference_count: usize,
    pub(crate) params: Box<[PreparedValue]>,
    pub(crate) result: PreparedValue,
}

impl PreparedCallbackSignature {
    fn prepare(signature: &Signature, storage: &ManagedStorage) -> Option<Self> {
        Self::prepare_types(&signature.params, &signature.result, storage)
    }

    fn prepare_types(params: &[Ty], result: &Ty, storage: &ManagedStorage) -> Option<Self> {
        Some(Self {
            reference_count: params
                .iter()
                .filter(|ty| SlotBank::for_value(ty) == SlotBank::Ref)
                .count(),
            params: prepare_values(params, storage)?,
            result: PreparedValue::prepare(result, storage)?,
        })
    }
}

fn poll(cancel: &CancellationToken) -> Result<(), NativeLinkFault> {
    cancel
        .check()
        .map_err(|_| NativeStorageFault::Cancelled.into())
}

struct Access {
    closures: HashMap<u32, PreparedCallbackSignature>,
    arrays: HashMap<u32, PreparedValue>,
}

/// Prepare access only through exact carriers reachable by this context.
/// A value such as `T = fn(Host) -> Unit` may still be transported opaquely.
fn prepare_access<'a>(
    types: impl Iterator<Item = &'a Ty>,
    nominals: &'a nominal::Nominals,
    storage: &'a ManagedStorage,
    cancel: &CancellationToken,
) -> Result<Access, NativeLinkFault> {
    let mut pending: Vec<_> = types.collect();
    for aggregate in nominals.values() {
        match &aggregate.shape {
            Shape::Struct(fields) => pending.extend(fields.iter().map(|(_, value)| &value.ty)),
            Shape::Enum(variants) => {
                for variant in variants {
                    pending.extend(variant.fields.iter().map(|field| &field.value.ty));
                }
            }
        }
    }
    let mut seen = HashSet::new();
    let mut closures = HashMap::new();
    let mut arrays = HashMap::new();
    while let Some(ty) = pending.pop() {
        poll(cancel)?;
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
            TyKind::Array(element) => {
                if let Some(value) = PreparedValue::prepare(element, storage) {
                    arrays.insert(token, value);
                    pending.push(element);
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
    Ok(Access { closures, arrays })
}

#[derive(Debug)]
pub(crate) struct PreparedValue {
    pub(crate) ty: Ty,
    pub(crate) token: u32,
    pub(crate) bank: SlotBank,
}

impl PreparedValue {
    pub(crate) fn prepare(ty: &Ty, storage: &ManagedStorage) -> Option<Self> {
        if ty.is_never() || matches!(ty.kind(), TyKind::Host(_)) {
            return None;
        }
        let token = storage.type_token(ty)?;
        Some(Self {
            ty: ty.clone(),
            token,
            bank: storage.bank(token)?,
        })
    }
}

#[derive(Debug)]
pub(crate) struct PreparedParameter {
    pub(crate) value: PreparedValue,
    pub(crate) offset: usize,
}

fn prepare_parameters(types: &[Ty], storage: &ManagedStorage) -> Option<Box<[PreparedParameter]>> {
    let mut counts = [0; 2];
    types
        .iter()
        .map(|ty| {
            let (_, offset) = field_position(&mut counts, ty);
            Some(PreparedParameter {
                value: PreparedValue::prepare(ty, storage)?,
                offset,
            })
        })
        .collect()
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
        language::binding::option,
        ty::GenericParam as TypeParameter,
    };

    use super::*;
    use crate::native::binding::{NativeEnum, NativeNominalSchema};

    fn echo<'call>(cx: &mut GenericCtx<'call, '_>) -> Result<GenericOutput<'call>, NativeFault> {
        cx.arg(0).map(GenericOutput::Value)
    }

    struct OptionSchema;

    impl NativeNominalSchema for OptionSchema {
        const PACKAGE: &'static str = "kagari-core";
        const MODULE: &'static [&'static str] = &["option"];
        const NAME: &'static str = "Option";
    }

    #[test]
    fn array_schema_checks_authored_binders_and_exact_linked_elements() {
        let cancel = CancellationToken::default();
        let binding =
            binding_id(&ModuleIdentity::single_file("generic-array-schema"), "echo").unwrap();
        let [t, u] = [0, 1].map(|position| TypeParameter {
            owner: binding.clone().into(),
            position,
        });
        let array = |ty| Ty::array(Box::new(ty));
        let mut decl = NativeDeclaration {
            declaration: binding.clone(),
            concrete_result: None,
            callable_requirements: vec![],
            function: FnDecl {
                host_policy: None,
                method_policy: Default::default(),
                implementation: CallableImplementation::Native(binding.clone()),
                signature: FnSignatureCore {
                    name: "echo".into(),
                    generic_params: vec![t.clone(), u.clone()],
                    bounds: vec![],
                    params: vec![Param {
                        name: "source".into(),
                        ty: array(t.as_type()),
                        mutable: false,
                    }],
                    return_type: array(t.as_type()),
                },
            },
        };
        // Coincidentally equal substitutions cannot prove which binder was declared.
        // Check the bare case independently of the array element schema below.
        let mut bare = decl.clone();
        bare.function.signature.params[0].ty = t.as_type();
        bare.function.signature.return_type = t.as_type();
        let swapped = GenericAdapter::plain(
            &[GenericParam::TypeParam(1)],
            GenericResult::Value(GenericParam::TypeParam(0)),
            echo,
        );
        assert!(matches!(
            swapped.validate(&bare),
            Err(NativeLinkFault::Mismatch)
        ));
        let adapter = GenericAdapter::plain(
            &[GenericParam::Array(0)],
            GenericResult::Value(GenericParam::Array(0)),
            echo,
        );
        adapter.validate(&decl).unwrap();
        decl.function.signature.params[0].ty = array(u.as_type());
        assert!(matches!(
            adapter.validate(&decl),
            Err(NativeLinkFault::Mismatch)
        ));
        assert!(!GenericParam::Array(2).valid(2));

        let i32_type = Ty::builtin(BuiltinType::I32);
        let u32_type = Ty::builtin(BuiltinType::U32);
        let signed = array(i32_type.clone());
        let unsigned = array(u32_type.clone());
        let mut storage = ManagedStorage::default();
        for ty in [&i32_type, &u32_type, &signed, &unsigned] {
            storage.prepare_type_token(ty, &cancel).unwrap();
        }
        let mut import = NativeImport {
            receiver_access: None,
            result_adapter: None,
            instance: ConcreteFunctionIdentity {
                declaration: binding.clone(),
                arguments: vec![i32_type.clone(), u32_type],
                generated: None,
            },
            binding,
            signature: Signature {
                params: vec![signed.clone()],
                result: signed.clone(),
            },
            requirements: vec![],
            callables: vec![],
        };
        let (prepared, _) = adapter
            .prepare(
                &import,
                &mut storage,
                &AggregateContracts::default(),
                &cancel,
            )
            .unwrap();
        let scalar_adapter = GenericAdapter::plain(
            &[GenericParam::TypeParam(0)],
            GenericResult::Value(GenericParam::TypeParam(0)),
            echo,
        );
        scalar_adapter.validate(&bare).unwrap();
        let mut scalar = import.clone();
        scalar.signature.params[0] = i32_type.clone();
        scalar.signature.result = i32_type.clone();
        for second in [Ty::builtin(BuiltinType::U32), i32_type.clone()] {
            scalar.instance.arguments[1] = second;
            let (call, _) = scalar_adapter
                .prepare(
                    &scalar,
                    &mut storage,
                    &AggregateContracts::default(),
                    &cancel,
                )
                .unwrap();
            assert_eq!(call.params[0].value.ty, i32_type);
        }
        let element = &prepared.arrays[&prepared.params[0].value.token];
        assert_eq!(element.ty, i32_type);
        assert_eq!(Some(element.token), storage.type_token(&i32_type));
        import.signature.params[0] = unsigned.clone();
        assert!(adapter.match_application(&import, &storage).is_none());
        import.signature.params[0] = signed;
        import.signature.result = unsigned;
        assert!(adapter.match_application(&import, &storage).is_none());
    }

    #[test]
    fn option_pair_schema_checks_authored_binders_arity_and_exact_linked_fields() {
        let cancel = CancellationToken::default();
        let binding =
            binding_id(&ModuleIdentity::single_file("generic-pair-schema"), "pair").unwrap();
        let [first, second] = [0, 1].map(|position| TypeParameter {
            owner: binding.clone().into(),
            position,
        });
        let option_pair = |a, b| option(Ty::tuple(vec![a, b]));
        let mut decl = NativeDeclaration {
            declaration: binding.clone(),
            concrete_result: None,
            callable_requirements: vec![],
            function: FnDecl {
                host_policy: None,
                method_policy: Default::default(),
                implementation: CallableImplementation::Native(binding.clone()),
                signature: FnSignatureCore {
                    name: "pair".into(),
                    return_type: option_pair(first.as_type(), second.as_type()),
                    generic_params: vec![first.clone(), second.clone()],
                    bounds: vec![],
                    params: vec![],
                },
            },
        };
        let adapter = GenericAdapter::plain(
            &[],
            GenericResult::OptionPair(&[GenericParam::TypeParam(0), GenericParam::TypeParam(1)]),
            echo,
        );
        adapter.validate(&decl).unwrap();
        decl.function.signature.return_type = option_pair(second.as_type(), first.as_type());
        assert!(matches!(
            adapter.validate(&decl),
            Err(NativeLinkFault::Mismatch)
        ));
        assert!(
            !GenericResult::OptionPair(&[GenericParam::TypeParam(0), GenericParam::TypeParam(2)])
                .valid(2)
        );

        let signed = Ty::builtin(BuiltinType::I32);
        let unsigned = Ty::builtin(BuiltinType::U32);
        let string = Ty::builtin(BuiltinType::String);
        let mut storage = ManagedStorage::default();
        for ty in [&signed, &unsigned, &string] {
            storage.prepare_type_token(ty, &cancel).unwrap();
        }
        let mut import = NativeImport {
            receiver_access: None,
            result_adapter: None,
            instance: ConcreteFunctionIdentity {
                declaration: binding.clone(),
                arguments: vec![signed.clone(), string.clone()],
                generated: None,
            },
            binding,
            signature: Signature {
                params: vec![],
                result: option_pair(signed.clone(), string.clone()),
            },
            requirements: vec![],
            callables: vec![],
        };
        let (prepared, encoding) = adapter
            .prepare(
                &import,
                &mut storage,
                &AggregateContracts::default(),
                &cancel,
            )
            .unwrap();
        assert!(matches!(encoding, ResultEncoding::Option));
        let PreparedGenericResult::OptionPair(pair) = prepared.result else {
            panic!("expected pair plan");
        };
        assert_eq!(pair.fields[0].ty, signed);
        assert_eq!(pair.fields[1].ty, string);
        assert_eq!(
            pair.fields.each_ref().map(|field| Some(field.token)),
            [&signed, &string].map(|ty| storage.type_token(ty))
        );
        assert_eq!(pair.positions, [(SlotBank::Scalar, 0), (SlotBank::Ref, 0)]);
        assert_eq!(pair.counts, [1, 1]);
        for bad in [
            Ty::tuple(vec![signed.clone(), string.clone()]),
            option(Ty::tuple(vec![
                signed.clone(),
                string.clone(),
                string.clone(),
            ])),
            option_pair(string.clone(), signed),
            option_pair(unsigned, string),
        ] {
            import.signature.result = bad;
            assert!(
                adapter.match_application(&import, &storage).is_none(),
                "{import:?}"
            );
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
        let output = option(Ty::builtin(BuiltinType::I32));
        let wrong_output = option(Ty::builtin(BuiltinType::U32));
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
                    return_type: output.clone(),
                },
            },
        };
        let adapter = GenericAdapter::plain(
            &[GenericParam::Function {
                params: &[GenericParam::TypeParam(0)],
                result: &GenericParam::TypeParam(1),
            }],
            GenericResult::Value(GenericParam::exact::<NativeEnum<OptionSchema, (i32,)>>()),
            echo,
        );
        adapter.validate(&decl).unwrap();
        decl.function.signature.return_type = wrong_output.clone();
        assert!(matches!(
            adapter.validate(&decl),
            Err(NativeLinkFault::Mismatch)
        ));
        decl.function.signature.return_type = output.clone();
        decl.function.signature.params[0].ty = function(k.as_type(), t.as_type());
        assert!(matches!(
            adapter.validate(&decl),
            Err(NativeLinkFault::Mismatch)
        ));

        let element = Ty::builtin(BuiltinType::I32);
        let key = Ty::builtin(BuiltinType::U32);
        let callable = function(element.clone(), key.clone());
        let reversed = function(key.clone(), element.clone());
        let mut storage = ManagedStorage::default();
        for ty in [&output, &wrong_output, &element, &key, &callable, &reversed] {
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
                result: output.clone(),
            },
            requirements: vec![],
            callables: vec![],
        };
        assert!(adapter.match_application(&import, &storage).is_some());
        assert!(matches!(
            adapter.prepare(
                &import,
                &mut storage,
                &AggregateContracts::default(),
                &cancel
            ),
            Err(NativeLinkFault::Missing)
        ));
        let Access { closures, .. } = prepare_access(
            import.signature.params.iter(),
            &nominal::Nominals::new(),
            &storage,
            &cancel,
        )
        .unwrap();
        let signature = &closures[&storage.type_token(&import.signature.params[0]).unwrap()];
        assert_eq!(
            Some(signature.params[0].token),
            storage.type_token(&element)
        );
        assert_eq!(Some(signature.result.token), storage.type_token(&key));
        assert_ne!(signature.params[0].token, signature.result.token);
        import.signature.result = wrong_output;
        assert!(adapter.match_application(&import, &storage).is_none());
        import.signature.result = output;
        import.signature.params[0] = reversed;
        assert!(adapter.match_application(&import, &storage).is_none());
    }
}
