//! Bind public applied interface members once; calls use verified table ordinals.
use crate::{
    Runtime,
    error::RuntimeError,
    frame::types::arguments::{ScopedSignature, TypeArgument},
    module::{
        ExecutableModule, ModuleEpochRetention, managed::source::RevisionSource,
        retention::ProgramLease,
    },
    native::{
        binding::NativeResult,
        conversion::{KagariType, arguments::KagariArguments, context::ConversionContext},
        interfaces::{
            Interface,
            applications::{ApplicationEvidence, AppliedMethod},
        },
    },
    source::FunctionSourceTarget,
};
use kagari_common::identity::{
    DefinitionKind,
    definition::DefinitionId as DeclarationName,
    table::{DefinitionId, DefinitionTable},
};
use kagari_contract::{callable::interface::InterfaceCallContract, types::PublicItem};
use kagari_types::{
    declaration::TraitDef,
    ty::{Ty, inheritance::interface_views},
};
use std::{
    any::TypeId,
    collections::BTreeMap,
    marker::PhantomData,
    sync::{Arc, Weak},
};

#[derive(Debug, Clone)]
pub struct InterfaceMember {
    pub(super) source: TypeArgument,
    pub(super) interface: TypeArgument,
    pub(super) owner: ExecutableModule,
    pub(super) slot: usize,
    declaration: DefinitionId,
    pub(super) contract: TraitDef,
    _program: ProgramLease,
}

impl InterfaceMember {
    pub(super) fn origin(&self) -> RevisionSource<'_> {
        RevisionSource::Host(self._program.revision())
    }

    /// Declaration identity within this member's pinned program snapshot.
    pub fn declaration(&self) -> DefinitionId {
        self.declaration
    }

    pub fn definitions(&self) -> &DefinitionTable {
        self.owner.definitions()
    }

    pub fn owner(&self) -> &ExecutableModule {
        &self.owner
    }
}

#[derive(Debug)]
pub struct InterfaceMethod<A, R> {
    pub(super) record: Arc<MethodRecord>,
    mapping: PhantomData<fn(A) -> R>,
}

impl<A, R> InterfaceMethod<A, R> {
    /// Report the declaring trait/member with no observed body. This binding has
    /// no receiver; use a rooted method selection to inspect an implementation.
    pub fn source_target(&self) -> FunctionSourceTarget {
        let member = self.member();
        let declaration = member
            .definitions()
            .resolve(member.declaration())
            .expect("checked interface member declaration")
            .to_name();
        FunctionSourceTarget::unobserved_member(member.owner(), declaration)
    }

    /// Checked member identity; receiver-specific dispatch is selected by Interface.
    pub fn member(&self) -> &InterfaceMember {
        &self.record.member
    }
}

impl<A, R> Clone for InterfaceMethod<A, R> {
    fn clone(&self) -> Self {
        Self {
            record: self.record.clone(),
            mapping: PhantomData,
        }
    }
}

#[derive(Debug)]
pub(crate) struct MethodRecord {
    pub(super) member: InterfaceMember,
    pub(super) signature: ScopedSignature,
    pub(super) application: Option<AppliedMethod>,
    mapping: TypeId,
}

#[derive(Debug, Default)]
pub(crate) struct InterfaceCache(Vec<Weak<MethodRecord>>);

fn invalid() -> RuntimeError {
    RuntimeError::module_validation("public interface member has no supported checked signature")
}

impl<S> Interface<S> {
    /// Look up a public declaration, including inherited members. Ambiguous
    /// names require selecting the declaring trait explicitly.
    pub fn member(&self, runtime: &mut Runtime, name: &str) -> NativeResult<InterfaceMember> {
        runtime.interface_description(&self.root)?;
        resolve_member(
            runtime,
            &self.owner,
            &self.argument,
            RevisionSource::Host(self.program.revision()),
            |_, method| method == name,
        )
    }

    pub fn member_declaration(
        &self,
        runtime: &mut Runtime,
        declaration: &DeclarationName,
    ) -> NativeResult<InterfaceMember> {
        runtime.interface_description(&self.root)?;
        let declaration = self
            .owner
            .definitions()
            .lookup(declaration)
            .ok_or_else(invalid)?;
        resolve_member(
            runtime,
            &self.owner,
            &self.argument,
            RevisionSource::Host(self.program.revision()),
            |candidate, _| candidate == declaration,
        )
    }
}

fn resolve_member(
    runtime: &mut Runtime,
    source_owner: &ExecutableModule,
    source: &TypeArgument,
    origin: RevisionSource<'_>,
    accepts: impl Fn(DefinitionId, &str) -> bool,
) -> NativeResult<InterfaceMember> {
    runtime.validate_executable_module(source_owner)?;
    source.validate(runtime)?;
    let definitions = source_owner.definitions();
    let mut contracts = BTreeMap::new();
    for owner in source_owner.verified_program().modules() {
        for item in &owner.public_items {
            if let PublicItem::Trait(contract) = item {
                let root = definitions
                    .lookup_root(&owner.identity)
                    .ok_or_else(invalid)?;
                let declaration = definitions
                    .lookup_child(root, DefinitionKind::Trait, &contract.name, 0)
                    .ok_or_else(invalid)?;
                contracts.insert(declaration, (contract, true));
            }
        }
        for contract in &owner.trait_contracts {
            contracts
                .entry(contract.declaration)
                .or_insert((&contract.abi, false));
        }
    }
    let Ty::Trait(root) = source.ty() else {
        return Err(invalid());
    };
    let root = source_owner
        .identity_admission()
        .product(root, &Default::default())?;
    if !contracts
        .get(&root.declaration)
        .is_some_and(|(_, public)| *public)
    {
        return Err(invalid());
    }
    let lookup = |id: &DefinitionId| contracts.get(id).map(|(contract, _)| *contract);
    let ancestry = interface_views(
        &root,
        &Ty::Trait(root.clone()),
        &Default::default(),
        definitions,
        &lookup,
    )
    .map_err(|_| invalid())?;
    let mut found = None;
    for interface in ancestry {
        let (contract, public) = contracts.get(&interface.declaration).ok_or_else(invalid)?;
        if !public {
            continue;
        }
        for (slot, method) in contract.methods.iter().enumerate() {
            let declaration = definitions
                .lookup_child(
                    interface.declaration,
                    DefinitionKind::Method,
                    &method.name,
                    0,
                )
                .ok_or_else(invalid)?;
            if !accepts(declaration, &method.name) {
                continue;
            }
            if found.is_some() {
                return Err(RuntimeError::module_validation(
                    "ambiguous inherited interface member",
                ));
            }
            let argument = source.derive(runtime, source_owner, |expression| {
                let Ty::Trait(root) = expression else {
                    return None;
                };
                let ancestry = interface_views(
                    root,
                    &Ty::Trait(root.clone()),
                    &Default::default(),
                    definitions,
                    &lookup,
                )
                .ok()?;
                let parent = ancestry
                    .into_iter()
                    .find(|parent| parent.declaration == interface.declaration)?;
                Some(Ty::Trait(parent))
            })?;
            let program = runtime
                .retain_program(source_owner, ModuleEpochRetention::RuntimeValue, origin)
                .ok_or_else(invalid)?;
            found = Some(InterfaceMember {
                source: source.clone(),
                interface: argument,
                owner: source_owner.clone(),
                slot,
                declaration,
                contract: (*contract).clone(),
                _program: program,
            });
        }
    }
    found.ok_or_else(invalid)
}

impl Runtime {
    /// Prepare against an installed applied trait before constructing a value.
    pub fn interface_member(
        &mut self,
        owner: &ExecutableModule,
        interface: &TypeArgument,
        name: &str,
    ) -> NativeResult<InterfaceMember> {
        resolve_member(
            self,
            owner,
            interface,
            self.selection_origin(owner)?,
            |_, method| method == name,
        )
    }

    pub fn interface_member_declaration(
        &mut self,
        owner: &ExecutableModule,
        interface: &TypeArgument,
        declaration: &DeclarationName,
    ) -> NativeResult<InterfaceMember> {
        let declaration = owner
            .definitions()
            .lookup(declaration)
            .ok_or_else(invalid)?;
        resolve_member(
            self,
            owner,
            interface,
            self.selection_origin(owner)?,
            |candidate, _| candidate == declaration,
        )
    }

    pub fn bind_interface_method<A: KagariArguments + 'static, R: KagariType + 'static>(
        &mut self,
        member: &InterfaceMember,
    ) -> NativeResult<InterfaceMethod<A, R>> {
        self.bind_interface_method_application(member, &[])
    }

    /// Prepare a method-local application using installed, checked call evidence.
    pub fn bind_interface_method_application<
        A: KagariArguments + 'static,
        R: KagariType + 'static,
    >(
        &mut self,
        member: &InterfaceMember,
        arguments: &[TypeArgument],
    ) -> NativeResult<InterfaceMethod<A, R>> {
        self.validate_executable_module(&member.owner)?;
        member.source.validate(self)?;
        if member.contract.methods[member.slot].generic_params.len() != arguments.len() {
            return Err(invalid());
        }
        let evidence = if arguments.is_empty() {
            None
        } else {
            Some(ApplicationEvidence::find(self, member, arguments)?)
        };
        let mapping = TypeId::of::<(A, R)>();
        let cache = &mut self.interface_bindings;
        cache.0.retain(|entry| entry.strong_count() != 0);
        if let Some(record) = cache.0.iter().filter_map(Weak::upgrade).find(|record| {
            let previous = &record.member;
            record.mapping == mapping
                && record
                    .application
                    .as_ref()
                    .map(|application| application.key)
                    == evidence.as_ref().map(|evidence| evidence.key)
                && previous.slot == member.slot
                && previous.owner.program_root().key() == member.owner.program_root().key()
                && previous.interface.ty() == member.interface.ty()
                && previous.source.ty() == member.source.ty()
                && previous
                    .source
                    .view(&previous.owner)
                    .compatible(member.source.view(&member.owner))
        }) {
            return Ok(InterfaceMethod {
                record,
                mapping: PhantomData,
            });
        }
        let signature = match &evidence {
            Some(evidence) => evidence.signature(self, member)?,
            None => self.closed_interface_signature(member)?,
        };
        let cx = ConversionContext::new(self, &member.owner)?;
        A::check_types(&cx, &signature.params)?;
        cx.check_type::<R>(&signature.result)?;
        drop(cx);
        let record = Arc::new(MethodRecord {
            member: member.clone(),
            signature,
            application: evidence
                .as_ref()
                .map(|evidence| evidence.prepare(self, member))
                .transpose()?,
            mapping,
        });
        let cache = &mut self.interface_bindings;
        cache
            .0
            .try_reserve(1)
            .map_err(|_| RuntimeError::resource_limit("interface binding cache"))?;
        cache.0.push(Arc::downgrade(&record));
        Ok(InterfaceMethod {
            record,
            mapping: PhantomData,
        })
    }

    fn closed_interface_signature(
        &self,
        member: &InterfaceMember,
    ) -> NativeResult<ScopedSignature> {
        let function = member.interface.derive(self, &member.owner, |expression| {
            let Ty::Trait(interface) = expression else {
                return None;
            };
            let call = InterfaceCallContract {
                constructions: vec![],
                normalizations: vec![],
                receiver: None,
                operations: vec![],
                interface: interface.clone(),
                method_slot: u32::try_from(member.slot).ok()?,
                arguments: vec![],
            };
            let signature = call
                .signature(&member.contract, &Default::default(), member.definitions())
                .ok()?;
            Some(Ty::Function {
                params: signature.params,
                result: Box::new(signature.result),
            })
        })?;
        let Ty::Function { params, .. } = function.ty() else {
            return Err(invalid());
        };
        let params = (1..params.len())
            .map(|index| {
                function.derive(self, &member.owner, |ty| match ty {
                    Ty::Function { params, .. } => params.get(index).cloned(),
                    _ => None,
                })
            })
            .collect::<NativeResult<Vec<_>>>()?;
        let result = function.derive(self, &member.owner, |ty| match ty {
            Ty::Function { result, .. } => Some(*result.clone()),
            _ => None,
        })?;
        Ok(ScopedSignature { params, result })
    }
}
