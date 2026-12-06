//! Forward references carry identity and expected shape, never fabricated contracts.
use crate::native::{
    assembly::conflict,
    binding::NativeResult,
    catalog::DeclarationCatalog,
    types::{Type, constructor_type},
};
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_exec::declarations::TypeDefKind;
use kagari_types::{
    language::operation::NativeCallableRequirement,
    ty::{GenericParam, NominalTy, Ty, TyKind},
};
use std::collections::BTreeMap;

/// The semantic representation expected from a reference, in addition to its path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReferenceKind {
    Type(TypeDefKind),
    Trait,
}

/// An explicit unresolved reference. Only assembly sealing establishes existence,
/// category and arity; `apply` constructs a semantic input, not a checked TypeRef.
#[derive(Clone, Debug)]
pub struct DraftReference {
    pub(crate) id: DefinitionId,

    pub(crate) kind: ReferenceKind,
    pub(crate) arity: usize,
}

impl DraftReference {
    pub fn id(&self) -> DefinitionId {
        self.id.clone()
    }

    /// Refer to a parameter of the expected declaration, not an implementation binder.
    pub fn parameter(&self, position: usize) -> NativeResult<Type> {
        if position >= self.arity {
            return Err(conflict("forward reference parameter index"));
        }
        Ok(Type::from_semantic(Ty::parameter(GenericParam {
            owner: (&self.id).into(),
            position,
        })))
    }

    /// The symbolic receiver of a trait contract, substituted by implementation lowering.
    pub fn receiver(&self) -> NativeResult<Type> {
        if self.kind != ReferenceKind::Trait {
            return Err(conflict("symbolic receiver requires a trait reference"));
        }
        Ok(Type::from_semantic(Ty::self_type(self.id.clone())))
    }

    /// Apply the declared expectation without inventing a completed provider.
    pub fn apply(&self, arguments: impl IntoIterator<Item = Type>) -> NativeResult<Type> {
        let arguments = arguments.into_iter().collect::<Vec<_>>();
        if arguments.len() != self.arity {
            return Err(conflict("forward reference argument count"));
        }
        let id = self.id.clone();
        let arguments = arguments.into_iter().map(|ty| ty.abi().clone()).collect();
        let nominal = NominalTy {
            declaration: id.clone(),
            arguments,
            associated_types: BTreeMap::new(),
        };
        let ty = match self.kind {
            ReferenceKind::Trait => Ty::interface(nominal),
            ReferenceKind::Type(TypeDefKind::Enum) => Ty::enumeration(nominal),
            ReferenceKind::Type(TypeDefKind::Struct) => Ty::structure(nominal),
            ReferenceKind::Type(TypeDefKind::NativeStorage(_)) => Ty::native_object(nominal),
            ReferenceKind::Type(TypeDefKind::Host(_)) if self.arity == 0 => Ty::host(id),
            ReferenceKind::Type(TypeDefKind::Host(_)) => {
                return Err(conflict("external identities cannot be generic"));
            }
            ReferenceKind::Type(TypeDefKind::Native(constructor)) => {
                constructor_type(constructor, nominal.arguments)?
            }
        };
        Ok(Type::from_semantic(ty))
    }

    pub(crate) fn validate(&self, catalog: &DeclarationCatalog) -> NativeResult<()> {
        let valid = match self.kind {
            ReferenceKind::Trait => catalog
                .traits
                .get(&self.id)
                .is_some_and(|item| item.generic_params.len() == self.arity),
            ReferenceKind::Type(kind) => catalog
                .types
                .get(&self.id)
                .is_some_and(|item| item.kind == kind && item.generic_params.len() == self.arity),
        };
        if !valid {
            return Err(conflict(
                "unresolved reference or category/arity disagreement",
            ));
        }
        Ok(())
    }
}

/// A forward member expectation. Existence and generic arity are
/// checked against the complete trait at sealing, including unused references.
#[derive(Clone, Debug)]
pub struct DraftMember {
    pub(crate) owner: DraftReference,
    pub(crate) id: DefinitionId,
    pub(crate) kind: DefinitionKind,
    pub(crate) arity: usize,
    pub(crate) name: String,
}

impl DraftMember {
    pub fn id(&self) -> DefinitionId {
        self.id.clone()
    }

    /// A method/associated-type parameter under the member's declaration binder.
    pub fn parameter(&self, position: usize) -> NativeResult<Type> {
        if position >= self.arity {
            return Err(conflict("forward member parameter index"));
        }
        Ok(Type::from_semantic(Ty::parameter(GenericParam {
            owner: (&self.id).into(),
            position,
        })))
    }

    /// Attach a non-generic associated output to its applied trait. Duplicate
    /// bindings and a different trait owner reject instead of replacing facts.
    pub fn bind(&self, interface: Type, output: Type) -> NativeResult<Type> {
        if self.kind != DefinitionKind::AssociatedType || self.arity != 0 {
            return Err(conflict(
                "associated binding requires a non-generic associated type",
            ));
        }
        let mut interface = self.checked_interface(interface)?;
        if interface
            .associated_types
            .insert(self.id.clone(), output.abi().clone())
            .is_some()
        {
            return Err(conflict("duplicate associated output"));
        }
        Ok(Type::from_semantic(Ty::interface(interface)))
    }

    /// Form a symbolic associated projection without claiming a completed contract.
    pub fn projection(
        &self,
        receiver: Type,
        interface: Type,
        arguments: impl IntoIterator<Item = Type>,
    ) -> NativeResult<Type> {
        let arguments = arguments.into_iter().collect::<Vec<_>>();
        if self.kind != DefinitionKind::AssociatedType || arguments.len() != self.arity {
            return Err(conflict("associated projection category or argument count"));
        }
        let interface = self.checked_interface(interface)?;
        Ok(Type::from_semantic(Ty::new(TyKind::Projection {
            receiver: Box::new(receiver.abi().clone()),
            interface: Box::new(interface),
            member: self.id.clone(),
            arguments: arguments.into_iter().map(|ty| ty.abi().clone()).collect(),
        })))
    }

    /// Describe an ordered selected-call obligation. The originating assembly
    /// scope is retained until submission; this is not a completed MethodRef.
    pub fn requirement(
        &self,
        receiver: Type,
        interface: Type,
        arguments: impl IntoIterator<Item = Type>,
    ) -> NativeResult<DraftCallableRequirement> {
        let arguments = arguments.into_iter().collect::<Vec<_>>();
        if self.kind != DefinitionKind::Method || arguments.len() != self.arity {
            return Err(conflict("callable requirement category or argument count"));
        }
        self.checked_interface(interface.clone())?;
        Ok(DraftCallableRequirement {
            member: self.clone(),
            receiver,
            interface,
            arguments,
        })
    }

    fn checked_interface(&self, interface: Type) -> NativeResult<NominalTy> {
        match interface.abi().kind() {
            TyKind::Trait(interface)
                if interface.declaration == self.owner.id
                    && interface.arguments.len() == self.owner.arity =>
            {
                Ok(interface.clone())
            }
            _ => Err(conflict(
                "member application belongs to another trait or has wrong arity",
            )),
        }
    }

    pub(crate) fn validate(&self, catalog: &DeclarationCatalog) -> NativeResult<()> {
        self.owner.validate(catalog)?;
        if self.id.parent() != Some(&self.owner.id)
            || self.id.kind() != Some(self.kind)
            || self.id.name() != Some(self.name.as_str())
            || self.id.occurrence() != Some(0)
        {
            return Err(conflict("forward member identity or owner disagreement"));
        }
        let contract = catalog.traits.get(&self.owner.id).expect("validated trait");
        let valid = match self.kind {
            DefinitionKind::Method => contract.methods.iter().any(|method| {
                method.signature.name == self.name
                    && method.signature.generic_params.len() == self.arity
            }),
            DefinitionKind::AssociatedType => contract.associated_types.iter().any(|member| {
                member.declaration == self.id && member.generic_params.len() == self.arity
            }),
            _ => false,
        };
        if !valid {
            return Err(conflict("unresolved member or category/arity disagreement"));
        }
        Ok(())
    }
}

/// A forward callable obligation, accepted by FunctionBuilder::requires_draft and
/// trait overrides. Semantic applicability remains the catalog proof check's job.
#[derive(Clone, Debug)]
pub struct DraftCallableRequirement {
    member: DraftMember,
    receiver: Type,
    interface: Type,
    arguments: Vec<Type>,
}

impl DraftCallableRequirement {
    pub(crate) fn lower(&self) -> NativeResult<NativeCallableRequirement> {
        let TyKind::Trait(interface) = self.interface.abi().clone().into_kind() else {
            return Err(conflict(
                "callable requirement requires a trait application",
            ));
        };
        if interface.declaration != self.member.owner.id {
            return Err(conflict("callable member belongs to another trait"));
        }
        Ok(NativeCallableRequirement {
            receiver: self.receiver.abi().clone(),
            interface,
            member: self.member.id.clone(),
            arguments: self.arguments.iter().map(|ty| ty.abi().clone()).collect(),
        })
    }
}
